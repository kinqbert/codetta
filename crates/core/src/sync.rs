//! Brings the local library in line with Spotify's.

use std::collections::HashSet;

use crate::{Playlist, Track, store::Store};

/// Tracks per request for details.
const BATCH: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LikedItem {
    pub uri: String,
    /// Unix time in seconds.
    pub added_at: i64,
    pub removed: bool,
}

pub struct LikedPage {
    pub items: Vec<LikedItem>,
    pub next: Option<String>,
    pub sync_token: String,
}

pub struct LikedChanges {
    pub items: Vec<LikedItem>,
    pub sync_token: String,
}

/// A playlist or folder as it appears in the user's list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedPlaylist {
    pub playlist: Playlist,
    /// Changes whenever the playlist does.
    pub revision: Vec<u8>,
}

/// Where the library comes from. Calls block.
pub trait Source {
    type Error;
    /// One page of Liked Songs. `None` asks for the first.
    fn liked_page(&mut self, page: Option<&str>) -> Result<LikedPage, Self::Error>;
    /// Changes since a sync, or `None` if that was too long ago.
    fn liked_changes(&mut self, token: &str) -> Result<Option<LikedChanges>, Self::Error>;
    fn playlists(&mut self) -> Result<Vec<ListedPlaylist>, Self::Error>;
    /// The URIs of a playlist's tracks, in order.
    fn playlist_tracks(&mut self, playlist: &str) -> Result<Vec<String>, Self::Error>;
    /// Details, in any order. Tracks that no longer exist may be missing.
    fn tracks(&mut self, uris: &[String]) -> Result<Vec<Track>, Self::Error>;
}

#[derive(Debug)]
pub enum SyncError<E> {
    Source(E),
    Store(rusqlite::Error),
}

impl<E> From<rusqlite::Error> for SyncError<E> {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(error)
    }
}

/// Updates Liked Songs. Calls `changed` each time there is more to show.
pub fn sync_liked<S: Source>(
    store: &mut Store,
    source: &mut S,
    mut changed: impl FnMut(),
) -> Result<(), SyncError<S::Error>> {
    let changes = match store.liked_token()? {
        Some(token) => source.liked_changes(&token).map_err(SyncError::Source)?,
        None => None,
    };
    match changes {
        Some(changes) => {
            store.update_liked(&changes.items, &changes.sync_token)?;
            if !changes.items.is_empty() {
                changed();
            }
        }
        None => {
            let (items, token) = all_liked(source).map_err(SyncError::Source)?;
            store.replace_liked(&items, &token)?;
            changed();
        }
    }

    fetch_details(store, source, changed)
}

/// Updates the list of playlists. Returns the ones whose tracks are out of date.
pub fn sync_playlists<S: Source>(
    store: &mut Store,
    source: &mut S,
) -> Result<Vec<String>, SyncError<S::Error>> {
    let playlists = source.playlists().map_err(SyncError::Source)?;
    store.replace_playlists(&playlists)?;
    Ok(store.outdated_playlists()?)
}

/// Updates the tracks of one playlist.
pub fn sync_playlist<S: Source>(
    store: &mut Store,
    source: &mut S,
    playlist: &str,
    mut changed: impl FnMut(),
) -> Result<(), SyncError<S::Error>> {
    let uris = source
        .playlist_tracks(playlist)
        .map_err(SyncError::Source)?;
    store.replace_playlist_tracks(playlist, &uris)?;
    changed();
    fetch_details(store, source, changed)
}

fn fetch_details<S: Source>(
    store: &mut Store,
    source: &mut S,
    mut changed: impl FnMut(),
) -> Result<(), SyncError<S::Error>> {
    for uris in store.without_details()?.chunks(BATCH) {
        let tracks = source.tracks(uris).map_err(SyncError::Source)?;
        store.save_tracks(&tracks)?;
        // If nothing at all came back, something else is wrong.
        if !tracks.is_empty() {
            let found: HashSet<_> = tracks.iter().map(|track| &track.uri).collect();
            let gone = uris.iter().filter(|uri| !found.contains(uri)).cloned();
            store.save_unavailable(&gone.collect::<Vec<_>>())?;
        }
        changed();
    }
    Ok(())
}

