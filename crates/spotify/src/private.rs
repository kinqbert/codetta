//! Spotify's private API, through librespot. Its answers can change without
//! notice, so missing pieces are skipped rather than treated as errors.

use std::{future::Future, time::Duration};

use codetta_core::{
    CoverId, Track,
    sync::{LikedChanges, LikedItem, LikedPage, Source},
};
use http::{HeaderMap, HeaderValue, Method, header};
use librespot_core::{Session, SessionConfig, authentication::Credentials, error::ErrorKind};
use librespot_oauth::OAuthClientBuilder;
use librespot_protocol::{
    authentication::AuthenticationType,
    extended_metadata::{BatchedEntityRequest, EntityRequest, ExtensionQuery},
    extension_kind::ExtensionKind,
    metadata,
};
use protobuf::{EnumOrUnknown, Message as _};
use tokio::runtime::Runtime;

use crate::{Error, keychain::Login};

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

    fn collection<Q: prost::Message, A: prost::Message + Default>(
        &self,
        endpoint: &str,
        request: &Q,
    ) -> Result<A, Error> {
        let kind = HeaderValue::from_static("application/vnd.collection-v2.spotify.proto");
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_TYPE, kind.clone());
        headers.insert(header::ACCEPT, kind);
        let body = request.encode_to_vec();
        let answer = wait(
            &self.runtime,
            self.session
                .spclient()
                .request(&Method::POST, endpoint, Some(headers), Some(&body)),
        )?;
        A::decode(answer).map_err(|error| Error::Other(format!("Unexpected answer: {error}")))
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

    fn tracks(&mut self, uris: &[String]) -> Result<Vec<Track>, Error> {
        let request = BatchedEntityRequest {
            entity_request: uris
                .iter()
                .map(|uri| EntityRequest {
                    entity_uri: uri.clone(),
                    query: vec![ExtensionQuery {
                        extension_kind: EnumOrUnknown::new(ExtensionKind::TRACK_V4),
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
        let tracks = answer
            .extended_metadata
            .into_iter()
            .flat_map(|list| list.extension_data)
            .filter_map(|entry| {
                let details = entry.extension_data.into_option()?;
                read_track(entry.entity_uri, &details.value)
            })
            .collect();
        Ok(tracks)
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
        .filter(|item| item.uri.starts_with("spotify:track:"))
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
    let images = track.album.cover_group.image.iter();
    // 64 pixels wide: exactly a row's cover on a 2x display.
    let cover = images
        .chain(&track.album.cover)
        .find(|image| image.size() == metadata::image::Size::SMALL)
        .and_then(|image| image.file_id().try_into().ok());
    Some(Track {
        uri,
        title: track.name().to_owned(),
        artist: artists.join(", "),
        album: track.album.name().to_owned(),
        duration_ms: track.duration().try_into().unwrap_or(0),
        cover: cover.map(CoverId::Spotify),
    })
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
            })
        );
        // Nearly empty answers still give a row.
        assert_eq!(
            read_track("spotify:track:y".into(), &[]).unwrap().cover,
            None
        );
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
}
