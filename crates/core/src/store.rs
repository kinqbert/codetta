//! The local library, in SQLite.

use std::{
    collections::HashSet,
    path::Path,
    thread,
    time::{Duration, Instant},
};

use rusqlite::{
    Connection, ErrorCode, OpenFlags, OptionalExtension, Result, Row, Transaction,
    TransactionBehavior, params,
};

use crate::{
    CoverId, Playlist, Track,
    queue::{Repeat, Session},
    sync::{LikedItem, ListedPlaylist},
};

/// Each entry upgrades the schema by one version. Only ever add to the end.
const MIGRATIONS: &[&str] = &["
    CREATE TABLE track (
        uri TEXT PRIMARY KEY,
        title TEXT NOT NULL,
        artist TEXT NOT NULL,
        album TEXT NOT NULL,
        duration_ms INTEGER NOT NULL,
        cover BLOB
    ) WITHOUT ROWID;
    CREATE TABLE liked (
        uri TEXT PRIMARY KEY,
        added_at INTEGER NOT NULL
    ) WITHOUT ROWID;
    CREATE INDEX liked_by_date ON liked (added_at DESC, uri);
    CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
", "
    ALTER TABLE track RENAME TO old_track;
    CREATE TABLE track (
        id INTEGER PRIMARY KEY,
        uri TEXT NOT NULL UNIQUE,
        title TEXT NOT NULL,
        artist TEXT NOT NULL,
        album TEXT NOT NULL,
        duration_ms INTEGER NOT NULL,
        cover BLOB,
        album_uri TEXT NOT NULL,
        artist_uri TEXT NOT NULL,
        -- 0 means it was saved before we kept everything above.
        complete INTEGER NOT NULL
    );
    INSERT INTO track (uri, title, artist, album, duration_ms, cover, album_uri, artist_uri, complete)
        SELECT uri, title, artist, album, duration_ms, cover, '', '', 0 FROM old_track;
    DROP TABLE old_track;

    CREATE VIRTUAL TABLE track_search USING fts5(
        title, artist, album,
        content = 'track', content_rowid = 'id',
        tokenize = 'unicode61 remove_diacritics 2', prefix = '1 2 3'
    );
    INSERT INTO track_search (track_search) VALUES ('rebuild');
    CREATE TRIGGER track_added AFTER INSERT ON track BEGIN
        INSERT INTO track_search (rowid, title, artist, album)
            VALUES (new.id, new.title, new.artist, new.album);
    END;
    CREATE TRIGGER track_changed AFTER UPDATE ON track BEGIN
        INSERT INTO track_search (track_search, rowid, title, artist, album)
            VALUES ('delete', old.id, old.title, old.artist, old.album);
        INSERT INTO track_search (rowid, title, artist, album)
            VALUES (new.id, new.title, new.artist, new.album);
    END;

    CREATE TABLE playlist (
        position INTEGER PRIMARY KEY,
        uri TEXT NOT NULL,
        name TEXT NOT NULL,
        folder INTEGER NOT NULL,
        depth INTEGER NOT NULL,
        editable INTEGER NOT NULL,
        revision BLOB NOT NULL
    );
    CREATE TABLE playlist_track (
        playlist TEXT NOT NULL,
        position INTEGER NOT NULL,
        uri TEXT NOT NULL,
        PRIMARY KEY (playlist, position)
    ) WITHOUT ROWID;
    CREATE INDEX playlist_track_by_uri ON playlist_track (uri);
    -- Which revision of a playlist its tracks above are from.
    CREATE TABLE playlist_synced (uri TEXT PRIMARY KEY, revision BLOB NOT NULL) WITHOUT ROWID;
", "
    -- One row for each time a track played. `at` is when it began, in Unix time.
    CREATE TABLE play (
        id INTEGER PRIMARY KEY,
        at INTEGER NOT NULL,
        uri TEXT NOT NULL,
        listened_ms INTEGER NOT NULL
    );
    CREATE INDEX play_by_time ON play (at);
    CREATE INDEX play_by_track ON play (uri, at);

    -- The queue as we left it. The first table has one row, or none.
    CREATE TABLE session (
        id INTEGER PRIMARY KEY CHECK (id = 0),
        current INTEGER,
        position_ms INTEGER NOT NULL,
        shuffle INTEGER NOT NULL,
        repeat INTEGER NOT NULL
    );
    CREATE TABLE session_track (
        position INTEGER PRIMARY KEY,
        uri TEXT NOT NULL,
        place INTEGER
    );
"];

const LIKED_TOKEN: &str = "liked_sync_token";
/// Enough to scroll through, few enough to be instant.
const SEARCH_LIMIT: usize = 200;
const HISTORY_LIMIT: usize = 500;
const TRACK: &str = "track.uri, track.title, track.artist, track.album, track.duration_ms,
    track.cover, track.album_uri, track.artist_uri";
const ACCOUNT: &str = "account";
/// How long to wait for another connection to finish.
const PATIENCE: Duration = Duration::from_secs(5);

pub struct Store {
    db: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        Self::prepare(Connection::open(path)?)
    }

    /// Opens a library for reading, without setting it up. Fails if there is
    /// none yet. Unlike [`Store::open`], this never waits for a writer.
    pub fn open_existing(path: &Path) -> Result<Self> {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let db = Connection::open_with_flags(path, flags)?;
        db.busy_timeout(PATIENCE)?;
        Ok(Self { db })
    }

    pub fn in_memory() -> Result<Self> {
        Self::prepare(Connection::open_in_memory()?)
    }

    fn prepare(mut db: Connection) -> Result<Self> {
        db.busy_timeout(PATIENCE)?;
        use_wal(&db)?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        // Takes the write lock first, so two connections can't both migrate.
        let change = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: u32 = change.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        for migration in MIGRATIONS.iter().skip(version as usize) {
            change.execute_batch(migration)?;
        }
        if (version as usize) < MIGRATIONS.len() {
            change.pragma_update(None, "user_version", MIGRATIONS.len() as u32)?;
        }
        change.commit()?;
        Ok(Self { db })
    }

    /// Liked Songs, newest first. Leaves out tracks we have no details for yet.
    pub fn liked_tracks(&self) -> Result<Vec<Track>> {
        self.tracks(
            "FROM liked JOIN track USING (uri) ORDER BY added_at DESC, liked.uri",
            [],
        )
    }

    pub fn liked_uris(&self) -> Result<HashSet<String>> {
        self.db
            .prepare("SELECT uri FROM liked")?
            .query_map([], |row| row.get(0))?
            .collect()
    }

    pub fn playlists(&self) -> Result<Vec<Playlist>> {
        self.db
            .prepare("SELECT uri, name, folder, depth, editable FROM playlist ORDER BY position")?
            .query_map([], |row| {
                Ok(Playlist {
                    uri: row.get(0)?,
                    name: row.get(1)?,
                    folder: row.get(2)?,
                    depth: row.get(3)?,
                    editable: row.get(4)?,
                })
            })?
            .collect()
    }

    pub fn playlist_tracks(&self, playlist: &str) -> Result<Vec<Track>> {
        self.tracks(
            "FROM playlist_track JOIN track USING (uri) WHERE playlist = ?1 ORDER BY position",
            [playlist],
        )
    }

    /// Finds tracks in the library: every word must start a word in the title,
    /// artist or album.
    pub fn search(&self, query: &str) -> Result<Vec<Track>> {
        // Quoted, so nothing the user types is taken for search syntax.
        let words: Vec<_> = query
            .split(|letter: char| !letter.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(|word| format!("\"{word}\"*"))
            .collect();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        self.tracks(
            &format!(
                "FROM track_search JOIN track ON track.id = track_search.rowid
                 WHERE track_search MATCH ?1
                   AND (EXISTS (SELECT 1 FROM liked WHERE liked.uri = track.uri)
                     OR EXISTS (SELECT 1 FROM playlist_track WHERE playlist_track.uri = track.uri))
                 ORDER BY bm25(track_search, 3, 2, 1) LIMIT {SEARCH_LIMIT}"
            ),
            [words.join(" ")],
        )
    }

    fn tracks(&self, rest: &str, params: impl rusqlite::Params) -> Result<Vec<Track>> {
        self.db
            .prepare(&format!("SELECT {TRACK} {rest}"))?
            .query_map(params, read_track)?
            .collect()
    }

    /// Library tracks whose details are missing or incomplete.
    pub fn without_details(&self) -> Result<Vec<String>> {
        self.db
            .prepare(
                "SELECT uri FROM (
                     SELECT uri, added_at FROM liked UNION ALL SELECT uri, 0 FROM playlist_track
                 )
                 WHERE uri NOT IN (SELECT uri FROM track WHERE complete)
                 GROUP BY uri ORDER BY max(added_at) DESC, uri",
            )?
            .query_map([], |row| row.get(0))?
            .collect()
    }

    pub fn save_tracks(&mut self, tracks: &[Track]) -> Result<()> {
        let change = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        write_tracks(&change, tracks)?;
        change.commit()
    }

    /// Stands in for tracks Spotify no longer has, so we don't ask again.
    pub fn save_unavailable(&mut self, uris: &[String]) -> Result<()> {
        let change = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for uri in uris {
            change.execute(
                "INSERT INTO track (uri, title, artist, album, duration_ms, album_uri, artist_uri, complete)
                 VALUES (?1, 'Unavailable track', '', '', 0, '', '', 1)
                 ON CONFLICT (uri) DO UPDATE SET complete = 1",
                [uri],
            )?;
        }
        change.commit()
    }

    /// `added_at` is `None` to unlike. The next sync brings the same change
    /// again, which does no harm.
    pub fn set_liked(&mut self, track: &Track, added_at: Option<i64>) -> Result<()> {
        let change = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(added_at) = added_at {
            write_tracks(&change, std::slice::from_ref(track))?;
            change.execute(
                "INSERT OR REPLACE INTO liked (uri, added_at) VALUES (?1, ?2)",
                params![track.uri, added_at],
            )?;
        } else {
            change.execute("DELETE FROM liked WHERE uri = ?1", [&track.uri])?;
        }
        change.commit()
    }

    /// Saves the list of playlists. Their tracks stay until synced again.
    pub fn replace_playlists(&mut self, playlists: &[ListedPlaylist]) -> Result<()> {
        let change = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        change.execute("DELETE FROM playlist", [])?;
        {
            let mut insert = change.prepare(
                "INSERT INTO playlist (position, uri, name, folder, depth, editable, revision)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for (position, listed) in playlists.iter().enumerate() {
                let playlist = &listed.playlist;
                insert.execute(params![
                    position as i64,
                    playlist.uri,
                    playlist.name,
                    playlist.folder,
                    playlist.depth,
                    playlist.editable,
                    listed.revision
                ])?;
            }
        }
        change.execute_batch(
            "DELETE FROM playlist_track WHERE playlist NOT IN (SELECT uri FROM playlist);
             DELETE FROM playlist_synced WHERE uri NOT IN (SELECT uri FROM playlist);",
        )?;
        change.commit()
    }

    /// Playlists that changed since their tracks were saved, in list order.
    pub fn outdated_playlists(&self) -> Result<Vec<String>> {
        self.db
            .prepare(
                "SELECT uri FROM playlist WHERE NOT folder AND NOT EXISTS (
                     SELECT 1 FROM playlist_synced AS synced
                     WHERE synced.uri = playlist.uri AND synced.revision = playlist.revision
                 ) GROUP BY uri ORDER BY min(position)",
            )?
            .query_map([], |row| row.get(0))?
            .collect()
    }

    pub fn replace_playlist_tracks(&mut self, playlist: &str, uris: &[String]) -> Result<()> {
        let change = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        change.execute("DELETE FROM playlist_track WHERE playlist = ?1", [playlist])?;
        {
            let mut insert = change.prepare(
                "INSERT INTO playlist_track (playlist, position, uri) VALUES (?1, ?2, ?3)",
            )?;
            for (position, uri) in uris.iter().enumerate() {
                insert.execute(params![playlist, position as i64, uri])?;
            }
        }
        // The revision we knew before asking: if it changed since, the next
        // sync sees a difference and asks again.
        change.execute(
            "INSERT OR REPLACE INTO playlist_synced (uri, revision)
             SELECT uri, revision FROM playlist WHERE uri = ?1 LIMIT 1",
            [playlist],
        )?;
        change.commit()
    }

    pub fn liked_token(&self) -> Result<Option<String>> {
        self.meta(LIKED_TOKEN)
    }

    pub fn replace_liked(&mut self, items: &[LikedItem], token: &str) -> Result<()> {
        let change = self.db.transaction()?;
        change.execute("DELETE FROM liked", [])?;
        write_liked(&change, items, token)?;
        change.commit()
    }

    pub fn update_liked(&mut self, items: &[LikedItem], token: &str) -> Result<()> {
        let change = self.db.transaction()?;
        write_liked(&change, items, token)?;
        change.commit()
    }

    /// Notes that a track played. `at` is when it began.
    pub fn add_play(&mut self, track: &Track, at: i64, listened_ms: u64) -> Result<()> {
        let change = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        write_unknown(&change, [track])?;
        change.execute(
            "INSERT INTO play (at, uri, listened_ms) VALUES (?1, ?2, ?3)",
            params![at, track.uri, listened_ms as i64],
        )?;
        change.commit()
    }

    /// The last tracks that really played, newest first, with the local date.
    /// Half a minute counts, or half of a shorter track.
    pub fn recent_plays(&self) -> Result<Vec<(String, Track)>> {
        self.db
            .prepare(&format!(
                "SELECT {TRACK}, CASE date(at, 'unixepoch', 'localtime')
                     WHEN date('now', 'localtime') THEN 'Today'
                     WHEN date('now', 'localtime', '-1 day') THEN 'Yesterday'
                     ELSE strftime('%w %Y-%m-%d', at, 'unixepoch', 'localtime') END,
                     strftime('%Y', 'now', 'localtime')
                 FROM play JOIN track USING (uri)
                 WHERE listened_ms >= min(30000, track.duration_ms / 2)
                 ORDER BY at DESC, play.id DESC LIMIT {HISTORY_LIMIT}"
            ))?
            .query_map([], |row| {
                let day: String = row.get(8)?;
                let this_year: String = row.get(9)?;
                Ok((day_name(&day, &this_year).unwrap_or(day), read_track(row)?))
            })?
            .collect()
    }

    /// Every track heard so far, skipped ones too.
    pub fn play_count(&self) -> Result<u64> {
        self.db
            .query_row("SELECT count(*) FROM play", [], |row| row.get::<_, i64>(0))
            .map(|count| count as u64)
    }

    pub fn save_session(&mut self, session: &Session) -> Result<()> {
        let change = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        write_unknown(&change, session.tracks.iter().map(|(track, _)| track))?;
        change.execute("DELETE FROM session_track", [])?;
        {
            let mut insert = change
                .prepare("INSERT INTO session_track (position, uri, place) VALUES (?1, ?2, ?3)")?;
            for (position, (track, place)) in session.tracks.iter().enumerate() {
                let place = place.map(|place| place as i64);
                insert.execute(params![position as i64, track.uri, place])?;
            }
        }
        change.execute(
            "INSERT OR REPLACE INTO session (id, current, position_ms, shuffle, repeat)
             VALUES (0, ?1, ?2, ?3, ?4)",
            params![
                session.current.map(|current| current as i64),
                session.position_ms as i64,
                session.shuffle,
                session.repeat as i64
            ],
        )?;
        change.commit()
    }

    pub fn session(&self) -> Result<Option<Session>> {
        let session = self
            .db
            .query_row(
                "SELECT current, position_ms, shuffle, repeat FROM session",
                [],
                |row| {
                    Ok(Session {
                        tracks: Vec::new(),
                        current: row
                            .get::<_, Option<i64>>(0)?
                            .map(|current| current as usize),
                        position_ms: row.get::<_, i64>(1)? as u64,
                        shuffle: row.get(2)?,
                        repeat: match row.get::<_, i64>(3)? {
                            1 => Repeat::All,
                            2 => Repeat::One,
                            _ => Repeat::Off,
                        },
                    })
                },
            )
            .optional()?;
        let Some(mut session) = session else {
            return Ok(None);
        };
        session.tracks = self
            .db
            .prepare(&format!(
                "SELECT {TRACK}, place FROM session_track JOIN track USING (uri) ORDER BY position"
            ))?
            .query_map([], |row| {
                let place: Option<i64> = row.get(8)?;
                Ok((read_track(row)?, place.map(|place| place as usize)))
            })?
            .collect::<Result<_>>()?;
        Ok(Some(session))
    }

    /// Notes whose library this is, and empties it if it was someone else's.
    pub fn set_account(&mut self, account: &str) -> Result<()> {
        if self.meta(ACCOUNT)?.as_deref() == Some(account) {
            return Ok(());
        }
        let change = self.db.transaction()?;
        change.execute_batch(
            "DELETE FROM liked; DELETE FROM meta; DELETE FROM playlist;
             DELETE FROM playlist_track; DELETE FROM playlist_synced;",
        )?;
        set_meta(&change, ACCOUNT, account)?;
        change.commit()
    }

    fn meta(&self, key: &str) -> Result<Option<String>> {
        self.db
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()
    }
}

