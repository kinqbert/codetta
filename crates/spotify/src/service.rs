//! Logs in, syncs and makes changes, all on one thread. The library goes into
//! the database, and the app only hears that something changed.

use std::{
    collections::VecDeque,
    io::Write,
    net::TcpStream,
    path::{Path, PathBuf},
    sync::mpsc::{self, RecvTimeoutError, TryRecvError},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use async_channel::{Receiver, Sender, unbounded};
use codetta_core::{
    Header, Row, Track,
    store::Store,
    sync::{SyncError, sync_liked, sync_playlist, sync_playlists},
};

use crate::{
    Error,
    keychain::{self, Login},
    private::{self, LOGIN_PORT, Private},
};

/// Close the connection after this long without a request.
const KEEP_OPEN: Duration = Duration::from_secs(5 * 60);
/// Playlists in a row that may fail before we call it a network problem.
const MAX_FAILURES: u32 = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibraryEvent {
    /// Nobody is logged in.
    LoggedOut,
    /// Waiting for the user, in the browser.
    LoggingIn,
    Syncing,
    /// The database has something new.
    Changed,
    UpToDate,
    /// The last login or sync failed. The database is still good.
    Failed(String),
    /// The answer to [`LibraryService::open`]. The first part of a page may
    /// come before the whole of it.
    Opened(Remote, Result<Answer, String>),
    /// What came of a change the user made.
    Notice(String),
    /// A track is gone from a playlist, and this would put it back.
    Removed(Change),
}

/// Something only Spotify can show us.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Remote {
    Album(String),
    Artist(String),
    Search(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    pub header: Option<Header>,
    pub rows: Vec<Row>,
    /// Another answer follows, with this and more.
    pub partial: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Like(Track),
    Unlike(Track),
    Add {
        playlist: String,
        track: String,
        /// At the end if `None`. Counts like the one below.
        position: Option<usize>,
    },
    Remove {
        playlist: String,
        track: String,
        /// Counting tracks only, from 0.
        position: usize,
    },
}

enum Request {
    LogIn,
    Sync,
    Open(Remote),
    SyncPlaylist(String),
    Change(Change),
}

pub struct LibraryService {
    requests: mpsc::Sender<Request>,
    events: Receiver<LibraryEvent>,
}

impl LibraryService {
    /// Syncs right away if a login is saved.
    pub fn start(database: PathBuf) -> std::io::Result<Self> {
        let (requests, queue) = mpsc::channel();
        let (sender, events) = unbounded();
        thread::Builder::new()
            .name("library".into())
            .spawn(move || run(&database, &queue, sender))?;
        Ok(Self { requests, events })
    }

    pub fn events(&self) -> Receiver<LibraryEvent> {
        self.events.clone()
    }

    /// Opens the browser. If an earlier attempt is still waiting there, for
    /// instance because its tab was closed, that one is dropped first.
    pub fn log_in(&self) {
        if let Ok(mut waiting) = TcpStream::connect(("127.0.0.1", LOGIN_PORT)) {
            waiting
                .write_all(b"GET /login?error=cancelled HTTP/1.1\r\n\r\n")
                .ok();
        }
        self.send(Request::LogIn);
    }

    pub fn sync(&self) {
        self.send(Request::Sync);
    }

    pub fn open(&self, remote: Remote) {
        self.send(Request::Open(remote));
    }

    /// Gets one playlist now, ahead of the others.
    pub fn sync_playlist(&self, uri: String) {
        self.send(Request::SyncPlaylist(uri));
    }

    pub fn change(&self, change: Change) {
        self.send(Request::Change(change));
    }

    fn send(&self, request: Request) {
        self.requests.send(request).ok();
    }
}

fn run(database: &Path, requests: &mpsc::Receiver<Request>, events: Sender<LibraryEvent>) {
    let mut request = Request::Sync;
    let store = loop {
        match Store::open(database) {
            Ok(store) => break store,
            Err(error) => {
                events
                    .try_send(LibraryEvent::Failed(database_error(&error)))
                    .ok();
            }
        }
        // Trying again starts here.
        match requests.recv() {
            Ok(next) => request = next,
            Err(_) => return,
        }
    };
    let mut worker = Worker {
        store,
        events,
        login: None,
        connection: None,
        outdated: VecDeque::new(),
        failures: 0,
    };
    // The app waits for this before it reads the library.
    worker.emit(LibraryEvent::Changed);
    loop {
        worker.handle(request);
        // Playlists load one by one, so anything the user does comes first.
        request = loop {
            if worker.outdated.is_empty() {
                match requests.recv_timeout(KEEP_OPEN) {
                    Ok(request) => break request,
                    Err(RecvTimeoutError::Timeout) => worker.connection = None,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                // Closed now, so there is nothing left to wake up for.
                match requests.recv() {
                    Ok(request) => break request,
                    Err(_) => return,
                }
            }
            match requests.try_recv() {
                Ok(request) => break request,
                Err(TryRecvError::Empty) => worker.next_playlist(),
                Err(TryRecvError::Disconnected) => return,
            }
        };
    }
}

struct Worker {
    store: Store,
    events: Sender<LibraryEvent>,
    login: Option<Login>,
    connection: Option<Private>,
    /// Playlists still to sync.
    outdated: VecDeque<String>,
    failures: u32,
}

impl Worker {
    fn emit(&self, event: LibraryEvent) {
        self.events.try_send(event).ok();
    }

    fn handle(&mut self, request: Request) {
        match request {
            Request::LogIn => {
                self.emit(LibraryEvent::LoggingIn);
                match self.log_in() {
                    Ok(()) => self.sync(),
                    Err(error) => self.failed(error),
                }
            }
            Request::Sync => self.sync(),
            Request::SyncPlaylist(uri) => {
                let syncing = !self.outdated.is_empty();
                self.outdated.retain(|waiting| *waiting != uri);
                if let Err(error) = self.sync_playlist(&uri) {
                    self.emit(LibraryEvent::Notice(error.to_string()));
                }
                // That was the last one the sync was waiting for.
                if syncing && self.outdated.is_empty() {
                    self.emit(LibraryEvent::UpToDate);
                }
            }
            Request::Open(remote) => {
                let events = self.events.clone();
                let first = |header: &Option<Header>, rows: &[Row]| {
                    let answer = Answer {
                        header: header.clone(),
                        rows: rows.to_vec(),
                        partial: true,
                    };
                    let event = LibraryEvent::Opened(remote.clone(), Ok(answer));
                    events.try_send(event).ok();
                };
                let answer = self.connect().and_then(|spotify| match &remote {
                    Remote::Album(uri) => spotify.album(uri, &first),
                    Remote::Artist(uri) => spotify.artist(uri, &first),
                    Remote::Search(query) => spotify.search(query),
                });
                let answer = answer.map_err(|error| error.to_string());
                self.emit(LibraryEvent::Opened(remote, answer));
            }
            Request::Change(change) => {
                let event = match self.change(change) {
                    Ok(event) => event,
                    Err(error) => LibraryEvent::Notice(format!("That didn't work: {error}")),
                };
                self.emit(event);
                // Even after a failure, so the app drops what it showed early.
                self.emit(LibraryEvent::Changed);
            }
        }
    }

    fn log_in(&mut self) -> Result<(), Error> {
        self.connection = None;
        let (private, login) = private::log_in()?;
        keychain::save(&login).map_err(Error::Other)?;
        self.login = Some(login);
        self.connection = Some(private);
        Ok(())
    }

    fn connect(&mut self) -> Result<&mut Private, Error> {
        let open = self.connection.take().filter(|open| !open.is_closed());
        let connection = match open {
            Some(open) => open,
            None => {
                if self.login.is_none() {
                    self.login = keychain::load().map_err(Error::Other)?;
                }
                Private::connect(self.login.as_ref().ok_or(Error::LoggedOut)?)?
            }
        };
        Ok(self.connection.insert(connection))
    }

    fn sync(&mut self) {
        self.outdated.clear();
        self.failures = 0;
        match self.sync_lists() {
            Ok(outdated) => {
                self.outdated = outdated.into();
                if self.outdated.is_empty() {
                    self.emit(LibraryEvent::UpToDate);
                }
            }
            Err(error) => self.failed(error),
        }
    }

    /// Liked Songs and the list of playlists, but not what is in them.
    fn sync_lists(&mut self) -> Result<Vec<String>, Error> {
        let account = self.connect()?.account();
        self.emit(LibraryEvent::Syncing);
        self.store
            .set_account(&account)
            .map_err(|error| Error::Other(database_error(&error)))?;
        self.with_source(|store, spotify, changed| {
            sync_liked(store, spotify, changed)?;
            let outdated = sync_playlists(store, spotify)?;
            changed();
            Ok(outdated)
        })
    }

    fn sync_playlist(&mut self, uri: &str) -> Result<(), Error> {
        self.with_source(|store, spotify, changed| sync_playlist(store, spotify, uri, changed))
    }

    fn next_playlist(&mut self) {
        let Some(uri) = self.outdated.pop_front() else {
            return;
        };
        match self.sync_playlist(&uri) {
            Ok(()) => self.failures = 0,
            // One broken playlist shouldn't stop the rest.
            Err(Error::Other(_)) if self.failures + 1 < MAX_FAILURES => self.failures += 1,
            Err(error) => {
                self.outdated.clear();
                return self.failed(error);
            }
        }
        if self.outdated.is_empty() {
            self.emit(LibraryEvent::UpToDate);
        }
    }

    fn change(&mut self, change: Change) -> Result<LibraryEvent, Error> {
        let database = |error| Error::Other(database_error(&error));
        let done = match change {
            Change::Like(track) => {
                let now = SystemTime::now().duration_since(UNIX_EPOCH);
                let now = now.map_or(0, |time| time.as_secs() as i64);
                self.connect()?.set_liked(&track.uri, Some(now))?;
                self.store.set_liked(&track, Some(now)).map_err(database)?;
                "Added to Liked Songs"
            }
            Change::Unlike(track) => {
                self.connect()?.set_liked(&track.uri, None)?;
                self.store.set_liked(&track, None).map_err(database)?;
                "Removed from Liked Songs"
            }
            Change::Add {
                playlist,
                track,
                position,
            } => {
                self.connect()?
                    .add_to_playlist(&playlist, &track, position)?;
                self.sync_playlist(&playlist)?;
                match position {
                    Some(_) => "Back in the playlist",
                    None => "Added to playlist",
                }
            }
            Change::Remove {
                playlist,
                track,
                position,
            } => {
                self.connect()?
                    .remove_from_playlist(&playlist, &track, position)?;
                self.sync_playlist(&playlist)?;
                return Ok(LibraryEvent::Removed(Change::Add {
                    playlist,
                    track,
                    position: Some(position),
                }));
            }
        };
        Ok(LibraryEvent::Notice(done.into()))
    }

    fn with_source<T>(
        &mut self,
        work: impl FnOnce(&mut Store, &mut Private, &dyn Fn()) -> Result<T, SyncError<Error>>,
    ) -> Result<T, Error> {
        self.connect()?;
        let Some(spotify) = &mut self.connection else {
            return Err(Error::LoggedOut);
        };
        let events = &self.events;
        let changed = || {
            events.try_send(LibraryEvent::Changed).ok();
        };
        work(&mut self.store, spotify, &changed).map_err(|error| match error {
            SyncError::Source(error) => error,
            SyncError::Store(error) => Error::Other(database_error(&error)),
        })
    }

    fn failed(&mut self, error: Error) {
        let event = match error {
            Error::LoggedOut => {
                self.login = None;
                LibraryEvent::LoggedOut
            }
            Error::Other(reason) => LibraryEvent::Failed(reason),
        };
        self.emit(event);
    }
}

fn database_error(error: &impl std::fmt::Display) -> String {
    format!("Library database: {error}")
}
