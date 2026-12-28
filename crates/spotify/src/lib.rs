//! Everything that talks to Spotify, except playback.

mod covers;
mod keychain;
mod private;
mod service;

pub use covers::CoverLoader;
pub use service::{LibraryEvent, LibraryService};

/// Why a request to Spotify failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// Spotify no longer accepts our login.
    LoggedOut,
    Other(String),
}
