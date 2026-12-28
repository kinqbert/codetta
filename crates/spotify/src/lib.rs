//! Everything that talks to Spotify, except playback.

mod covers;
mod keychain;
mod private;
mod service;

pub use covers::{CoverLoader, cover_url, larger_cover, largest_cover};
pub use service::{Answer, Change, LibraryEvent, LibraryService, Remote};

/// Why a request to Spotify failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// Spotify no longer accepts our login.
    LoggedOut,
    Other(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, text: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::LoggedOut => text.write_str("you are not logged in"),
            Error::Other(reason) => text.write_str(reason),
        }
    }
}
