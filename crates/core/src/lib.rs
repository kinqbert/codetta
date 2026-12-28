//! Models and logic. Knows nothing about GPUI, Spotify or Soloist.

pub mod demo;
pub mod lru;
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
