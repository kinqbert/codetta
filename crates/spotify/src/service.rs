//! Logs in and syncs on its own thread. Results go into the database; the app
//! only hears that something changed.

use std::{
    io::Write,
    net::TcpStream,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

use async_channel::{Receiver, Sender, unbounded};
use codetta_core::{
    store::Store,
    sync::{SyncError, sync_liked},
};

use crate::{
    Error, keychain,
    private::{self, LOGIN_PORT, Private},
};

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
}

enum Request {
    LogIn,
    Sync,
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
            .spawn(move || run(&database, &queue, &sender))?;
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
        self.requests.send(Request::LogIn).ok();
    }

    pub fn sync(&self) {
        self.requests.send(Request::Sync).ok();
    }
}

fn run(database: &Path, requests: &mpsc::Receiver<Request>, events: &Sender<LibraryEvent>) {
    let emit = |event| {
        events.try_send(event).ok();
    };
    let mut store = None;
    let mut request = Request::Sync;
    loop {
        if store.is_none() {
            match Store::open(database) {
                Ok(opened) => {
                    store = Some(opened);
                    // The app waits for this before it reads the library.
                    emit(LibraryEvent::Changed);
                }
                Err(error) => emit(LibraryEvent::Failed(database_error(&error))),
            }
        }
        let Some(store) = &mut store else {
            // Trying again starts here.
            match requests.recv() {
                Ok(next) => request = next,
                Err(_) => return,
            }
            continue;
        };
        let connection = match request {
            Request::LogIn => {
                emit(LibraryEvent::LoggingIn);
                log_in()
            }
            Request::Sync => match keychain::load() {
                Ok(Some(login)) => {
                    emit(LibraryEvent::Syncing);
                    Private::connect(&login)
                }
                Ok(None) => Err(Error::LoggedOut),
                Err(reason) => Err(Error::Other(reason)),
            },
        };
        let result = connection.and_then(|private| {
            emit(LibraryEvent::Syncing);
            sync(store, private, || emit(LibraryEvent::Changed))
        });
        emit(match result {
            Ok(()) => LibraryEvent::UpToDate,
            Err(Error::LoggedOut) => LibraryEvent::LoggedOut,
            Err(Error::Other(reason)) => LibraryEvent::Failed(reason),
        });
        request = match requests.recv() {
            Ok(request) => request,
            Err(_) => return,
        };
    }
}

fn database_error(error: &impl std::fmt::Display) -> String {
    format!("Library database: {error}")
}

fn log_in() -> Result<Private, Error> {
    let (private, login) = private::log_in()?;
    keychain::save(&login).map_err(Error::Other)?;
    Ok(private)
}

fn sync(store: &mut Store, mut private: Private, changed: impl FnMut()) -> Result<(), Error> {
    store
        .set_account(&private.account())
        .map_err(SyncError::from)
        .and_then(|()| sync_liked(store, &mut private, changed))
        .map_err(|error| match error {
            SyncError::Source(error) => error,
            SyncError::Store(error) => Error::Other(database_error(&error)),
        })
}