/// Lets the UI read while a sync writes. SQLite ignores the busy timeout for
/// this one change, so wait here if another connection is making it too.
fn use_wal(db: &Connection) -> Result<()> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        match db.pragma_update(None, "journal_mode", "WAL") {
            Err(error)
                if error.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
}

fn write_tracks(change: &Transaction, tracks: &[Track]) -> Result<()> {
    let mut insert = change.prepare(
        "INSERT INTO track (uri, title, artist, album, duration_ms, cover, album_uri, artist_uri, complete)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1)
         ON CONFLICT (uri) DO UPDATE SET
             title = excluded.title, artist = excluded.artist, album = excluded.album,
             duration_ms = excluded.duration_ms, cover = excluded.cover,
             album_uri = excluded.album_uri, artist_uri = excluded.artist_uri, complete = 1",
    )?;
    for track in tracks {
        let cover = match &track.cover {
            Some(CoverId::Spotify(id)) => Some(&id[..]),
            _ => None,
        };
        insert.execute(params![
            track.uri,
            track.title,
            track.artist,
            track.album,
            track.duration_ms,
            cover,
            track.album_uri,
            track.artist_uri
        ])?;
    }
    Ok(())
}

/// Saves tracks we have never seen, without touching what we know of the others.
/// Those we didn't start ourselves come without an album, so they are incomplete.
fn write_unknown<'a>(
    change: &Transaction,
    tracks: impl IntoIterator<Item = &'a Track>,
) -> Result<()> {
    let mut known = change.prepare("SELECT 1 FROM track WHERE uri = ?1")?;
    for track in tracks {
        if known.exists([&track.uri])? {
            continue;
        }
        write_tracks(change, std::slice::from_ref(track))?;
        if track.album_uri.is_empty() {
            change.execute("UPDATE track SET complete = 0 WHERE uri = ?1", [&track.uri])?;
        }
    }
    Ok(())
}

