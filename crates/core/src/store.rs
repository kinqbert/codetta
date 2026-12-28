//! The local library, in SQLite.

use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

use rusqlite::{
    Connection, ErrorCode, OpenFlags, OptionalExtension, Result, Row, Transaction, params,
};

use crate::{CoverId, Track, sync::LikedItem};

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
"];

const LIKED_TOKEN: &str = "liked_sync_token";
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
        let change = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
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
        self.db
            .prepare(
                "SELECT uri, title, artist, album, duration_ms, cover
                 FROM liked JOIN track USING (uri) ORDER BY added_at DESC, uri",
            )?
            .query_map([], read_track)?
            .collect()
    }

    /// Liked Songs whose details are still missing, newest first.
    pub fn liked_without_details(&self) -> Result<Vec<String>> {
        self.db
            .prepare(
                "SELECT uri FROM liked WHERE uri NOT IN (SELECT uri FROM track)
                 ORDER BY added_at DESC, uri",
            )?
            .query_map([], |row| row.get(0))?
            .collect()
    }

    pub fn save_tracks(&mut self, tracks: &[Track]) -> Result<()> {
        let change = self.db.transaction()?;
        {
            let mut insert = change.prepare(
                "INSERT OR REPLACE INTO track (uri, title, artist, album, duration_ms, cover)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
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
                    cover
                ])?;
            }
        }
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

    /// Notes whose library this is, and empties it if it was someone else's.
    pub fn set_account(&mut self, account: &str) -> Result<()> {
        if self.meta(ACCOUNT)?.as_deref() == Some(account) {
            return Ok(());
        }
        let change = self.db.transaction()?;
        change.execute_batch("DELETE FROM liked; DELETE FROM meta;")?;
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
}
