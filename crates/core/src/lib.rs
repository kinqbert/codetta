//! Models and logic. Knows nothing about GPUI, Spotify or Soloist.

pub mod demo;
pub mod lru;
pub mod queue;
pub mod store;
pub mod sync;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CoverId {
    Demo(u32),
    /// The ID of an image on Spotify's servers.
    Spotify([u8; 20]),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Track {
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u32,
    pub cover: Option<CoverId>,
    /// Empty when unknown, like the next one.
    pub album_uri: String,
    /// The first artist, if there are several.
    pub artist_uri: String,
}

/// A playlist, or a folder of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Playlist {
    pub uri: String,
    pub name: String,
    pub folder: bool,
    /// How many folders it is in.
    pub depth: u8,
    /// Whether we may add and remove tracks.
    pub editable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Album {
    pub uri: String,
    pub title: String,
    /// The year, or whatever else tells it apart.
    pub detail: String,
    pub cover: Option<CoverId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Artist {
    pub uri: String,
    pub name: String,
    pub cover: Option<CoverId>,
}

/// What stands above the list on an album's or artist's page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Header {
    pub title: String,
    pub detail: String,
    /// Large enough for the header.
    pub cover: Option<CoverId>,
    /// Who made the album. An artist's own page has nobody here.
    pub artist: Option<Artist>,
    /// A few paragraphs about an artist. Often empty.
    pub about: String,
}

/// One line in a list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Track(Track),
    Playlist(Playlist),
    Album(Album),
    Artist(Artist),
    Heading(String),
}

impl Row {
    /// Empty for headings.
    pub fn uri(&self) -> &str {
        match self {
            Row::Track(track) => &track.uri,
            Row::Playlist(playlist) => &playlist.uri,
            Row::Album(album) => &album.uri,
            Row::Artist(artist) => &artist.uri,
            Row::Heading(_) => "",
        }
    }

    pub fn cover(&self) -> Option<CoverId> {
        match self {
            Row::Track(track) => track.cover,
            Row::Album(album) => album.cover,
            Row::Artist(artist) => artist.cover,
            Row::Playlist(_) | Row::Heading(_) => None,
        }
    }

    /// Headings and folders are only there to be read.
    pub fn selectable(&self) -> bool {
        match self {
            Row::Playlist(playlist) => !playlist.folder,
            Row::Heading(_) => false,
            Row::Track(_) | Row::Album(_) | Row::Artist(_) => true,
        }
    }
}

impl Track {
    /// `m:ss`
    pub fn length(&self) -> String {
        clock(self.duration_ms as u64)
    }
}

/// Milliseconds as `m:ss`.
pub fn clock(ms: u64) -> String {
    format!("{}:{:02}", ms / 60_000, ms / 1_000 % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_pads_seconds() {
        assert_eq!(clock(185_900), "3:05");
    }
}