fn write_liked(change: &Transaction, items: &[LikedItem], token: &str) -> Result<()> {
    let mut add = change.prepare("INSERT OR REPLACE INTO liked (uri, added_at) VALUES (?1, ?2)")?;
    let mut remove = change.prepare("DELETE FROM liked WHERE uri = ?1")?;
    for item in items {
        if item.removed {
            remove.execute([&item.uri])?;
        } else {
            add.execute(params![item.uri, item.added_at])?;
        }
    }
    set_meta(change, LIKED_TOKEN, token)
}

fn set_meta(change: &Transaction, key: &str, value: &str) -> Result<()> {
    change.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
        [key, value],
    )?;
    Ok(())
}

/// Turns `1 1970-01-12` into `Monday, 12 January 1970`, without this year.
fn day_name(day: &str, this_year: &str) -> Option<String> {
    const DAYS: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let (weekday, date) = day.split_once(' ')?;
    let weekday = DAYS.get(weekday.parse::<usize>().ok()?)?;
    let mut parts = date.split('-');
    let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
    let month = MONTHS.get(month.parse::<usize>().ok()?.checked_sub(1)?)?;
    let day = day.trim_start_matches('0');
    let year = match year == this_year {
        true => String::new(),
        false => format!(" {year}"),
    };
    Some(format!("{weekday}, {day} {month}{year}"))
}

