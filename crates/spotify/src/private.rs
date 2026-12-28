//! Spotify's private API, through librespot. Its answers can change without
//! notice, so missing pieces are skipped rather than treated as errors.

use std::{
    collections::HashMap,
    future::Future,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use codetta_core::{
    Album, Artist, CoverId, Header, Playlist, Row, Track,
    sync::{LikedChanges, LikedItem, LikedPage, ListedPlaylist, Source},
};
use http::{HeaderMap, HeaderValue, Method, header};
use librespot_core::{
    Session, SessionConfig, SpotifyId, authentication::Credentials, error::ErrorKind,
};
use librespot_oauth::OAuthClientBuilder;
use librespot_protocol::{
    authentication::AuthenticationType,
    extended_metadata::{BatchedEntityRequest, EntityRequest, ExtensionQuery},
    extension_kind::ExtensionKind,
    metadata,
    playlist4_external::{Add, Delta, Item, ListChanges, Op, Rem, SelectedListContent, op},
};
use protobuf::{EnumOrUnknown, Message as _};
use tokio::runtime::Runtime;

use crate::{Error, keychain::Login, service::Answer};

/// Fixed: Spotify only accepts this address for librespot's client ID.
pub const LOGIN_PORT: u16 = 8898;
const SCOPES: &[&str] = &[
    "streaming",
    "user-read-private",
    "user-library-read",
    "user-library-modify",
    "playlist-read-private",
    "playlist-read-collaborative",
    "playlist-modify-private",
    "playlist-modify-public",
];
const TIMEOUT: Duration = Duration::from_secs(60);
const PAGE: i32 = 300;
/// Liked Songs. It holds saved albums too, which we skip.
const LIKED: &str = "collection";
const LIST_PAGE: usize = 500;
/// Albums on an artist page, of each kind.
const MAX_ALBUMS: usize = 100;
/// Albums and artists that are there to look further.
const MAX_MORE: usize = 20;
/// Sharp in a page's header on a 2x display.
const HEADER_IMAGE: i32 = 240;
const TRACK_PREFIX: &str = "spotify:track:";

/// Hears about the first part of a page.
type First<'a> = &'a dyn Fn(&Option<Header>, &[Row]);

/// A logged-in connection. Dropping it closes everything.
pub struct Private {
    session: Session,
    runtime: Runtime,
}

/// Opens the browser and waits for the user. Blocks.
pub fn log_in() -> Result<(Private, Login), Error> {
    let config = SessionConfig::default();
    let redirect = format!("http://127.0.0.1:{LOGIN_PORT}/login");
    let token = OAuthClientBuilder::new(&config.client_id, &redirect, SCOPES.to_vec())
        .open_in_browser()
        .with_custom_message("You're logged in. You can close this tab.")
        .build()
        .and_then(|client| client.get_access_token())
        .map_err(|error| Error::Other(format!("Login failed: {error}")))?;
    let private = Private::connect(&Login {
        device_id: config.device_id.clone(),
        credentials: Credentials::with_access_token(token.access_token),
    })?;
    // The token runs out in an hour. These do not.
    let login = Login {
        device_id: config.device_id,
        credentials: Credentials {
            username: Some(private.account()),
            auth_type: AuthenticationType::AUTHENTICATION_STORED_SPOTIFY_CREDENTIALS,
            auth_data: private.session.auth_data(),
        },
    };
    Ok((private, login))
}

impl Private {
    pub fn connect(login: &Login) -> Result<Self, Error> {
        // One worker, because librespot needs to run between our calls.
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(|error| Error::Other(error.to_string()))?;
        let config = SessionConfig {
            device_id: login.device_id.clone(),
            ..Default::default()
        };
        let session = {
            let _inside = runtime.enter();
            Session::new(config, None)
        };
        wait(&runtime, session.connect(login.credentials.clone(), false))?;
        Ok(Self { session, runtime })
    }

    pub fn account(&self) -> String {
        self.session.username()
    }

    /// Closed by Spotify or the network. Make a new one.
    pub fn is_closed(&self) -> bool {
        self.session.is_invalid()
    }

    pub fn set_liked(&self, uri: &str, added_at: Option<i64>) -> Result<(), Error> {
        self.collection_request(
            "/collection/v2/write",
            &WriteRequest {
                username: self.account(),
                set: LIKED.into(),
                items: vec![CollectionItem {
                    uri: uri.into(),
                    added_at: added_at.unwrap_or(0) as i32,
                    is_removed: added_at.is_none(),
                }],
                client_update_id: update_id(),
            },
        )
        .map(drop)
    }

    /// Adds a track at a position, or else at the end.
    pub fn add_to_playlist(
        &self,
        playlist: &str,
        track: &str,
        position: Option<usize>,
    ) -> Result<(), Error> {
        let content = self.playlist(playlist)?;
        let mut add = Add::new();
        match position.and_then(|position| find_place(&content.contents.items, position)) {
            Some(index) => add.set_from_index(index as i32),
            None => add.set_add_last(true),
        }
        add.items = vec![item(track)];
        let mut op = Op::new();
        op.set_kind(op::Kind::ADD);
        op.add = Some(add).into();
        self.change_playlist(playlist, &content, op)
    }

    /// Removes one entry. `position` says which, if the track is in there twice.
    pub fn remove_from_playlist(
        &self,
        playlist: &str,
        track: &str,
        position: usize,
    ) -> Result<(), Error> {
        let content = self.playlist(playlist)?;
        let index = find_entry(&content.contents.items, track, position)
            .ok_or_else(|| Error::Other("That track is no longer in the playlist".into()))?;
        let mut remove = Rem::new();
        remove.set_from_index(index as i32);
        remove.set_length(1);
        let mut op = Op::new();
        op.set_kind(op::Kind::REM);
        op.rem = Some(remove).into();
        self.change_playlist(playlist, &content, op)
    }

    /// `content` is what the change was worked out from. Spotify merges it if
    /// someone else changed the playlist in between.
    fn change_playlist(
        &self,
        playlist: &str,
        content: &SelectedListContent,
        op: Op,
    ) -> Result<(), Error> {
        let mut delta = Delta::new();
        delta.set_base_version(content.revision().to_vec());
        delta.ops = vec![op];
        let mut changes = ListChanges::new();
        changes.set_base_revision(content.revision().to_vec());
        changes.deltas = vec![delta];
        changes.set_want_resulting_revisions(true);
        let endpoint = format!("{}/changes", playlist_endpoint(playlist)?);
        wait(
            &self.runtime,
            self.session
                .spclient()
                .request_with_protobuf(&Method::POST, &endpoint, None, &changes),
        )
        .map(drop)
    }

    fn playlist(&self, playlist: &str) -> Result<SelectedListContent, Error> {
        let endpoint = playlist_endpoint(playlist)?;
        let answer = wait(
            &self.runtime,
            self.session
                .spclient()
                .request(&Method::GET, &endpoint, None, None),
        )?;
        parse(&answer)
    }

    /// Its songs by disc, then more albums by the same artist. `first` gets
    /// what is needed to play, before we ask for the rest.
    pub fn album(&mut self, uri: &str, first: First) -> Result<Answer, Error> {
        let uris = self.context(uri, usize::MAX)?;
        let tracks = self.details(ExtensionKind::TRACK_V4, &uris)?;
        let mut rows = album_rows(&uris, tracks);
        let details = self.details(ExtensionKind::ALBUM_V4, &[uri.to_owned()])?;
        let Some((_, details)) = details.into_iter().next() else {
            return Ok(answer(None, rows));
        };
        let album: metadata::Album = parse(&details)?;
        let header = Some(album_header(&album, &rows));
        first(&header, &rows);

        let artist = album.artist.first();
        let artist = artist.and_then(|artist| to_uri("artist", artist.gid()));
        if let Some(artist) = artist {
            let details = self.details(ExtensionKind::ARTIST_V4, &[artist])?;
            if let Some((_, details)) = details.into_iter().next() {
                let artist: metadata::Artist = parse(&details)?;
                let mut uris = album_uris(&artist.album_group);
                uris.retain(|other| other != uri);
                uris.truncate(MAX_MORE);
                self.add_albums(&mut rows, &format!("More by {}", artist.name()), &uris)?;
            }
        }
        Ok(answer(header, rows))
    }

    pub fn search(&mut self, query: &str) -> Result<Answer, Error> {
        let uris = self.context(&format!("spotify:search:{}", encode(query)), 1)?;
        Ok(answer(None, self.rows(&uris)?))
    }

    /// Popular songs, albums, singles, and where to go from there. `first`
    /// gets the songs, before we ask for the rest.
    pub fn artist(&mut self, uri: &str, first: First) -> Result<Answer, Error> {
        let popular = self.context(uri, 1)?;
        let mut rows = self.rows(&popular)?;
        let details = self.details(ExtensionKind::ARTIST_V4, &[uri.to_owned()])?;
        let Some((_, details)) = details.into_iter().next() else {
            return Ok(answer(None, rows));
        };
        let artist: metadata::Artist = parse(&details)?;
        if !rows.is_empty() {
            rows.insert(0, Row::Heading("Popular".into()));
        }
        let header = Some(artist_header(&artist));
        first(&header, &rows);

        for (name, groups, most) in [
            ("Albums", &artist.album_group, MAX_ALBUMS),
            ("Singles and EPs", &artist.single_group, MAX_ALBUMS),
            ("Appears on", &artist.appears_on_group, MAX_MORE),
        ] {
            let mut uris = album_uris(groups);
            uris.truncate(most);
            self.add_albums(&mut rows, name, &uris)?;
        }
        let related = artist.related.iter();
        let related = related.filter_map(|artist| to_uri("artist", artist.gid()));
        let related: Vec<_> = related.take(MAX_MORE).collect();
        self.add_rows(
            &mut rows,
            "Similar artists",
            ExtensionKind::ARTIST_V4,
            &related,
            |uri, details| read_artist(uri, details).map(Row::Artist),
        )?;
        Ok(answer(header, rows))
    }

    fn add_albums(&self, rows: &mut Vec<Row>, name: &str, uris: &[String]) -> Result<(), Error> {
        self.add_rows(rows, name, ExtensionKind::ALBUM_V4, uris, |uri, details| {
            read_album(uri, details).map(Row::Album)
        })
    }

    /// Adds a heading and what is under it, or nothing at all.
    fn add_rows(
        &self,
        rows: &mut Vec<Row>,
        name: &str,
        kind: ExtensionKind,
        uris: &[String],
        read: impl Fn(String, &[u8]) -> Option<Row>,
    ) -> Result<(), Error> {
        if uris.is_empty() {
            return Ok(());
        }
        let mut found: HashMap<_, _> = self.details(kind, uris)?.into_iter().collect();
        let mut new = uris
            .iter()
            .filter_map(|uri| read(uri.clone(), &found.remove(uri)?))
            .peekable();
        if new.peek().is_some() {
            rows.push(Row::Heading(name.into()));
            rows.extend(new);
        }
        Ok(())
    }

    /// The tracks Spotify would play for a URI, from its first few pages.
    fn context(&self, uri: &str, pages: usize) -> Result<Vec<String>, Error> {
        let context = wait(&self.runtime, self.session.spclient().get_context(uri))?;
        let tracks = context
            .pages
            .iter()
            .take(pages)
            .flat_map(|page| &page.tracks);
        Ok(tracks
            .filter_map(|track| match track.uri() {
                "" => to_uri("track", track.gid()),
                uri => Some(uri.to_owned()),
            })
            .filter(|uri| uri.starts_with(TRACK_PREFIX))
            .collect())
    }

    fn rows(&mut self, uris: &[String]) -> Result<Vec<Row>, Error> {
        if uris.is_empty() {
            return Ok(Vec::new());
        }
        let tracks = self.tracks(uris)?;
        let mut found: HashMap<_, _> = tracks
            .into_iter()
            .map(|track| (track.uri.clone(), track))
            .collect();
        Ok(uris
            .iter()
            .filter_map(|uri| found.remove(uri))
            .map(Row::Track)
            .collect())
    }

    /// Raw details by URI, in any order.
    fn details(
        &self,
        kind: ExtensionKind,
        uris: &[String],
    ) -> Result<Vec<(String, Vec<u8>)>, Error> {
        let request = BatchedEntityRequest {
            entity_request: uris
                .iter()
                .map(|uri| EntityRequest {
                    entity_uri: uri.clone(),
                    query: vec![ExtensionQuery {
                        extension_kind: EnumOrUnknown::new(kind),
                        ..Default::default()
                    }],
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let answer = wait(
            &self.runtime,
            self.session.spclient().get_extended_metadata(request),
        )?;
        Ok(answer
            .extended_metadata
            .into_iter()
            .flat_map(|list| list.extension_data)
            .filter_map(|entry| {
                let details = entry.extension_data.into_option()?;
                Some((entry.entity_uri, details.value))
            })
            .collect())
    }

    fn collection<Q: prost::Message, A: prost::Message + Default>(
        &self,
        endpoint: &str,
        request: &Q,
    ) -> Result<A, Error> {
        let answer = self.collection_request(endpoint, request)?;
        A::decode(answer.as_slice())
            .map_err(|error| Error::Other(format!("Unexpected answer: {error}")))
    }

    fn collection_request<Q: prost::Message>(
        &self,
        endpoint: &str,
        request: &Q,
    ) -> Result<Vec<u8>, Error> {
        let kind = HeaderValue::from_static("application/vnd.collection-v2.spotify.proto");
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_TYPE, kind.clone());
        headers.insert(header::ACCEPT, kind);
        let body = request.encode_to_vec();
        wait(
            &self.runtime,
            self.session
                .spclient()
                .request(&Method::POST, endpoint, Some(headers), Some(&body)),
        )
        .map(|answer| answer.to_vec())
    }
}

impl Drop for Private {
    fn drop(&mut self) {
        self.session.shutdown();
    }
}

impl Source for Private {
    type Error = Error;

    fn liked_page(&mut self, page: Option<&str>) -> Result<LikedPage, Error> {
        let answer: PageResponse = self.collection(
            "/collection/v2/paging",
            &PageRequest {
                username: self.account(),
                set: LIKED.into(),
                pagination_token: page.unwrap_or_default().into(),
                limit: PAGE,
            },
        )?;
        Ok(LikedPage {
            items: liked_items(answer.items),
            next: Some(answer.next_page_token).filter(|token| !token.is_empty()),
            sync_token: answer.sync_token,
        })
    }

    fn liked_changes(&mut self, token: &str) -> Result<Option<LikedChanges>, Error> {
        if token.is_empty() {
            return Ok(None);
        }
        let answer: DeltaResponse = self.collection(
            "/collection/v2/delta",
            &DeltaRequest {
                username: self.account(),
                set: LIKED.into(),
                last_sync_token: token.into(),
            },
        )?;
        Ok(answer.delta_update_possible.then(|| LikedChanges {
            items: liked_items(answer.items),
            sync_token: answer.sync_token,
        }))
    }

    fn playlists(&mut self) -> Result<Vec<ListedPlaylist>, Error> {
        let mut lists = Vec::new();
        let mut depth = 0;
        let account = self.account();
        let mut from = 0;
        loop {
            let answer = wait(
                &self.runtime,
                self.session.spclient().get_rootlist(from, Some(LIST_PAGE)),
            )?;
            let content: SelectedListContent = parse(&answer)?;
            read_playlists(&content, &account, &mut depth, &mut lists);
            let count = content.contents.items.len();
            from += count;
            if count == 0 || !content.contents.truncated() {
                return Ok(lists);
            }
        }
    }

    fn playlist_tracks(&mut self, playlist: &str) -> Result<Vec<String>, Error> {
        let content = self.playlist(playlist)?;
        if content.contents.truncated() {
            // Better to keep the old list than to lose the end of it.
            return Err(Error::Other("The playlist came back incomplete".into()));
        }
        Ok(content
            .contents
            .items
            .iter()
            .map(|item| item.uri().to_owned())
            .filter(|uri| uri.starts_with(TRACK_PREFIX))
            .collect())
    }

    fn tracks(&mut self, uris: &[String]) -> Result<Vec<Track>, Error> {
        Ok(self
            .details(ExtensionKind::TRACK_V4, uris)?
            .into_iter()
            .filter_map(|(uri, details)| read_track(uri, &details))
            .collect())
    }
}

fn wait<T>(
    runtime: &Runtime,
    request: impl Future<Output = Result<T, librespot_core::Error>>,
) -> Result<T, Error> {
    match runtime.block_on(async { tokio::time::timeout(TIMEOUT, request).await }) {
        Ok(Ok(answer)) => Ok(answer),
        Ok(Err(error)) if error.kind == ErrorKind::PermissionDenied => Err(Error::LoggedOut),
        Ok(Err(error)) => Err(Error::Other(error.to_string())),
        Err(_) => Err(Error::Other("Spotify took too long to answer".into())),
    }
}

fn liked_items(items: Vec<CollectionItem>) -> Vec<LikedItem> {
    items
        .into_iter()
        .filter(|item| item.uri.starts_with(TRACK_PREFIX))
        .map(|item| LikedItem {
            uri: item.uri,
            added_at: item.added_at.into(),
            removed: item.is_removed,
        })
        .collect()
}

fn read_track(uri: String, details: &[u8]) -> Option<Track> {
    let track = metadata::Track::parse_from_bytes(details).ok()?;
    let artists: Vec<_> = track.artist.iter().map(|artist| artist.name()).collect();
    let artist_uri = track
        .artist
        .first()
        .and_then(|artist| to_uri("artist", artist.gid()));
    Some(Track {
        uri,
        title: track.name().to_owned(),
        artist: artists.join(", "),
        album: track.album.name().to_owned(),
        duration_ms: track.duration().try_into().unwrap_or(0),
        cover: read_cover(&track.album),
        album_uri: to_uri("album", track.album.gid()).unwrap_or_default(),
        artist_uri: artist_uri.unwrap_or_default(),
    })
}

fn read_album(uri: String, details: &[u8]) -> Option<Album> {
    let album = metadata::Album::parse_from_bytes(details).ok()?;
    let year = album.date.year();
    Some(Album {
        uri,
        title: album.name().to_owned(),
        detail: if year > 0 {
            year.to_string()
        } else {
            String::new()
        },
        cover: read_cover(&album),
    })
}

fn read_artist(uri: String, details: &[u8]) -> Option<Artist> {
    let artist = metadata::Artist::parse_from_bytes(details).ok()?;
    Some(Artist {
        uri,
        name: artist.name().to_owned(),
        cover: read_image(portraits(&artist), 64),
    })
}

fn answer(header: Option<Header>, rows: Vec<Row>) -> Answer {
    Answer {
        header,
        rows,
        partial: false,
    }
}

/// Each group is one album in several editions. The first is the usual one.
fn album_uris(groups: &[metadata::AlbumGroup]) -> Vec<String> {
    let albums = groups.iter().filter_map(|group| group.album.first());
    albums
        .filter_map(|album| to_uri("album", album.gid()))
        .collect()
}

/// The tracks of an album in order, with headings if there are several discs.
fn album_rows(uris: &[String], details: Vec<(String, Vec<u8>)>) -> Vec<Row> {
    let mut found: HashMap<_, _> = details.into_iter().collect();
    let mut tracks = Vec::new();
    for uri in uris {
        if let Some(details) = found.remove(uri)
            && let Some(track) = read_track(uri.clone(), &details)
        {
            let details = metadata::Track::parse_from_bytes(&details);
            tracks.push((details.map_or(1, |track| track.disc_number()), track));
        }
    }
    let several = tracks.iter().any(|(disc, _)| *disc > 1);
    let mut rows = Vec::new();
    let mut last = None;
    for (disc, track) in tracks {
        if several && last != Some(disc) {
            rows.push(Row::Heading(format!("Disc {disc}")));
            last = Some(disc);
        }
        rows.push(Row::Track(track));
    }
    rows
}

fn album_header(album: &metadata::Album, rows: &[Row]) -> Header {
    let lengths = rows.iter().filter_map(|row| match row {
        Row::Track(track) => Some(u64::from(track.duration_ms)),
        _ => None,
    });
    let lengths: Vec<_> = lengths.collect();
    let mut detail = Vec::new();
    if album.date.year() > 0 {
        detail.push(album.date.year().to_string());
    }
    if !lengths.is_empty() {
        detail.push(match lengths.len() {
            1 => "1 song".into(),
            count => format!("{count} songs"),
        });
        detail.push(match lengths.iter().sum::<u64>().div_ceil(60_000) {
            minutes @ 0..60 => format!("{minutes} min"),
            minutes => format!("{} h {} min", minutes / 60, minutes % 60),
        });
    }
    Header {
        title: album.name().to_owned(),
        detail: detail.join(" · "),
        cover: read_image(
            album.cover_group.image.iter().chain(&album.cover),
            HEADER_IMAGE,
        ),
        artist: album.artist.first().and_then(|artist| {
            Some(Artist {
                uri: to_uri("artist", artist.gid())?,
                name: artist.name().to_owned(),
                cover: None,
            })
        }),
        about: String::new(),
    }
}

fn artist_header(artist: &metadata::Artist) -> Header {
    let count = |groups: &[metadata::AlbumGroup], one: &str, many: &str| match groups.len() {
        0 => None,
        1 => Some(format!("1 {one}")),
        count => Some(format!("{count} {many}")),
    };
    let counts = [
        count(&artist.album_group, "album", "albums"),
        count(&artist.single_group, "single or EP", "singles and EPs"),
    ];
    let about = artist.biography.first().map_or("", |about| about.text());
    Header {
        title: artist.name().to_owned(),
        detail: counts.into_iter().flatten().collect::<Vec<_>>().join(" · "),
        cover: read_image(portraits(artist), HEADER_IMAGE),
        artist: None,
        about: plain_text(about),
    }
}

/// Biographies come with links and a few other tags.
fn plain_text(html: &str) -> String {
    let mut text = String::new();
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        let Some(end) = rest[start..].find('>') else {
            break;
        };
        let tag = &rest[start + 1..start + end];
        text.push_str(&rest[..start]);
        if tag.starts_with("br") || tag == "/p" {
            text.push('\n');
        }
        rest = &rest[start + end + 1..];
    }
    text.push_str(rest);
    for (code, character) in [
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#34;", "\""),
        ("&#39;", "'"),
        ("&#x27;", "'"),
        ("&nbsp;", " "),
        // Last, so it can't make a new one of the above.
        ("&amp;", "&"),
    ] {
        text = text.replace(code, character);
    }
    text.trim().to_owned()
}

fn portraits(artist: &metadata::Artist) -> impl Iterator<Item = &metadata::Image> {
    artist.portrait_group.image.iter().chain(&artist.portrait)
}

/// The smallest image of at least this many pixels, or else the largest.
fn read_image<'a>(
    images: impl Iterator<Item = &'a metadata::Image>,
    pixels: i32,
) -> Option<CoverId> {
    use metadata::image::Size;
    let width = |image: &metadata::Image| match (image.width(), image.size()) {
        (width @ 1.., _) => width,
        (_, Size::SMALL) => 64,
        (_, Size::DEFAULT) => 300,
        (_, Size::LARGE) => 640,
        (_, Size::XLARGE) => 1280,
    };
    let best = images.min_by_key(|image| match width(image) {
        enough if enough >= pixels => (0, enough),
        small => (1, -small),
    });
    best?.file_id().try_into().ok().map(CoverId::Spotify)
}

/// The 64 pixel cover: exactly a row's size on a 2x display.
fn read_cover(album: &metadata::Album) -> Option<CoverId> {
    let images = album.cover_group.image.iter().chain(&album.cover);
    let mut small = images.filter(|image| image.size() == metadata::image::Size::SMALL);
    small
        .next()?
        .file_id()
        .try_into()
        .ok()
        .map(CoverId::Spotify)
}

/// Adds the user's list to `lists`. Folders are a start and an end marker.
fn read_playlists(
    content: &SelectedListContent,
    account: &str,
    depth: &mut u8,
    lists: &mut Vec<ListedPlaylist>,
) {
    let details = content.contents.meta_items.iter().map(Some);
    let details = details.chain(std::iter::repeat(None));
    for (item, details) in content.contents.items.iter().zip(details) {
        let uri = item.uri();
        if uri.starts_with("spotify:end-group:") {
            *depth = depth.saturating_sub(1);
        } else if let Some(folder) = uri.strip_prefix("spotify:start-group:") {
            let name = folder.split_once(':').map_or("", |(_, name)| name);
            lists.push(ListedPlaylist {
                playlist: Playlist {
                    uri: uri.to_owned(),
                    name: decode(name),
                    folder: true,
                    depth: *depth,
                    editable: false,
                },
                revision: Vec::new(),
            });
            *depth = depth.saturating_add(1);
        } else if uri.starts_with("spotify:playlist:") {
            let name = details.map_or("", |details| details.attributes.name());
            // Deleted ones stay in the list without a name.
            if name.is_empty() {
                continue;
            }
            let editable = details.is_some_and(|details| {
                details
                    .capabilities
                    .can_edit_items
                    .unwrap_or(details.owner_username() == account)
            });
            lists.push(ListedPlaylist {
                playlist: Playlist {
                    uri: uri.to_owned(),
                    name: name.to_owned(),
                    folder: false,
                    depth: *depth,
                    editable,
                },
                revision: details.map_or(Vec::new(), |details| details.revision().to_vec()),
            });
        }
    }
}

/// The app counts tracks only, so skip everything else when matching positions.
fn find_entry(items: &[Item], track: &str, position: usize) -> Option<usize> {
    let mut tracks = items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.uri().starts_with(TRACK_PREFIX));
    let expected = tracks.clone().nth(position);
    expected
        .filter(|(_, item)| item.uri() == track)
        .or_else(|| tracks.find(|(_, item)| item.uri() == track))
        .map(|(index, _)| index)
}

