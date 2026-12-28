//! Models and logic. Knows nothing about GPUI, Spotify or Soloist.

pub mod demo;
pub mod lru;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CoverId(pub u32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Track {
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub seconds: u32,
    pub cover: CoverId,
}

impl Track {
    /// `m:ss`
    pub fn length(&self) -> String {
        format!("{}:{:02}", self.seconds / 60, self.seconds % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_pads_seconds() {
        let mut track = demo::track(0);
        track.seconds = 185;
        assert_eq!(track.length(), "3:05");
    }
}