fn read_track(row: &Row) -> Result<Track> {
    let cover: Option<Vec<u8>> = row.get(5)?;
    Ok(Track {
        uri: row.get(0)?,
        title: row.get(1)?,
        artist: row.get(2)?,
        album: row.get(3)?,
        duration_ms: row.get(4)?,
        cover: cover
            .and_then(|id| id.try_into().ok())
            .map(CoverId::Spotify),
        album_uri: row.get(6)?,
        artist_uri: row.get(7)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reopening_keeps_data_and_skips_old_migrations() {
        let path = std::env::temp_dir().join(format!("codetta-store-{}.db", std::process::id()));
        std::fs::remove_file(&path).ok();
        let mut track = crate::demo::track(1);
        track.cover = Some(CoverId::Spotify([7; 20]));
        let item = LikedItem {
            uri: track.uri.clone(),
            added_at: 5,
            removed: false,
        };
        let mut store = Store::open(&path).unwrap();
        store.set_account("me").unwrap();
        store.save_tracks(std::slice::from_ref(&track)).unwrap();
        store.replace_liked(&[item], "token").unwrap();
        drop(store);

        let mut store = Store::open(&path).unwrap();
        assert_eq!(store.liked_tracks().unwrap(), [track]);
        store.set_account("me").unwrap();
        assert_eq!(store.liked_token().unwrap().as_deref(), Some("token"));
        store.set_account("someone else").unwrap();
        assert!(store.liked_tracks().unwrap().is_empty());
        assert_eq!(store.liked_token().unwrap(), None);
        drop(store);
        std::fs::remove_file(&path).unwrap();
    }

    fn like(store: &mut Store, title: &str, artist: &str) -> Track {
        let track = Track {
            uri: format!("spotify:track:{title}"),
            title: title.into(),
            artist: artist.into(),
            cover: None,
            ..crate::demo::track(1)
        };
        store.set_liked(&track, Some(1)).unwrap();
        track
    }

    #[test]
    fn upgrades_a_version_1_library() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(MIGRATIONS[0]).unwrap();
        db.execute_batch(
            "PRAGMA user_version = 1;
             INSERT INTO track VALUES ('spotify:track:a', 'Old Song', 'Band', 'Album', 1000, NULL);
             INSERT INTO liked VALUES ('spotify:track:a', 1);",
        )
        .unwrap();
        db = Store::prepare(db).unwrap().db;
        let store = Store { db };
        assert_eq!(store.liked_tracks().unwrap().len(), 1);
        assert_eq!(store.search("old").unwrap().len(), 1);
        // Still shown, but fetched again for what version 1 didn't keep.
        assert_eq!(store.without_details().unwrap(), ["spotify:track:a"]);
    }

    #[test]
    fn searches_word_starts_in_any_script() {
        let mut store = Store::in_memory().unwrap();
        let cafe = like(&mut store, "Café Müller", "Нічна Хвиля");
        like(&mut store, "Something Else", "Other Band");
        let find = |store: &Store, query| store.search(query).unwrap();
        assert_eq!(find(&store, "cafe mul"), std::slice::from_ref(&cafe));
        assert_eq!(find(&store, "ХВИ caf"), std::slice::from_ref(&cafe));
        assert!(find(&store, "ller").is_empty());
        for odd in ["", "  ", "\"", "* OR", "title:", "NEAR(", "-"] {
            store.search(odd).unwrap();
        }
        store.set_liked(&cafe, None).unwrap();
        assert!(find(&store, "cafe").is_empty(), "no longer in the library");
    }

    #[test]
    fn search_follows_renames() {
        let mut store = Store::in_memory().unwrap();
        let mut track = like(&mut store, "Before", "Band");
        track.title = "After".into();
        store.save_tracks(&[track]).unwrap();
        assert!(store.search("before").unwrap().is_empty());
        assert_eq!(store.search("after").unwrap().len(), 1);
    }
    #[test]
    fn remembers_plays_and_the_session() {
        let mut store = Store::in_memory().unwrap();
        let song = |index| Track {
            cover: None,
            album_uri: "album".into(),
            ..crate::demo::track(index)
        };
        store.save_tracks(&[song(1)]).unwrap();
        let renamed = Track {
            title: "Less is known".into(),
            ..song(1)
        };
        let now: i64 = store
            .db
            .query_row("SELECT unixepoch('now')", [], |row| row.get(0))
            .unwrap();
        store.add_play(&song(2), 1_000_000, 200_000).unwrap();
        store.add_play(&song(3), now, 6_000).unwrap();
        store.add_play(&renamed, now, 40_000).unwrap();
        // The skipped one is saved, but isn't shown.
        let plays = store.recent_plays().unwrap();
        assert_eq!(plays.len(), 2);
        assert_eq!(plays[0], ("Today".into(), song(1)));
        // The exact day depends on the time zone.
        assert!(plays[1].0.ends_with(" January 1970"), "{}", plays[1].0);
        let day = |day, year| day_name(day, year).unwrap();
        assert_eq!(day("6 2026-12-05", "2026"), "Saturday, 5 December");
        assert_eq!(day("6 2026-12-05", "2027"), "Saturday, 5 December 2026");
        assert_eq!(day_name("Today", "2026"), None);

        assert_eq!(store.session().unwrap(), None);
        let mut session = Session {
            tracks: vec![(song(4), None), (song(1), Some(7)), (song(1), Some(8))],
            current: Some(1),
            position_ms: 5_000,
            shuffle: true,
            repeat: Repeat::One,
        };
        store.save_session(&session).unwrap();
        assert_eq!(store.session().unwrap().as_ref(), Some(&session));
        session.tracks.pop();
        session.current = None;
        store.save_session(&session).unwrap();
        assert_eq!(store.session().unwrap(), Some(session));
    }
}