/// Where the track at this position is now. `None` after the last one.
fn find_place(items: &[Item], position: usize) -> Option<usize> {
    let mut tracks = items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.uri().starts_with(TRACK_PREFIX));
    tracks.nth(position).map(|(index, _)| index)
}

fn item(uri: &str) -> Item {
    let mut item = Item::new();
    item.set_uri(uri.into());
    item
}

fn playlist_endpoint(uri: &str) -> Result<String, Error> {
    let id = uri
        .strip_prefix("spotify:playlist:")
        .filter(|id| id.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .ok_or_else(|| Error::Other("That is not a playlist".into()))?;
    Ok(format!("/playlist/v2/playlist/{id}"))
}

fn to_uri(kind: &str, id: &[u8]) -> Option<String> {
    let id = SpotifyId::from_raw(id).ok()?.to_base62().ok()?;
    Some(format!("spotify:{kind}:{id}"))
}

fn parse<M: protobuf::Message>(bytes: &[u8]) -> Result<M, Error> {
    M::parse_from_bytes(bytes).map_err(|error| Error::Other(format!("Unexpected answer: {error}")))
}

/// Any value will do, as long as it is new.
fn update_id() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    format!("{:016x}", now.map_or(0, |time| time.as_nanos() as u64))
}

/// For a search URI: words joined with `+`, the rest percent-encoded.
fn encode(text: &str) -> String {
    let mut encoded = String::new();
    for byte in text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .bytes()
    {
        match byte {
            b' ' => encoded.push('+'),
            byte if byte.is_ascii_alphanumeric() => encoded.push(byte.into()),
            byte => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

fn decode(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        rest = tail;
        let code = tail
            .get(..2)
            .and_then(|code| std::str::from_utf8(code).ok())
            .and_then(|code| u8::from_str_radix(code, 16).ok());
        match (first, code) {
            (b'%', Some(code)) => {
                bytes.push(code);
                rest = &tail[2..];
            }
            (b'+', _) => bytes.push(b' '),
            (byte, _) => bytes.push(*byte),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

// From `collection2v2.proto`, which librespot has but doesn't build.

#[derive(Clone, PartialEq, prost::Message)]
struct PageRequest {
    #[prost(string, tag = "1")]
    username: String,
    #[prost(string, tag = "2")]
    set: String,
    #[prost(string, tag = "3")]
    pagination_token: String,
    #[prost(int32, tag = "4")]
    limit: i32,
}

#[derive(Clone, PartialEq, prost::Message)]
struct PageResponse {
    #[prost(message, repeated, tag = "1")]
    items: Vec<CollectionItem>,
    #[prost(string, tag = "2")]
    next_page_token: String,
    #[prost(string, tag = "3")]
    sync_token: String,
}

#[derive(Clone, PartialEq, prost::Message)]
struct DeltaRequest {
    #[prost(string, tag = "1")]
    username: String,
    #[prost(string, tag = "2")]
    set: String,
    #[prost(string, tag = "3")]
    last_sync_token: String,
}

#[derive(Clone, PartialEq, prost::Message)]
struct DeltaResponse {
    #[prost(bool, tag = "1")]
    delta_update_possible: bool,
    #[prost(message, repeated, tag = "2")]
    items: Vec<CollectionItem>,
    #[prost(string, tag = "3")]
    sync_token: String,
}

#[derive(Clone, PartialEq, prost::Message)]
struct WriteRequest {
    #[prost(string, tag = "1")]
    username: String,
    #[prost(string, tag = "2")]
    set: String,
    #[prost(message, repeated, tag = "3")]
    items: Vec<CollectionItem>,
    #[prost(string, tag = "4")]
    client_update_id: String,
}

#[derive(Clone, PartialEq, prost::Message)]
struct CollectionItem {
    #[prost(string, tag = "1")]
    uri: String,
    #[prost(int32, tag = "2")]
    added_at: i32,
    #[prost(bool, tag = "3")]
    is_removed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_track_details() {
        let image = |size, byte| metadata::Image {
            file_id: Some(vec![byte; 20]),
            size: Some(EnumOrUnknown::new(size)),
            ..Default::default()
        };
        let artist = |name: &str| metadata::Artist {
            name: Some(name.into()),
            gid: Some(vec![0; 16]),
            ..Default::default()
        };
        let album = metadata::Album {
            name: Some("Album".into()),
            cover_group: Some(metadata::ImageGroup {
                image: vec![
                    image(metadata::image::Size::DEFAULT, 1),
                    image(metadata::image::Size::SMALL, 2),
                ],
                ..Default::default()
            })
            .into(),
            ..Default::default()
        };
        let details = metadata::Track {
            name: Some("Song".into()),
            duration: Some(200_000),
            artist: vec![artist("A"), artist("B")],
            album: Some(album).into(),
            ..Default::default()
        };
        let bytes = details.write_to_bytes().unwrap();
        assert_eq!(
            read_track("spotify:track:x".into(), &bytes),
            Some(Track {
                uri: "spotify:track:x".into(),
                title: "Song".into(),
                artist: "A, B".into(),
                album: "Album".into(),
                duration_ms: 200_000,
                cover: Some(CoverId::Spotify([2; 20])),
                album_uri: String::new(),
                artist_uri: format!("spotify:artist:{}", "0".repeat(22)),
            })
        );
        // Nearly empty answers still give a row.
        assert_eq!(
            read_track("spotify:track:y".into(), &[]).unwrap().cover,
            None
        );
    }

    #[test]
    fn reads_an_album_by_disc() {
        let track = |disc| {
            let track = metadata::Track {
                duration: Some(30 * 60_000),
                disc_number: Some(disc),
                ..Default::default()
            };
            track.write_to_bytes().unwrap()
        };
        let uris = ["a", "b", "c"].map(String::from);
        // Answers come in any order.
        let details = |discs: [i32; 3]| {
            let details = uris.iter().cloned().zip(discs.map(track));
            details.rev().collect::<Vec<_>>()
        };
        let read = |rows: &[Row]| {
            let read = |row: &Row| match row {
                Row::Heading(name) => name.clone(),
                row => row.uri().to_owned(),
            };
            rows.iter().map(read).collect::<Vec<_>>()
        };
        let one = album_rows(&uris, details([1, 1, 1]));
        assert_eq!(read(&one), ["a", "b", "c"]);
        let two = album_rows(&uris, details([1, 1, 2]));
        assert_eq!(read(&two), ["Disc 1", "a", "b", "Disc 2", "c"]);

        let mut album = metadata::Album::new();
        album.date.mut_or_insert_default().set_year(2019);
        assert_eq!(
            album_header(&album, &two).detail,
            "2019 · 3 songs · 1 h 30 min"
        );
        assert_eq!(album_header(&metadata::Album::new(), &[]).detail, "");
    }

    #[test]
    fn picks_an_image_large_enough() {
        let image = |byte, width| metadata::Image {
            file_id: Some(vec![byte; 20]),
            width: Some(width),
            ..Default::default()
        };
        let images = [image(1, 160), image(2, 640), image(3, 320)];
        let pick = |pixels| read_image(images.iter(), pixels);
        assert_eq!(pick(64), Some(CoverId::Spotify([1; 20])));
        assert_eq!(pick(240), Some(CoverId::Spotify([3; 20])));
        assert_eq!(pick(2000), Some(CoverId::Spotify([2; 20])));
        assert_eq!(read_image([].iter(), 64), None);
    }

    #[test]
    fn reads_a_biography_as_plain_text() {
        let html = "<p>Born in <a href=\"spotify:genre:x\">Kyiv</a> &amp; raised.</p><p>5 &lt; 6";
        assert_eq!(plain_text(html), "Born in Kyiv & raised.\n5 < 6");
        assert_eq!(plain_text("a < b"), "a < b");
        assert_eq!(plain_text("&amp;lt;"), "&lt;");
    }

    #[test]
    fn keeps_only_tracks_from_the_collection() {
        let item = |uri: &str| CollectionItem {
            uri: uri.into(),
            added_at: 1,
            is_removed: false,
        };
        let items = liked_items(vec![item("spotify:album:a"), item("spotify:track:t")]);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].uri, "spotify:track:t");
    }

    #[test]
    fn reads_folders_and_permissions() {
        use librespot_protocol::playlist4_external::{ListItems, MetaItem};
        let details = |name: &str, owner: &str, can_edit| {
            let mut details = MetaItem::new();
            details
                .attributes
                .mut_or_insert_default()
                .set_name(name.into());
            details.set_owner_username(owner.into());
            details.capabilities.mut_or_insert_default().can_edit_items = can_edit;
            details
        };
        let mut list = ListItems::new();
        list.items = [
            "spotify:playlist:a",
            "spotify:start-group:1f:Road+trips+%26+%D0%B4%D1%96%D0%BC",
            "spotify:playlist:b",
            "spotify:end-group:1f",
            "spotify:playlist:c",
            "spotify:playlist:deleted",
        ]
        .map(item)
        .into();
        list.meta_items = vec![
            details("Mine", "me", None),
            MetaItem::new(),
            details("Shared", "friend", Some(true)),
            MetaItem::new(),
            details("Theirs", "friend", None),
            MetaItem::new(),
        ];
        let mut content = SelectedListContent::new();
        content.contents = Some(list).into();

        let mut lists = Vec::new();
        read_playlists(&content, "me", &mut 0, &mut lists);
        let read: Vec<_> = lists
            .iter()
            .map(|list| &list.playlist)
            .map(|list| (&*list.name, list.folder, list.depth, list.editable))
            .collect();
        assert_eq!(
            read,
            [
                ("Mine", false, 0, true),
                ("Road trips & дім", true, 0, false),
                ("Shared", false, 1, true),
                ("Theirs", false, 0, false),
            ]
        );
    }

    #[test]
    fn removes_the_copy_the_user_pointed_at() {
        let items = [
            "spotify:track:a",
            "spotify:episode:x",
            "spotify:track:b",
            "spotify:track:a",
        ]
        .map(item);
        assert_eq!(find_entry(&items, "spotify:track:a", 0), Some(0));
        assert_eq!(find_entry(&items, "spotify:track:a", 2), Some(3));
        // The playlist moved on since: any copy will do.
        assert_eq!(find_entry(&items, "spotify:track:b", 0), Some(2));
        assert_eq!(find_entry(&items, "spotify:track:gone", 0), None);

        assert_eq!(find_place(&items, 0), Some(0));
        assert_eq!(find_place(&items, 2), Some(3));
        assert_eq!(find_place(&items, 3), None);
    }

    #[test]
    fn encodes_searches() {
        assert_eq!(encode("  daft  punk "), "daft+punk");
        assert_eq!(encode("a/b дім"), "a%2Fb+%D0%B4%D1%96%D0%BC");
        assert_eq!(decode("100%"), "100%");
    }
}