/// Returns the first page's token. Changes made while we were reading then show
/// up in the next sync, and applying one twice does no harm.
fn all_liked<S: Source>(source: &mut S) -> Result<(Vec<LikedItem>, String), S::Error> {
    let first = source.liked_page(None)?;
    let (mut items, mut token, mut next) = (first.items, first.sync_token, first.next);
    while let Some(page) = next.take() {
        let answer = source.liked_page(Some(&page))?;
        items.extend(answer.items);
        if token.is_empty() {
            token = answer.sync_token;
        }
        // A server that repeats itself must not keep us here forever.
        next = answer.next.filter(|next| *next != page);
    }
    Ok((items, token))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;

    /// Liked Songs as a log of changes. The token is how much of it was seen.
    #[derive(Default)]
    struct Fake {
        log: Vec<LikedItem>,
        full_syncs: usize,
        asked_for: usize,
        too_old: bool,
        offline_after: Option<usize>,
        /// Name, revision, tracks.
        lists: Vec<(&'static str, u8, Vec<u32>)>,
        playlists_read: Vec<String>,
    }

    impl Fake {
        fn like(&mut self, index: u32, removed: bool) {
            self.log.push(LikedItem {
                uri: demo::track(index).uri,
                added_at: self.log.len() as i64,
                removed,
            });
        }
    }

    impl Source for Fake {
        type Error = &'static str;

        fn liked_page(&mut self, page: Option<&str>) -> Result<LikedPage, Self::Error> {
            let start = page.map_or(0, |page| page.parse().unwrap());
            self.full_syncs += usize::from(start == 0);
            let end = (start + 100).min(self.log.len());
            Ok(LikedPage {
                items: self.log[start..end].to_vec(),
                next: (end < self.log.len()).then(|| end.to_string()),
                sync_token: self.log.len().to_string(),
            })
        }

        fn liked_changes(&mut self, token: &str) -> Result<Option<LikedChanges>, Self::Error> {
            let seen: usize = token.parse().unwrap();
            Ok((!self.too_old).then(|| LikedChanges {
                items: self.log[seen..].to_vec(),
                sync_token: self.log.len().to_string(),
            }))
        }

        fn playlists(&mut self) -> Result<Vec<ListedPlaylist>, Self::Error> {
            let list = |(name, revision, _): &(&str, u8, _)| ListedPlaylist {
                playlist: Playlist {
                    uri: name.to_string(),
                    name: name.to_string(),
                    folder: false,
                    depth: 0,
                    editable: true,
                },
                revision: vec![*revision],
            };
            Ok(self.lists.iter().map(list).collect())
        }

        fn playlist_tracks(&mut self, playlist: &str) -> Result<Vec<String>, Self::Error> {
            self.playlists_read.push(playlist.into());
            let (_, _, tracks) = self.lists.iter().find(|list| list.0 == playlist).unwrap();
            Ok(tracks.iter().map(|index| demo::track(*index).uri).collect())
        }

        fn tracks(&mut self, uris: &[String]) -> Result<Vec<Track>, Self::Error> {
            if self
                .offline_after
                .is_some_and(|limit| self.asked_for >= limit)
            {
                return Err("offline");
            }
            self.asked_for += uris.len();
            Ok(uris.iter().filter_map(|uri| demo::find(uri)).collect())
        }
    }

    fn titles(store: &Store) -> Vec<String> {
        let tracks = store.liked_tracks().unwrap();
        tracks.into_iter().map(|track| track.uri).collect()
    }

    #[test]
    fn syncs_fully_once_then_only_changes() {
        let mut store = Store::in_memory().unwrap();
        let mut spotify = Fake::default();
        (0..450).for_each(|index| spotify.like(index, false));
        sync_liked(&mut store, &mut spotify, || {}).unwrap();
        assert_eq!(titles(&store).len(), 450);
        assert_eq!(titles(&store)[0], demo::track(449).uri);

        spotify.like(900, false);
        spotify.like(3, true);
        let mut updates = 0;
        sync_liked(&mut store, &mut spotify, || updates += 1).unwrap();
        assert_eq!(titles(&store).len(), 450);
        assert_eq!(titles(&store)[0], demo::track(900).uri);
        assert!(!titles(&store).contains(&demo::track(3).uri));
        assert_eq!((spotify.full_syncs, spotify.asked_for), (1, 451));
        assert_eq!(updates, 2);

        // Nothing new: nothing to redraw.
        sync_liked(&mut store, &mut spotify, || panic!("no changes")).unwrap();
    }

    #[test]
    fn starts_over_when_the_last_sync_is_too_old() {
        let mut store = Store::in_memory().unwrap();
        let mut spotify = Fake::default();
        (0..3).for_each(|index| spotify.like(index, false));
        sync_liked(&mut store, &mut spotify, || {}).unwrap();
        spotify.log.remove(0);
        spotify.too_old = true;
        sync_liked(&mut store, &mut spotify, || {}).unwrap();
        assert_eq!(titles(&store).len(), 2);
        assert_eq!(spotify.full_syncs, 2);
    }

    #[test]
    fn picks_up_where_it_was_cut_off() {
        let mut store = Store::in_memory().unwrap();
        let mut spotify = Fake {
            offline_after: Some(200),
            ..Default::default()
        };
        (0..300).for_each(|index| spotify.like(index, false));
        assert!(sync_liked(&mut store, &mut spotify, || {}).is_err());
        assert_eq!(titles(&store).len(), 200);
        spotify.offline_after = None;
        sync_liked(&mut store, &mut spotify, || {}).unwrap();
        assert_eq!(titles(&store).len(), 300);
        assert_eq!((spotify.full_syncs, spotify.asked_for), (1, 300));
    }

    #[test]
    fn reads_only_playlists_that_changed() {
        let mut store = Store::in_memory().unwrap();
        let mut spotify = Fake {
            lists: vec![("a", 1, vec![5, 6, 5]), ("b", 1, vec![7])],
            ..Default::default()
        };
        let mut sync = |spotify: &mut Fake| {
            for uri in sync_playlists(&mut store, spotify).unwrap() {
                sync_playlist(&mut store, spotify, &uri, || {}).unwrap();
            }
            let tracks = store.playlist_tracks("a").unwrap();
            tracks
                .into_iter()
                .map(|track| track.uri)
                .collect::<Vec<_>>()
        };
        let uris = |indexes: &[u32]| -> Vec<_> {
            indexes
                .iter()
                .map(|index| demo::track(*index).uri)
                .collect()
        };
        // The same track twice is fine.
        assert_eq!(sync(&mut spotify), uris(&[5, 6, 5]));
        spotify.lists[0] = ("a", 2, vec![6]);
        assert_eq!(sync(&mut spotify), uris(&[6]));
        assert_eq!(spotify.playlists_read, ["a", "b", "a"]);
        spotify.lists.remove(0);
        assert!(sync(&mut spotify).is_empty());
    }

    #[test]
    fn asks_only_once_for_tracks_that_are_gone() {
        let mut store = Store::in_memory().unwrap();
        let mut spotify = Fake::default();
        spotify.like(1, false);
        spotify.like(2, false);
        spotify.log[0].uri = "spotify:track:gone".into();
        sync_liked(&mut store, &mut spotify, || {}).unwrap();
        assert_eq!(spotify.asked_for, 2);
        sync_liked(&mut store, &mut spotify, || {}).unwrap();
        assert_eq!(spotify.asked_for, 2);
        assert_eq!(store.liked_tracks().unwrap().len(), 2);
    }
}
