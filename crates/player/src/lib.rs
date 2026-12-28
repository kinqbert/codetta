//! Playback. The app talks to a [`Player`] and never to Soloist directly.

mod fake;
pub mod install;
mod protocol;
pub mod soloist;

use std::time::{SystemTime, UNIX_EPOCH};

pub use async_channel::Receiver;
pub use fake::FakePlayer;
pub use soloist::SoloistPlayer;

pub trait Player: Send + Sync {
    /// Queues a command and returns at once. Results arrive as events.
    fn send(&self, command: PlayerCommand) -> Result<(), NotConnected>;
    /// Each event goes to one receiver, so call this once.
    fn events(&self) -> Receiver<PlayerEvent>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotConnected;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlayerCommand {
    /// Starts a Spotify URI, or resumes when there is none.
    Play(Option<String>),
    Pause,
    Next,
    /// Plays this track after the current one, and after others added before.
    Enqueue(String),
    /// Milliseconds from the start.
    Seek(u64),
    /// Whether to play the current track again when it ends.
    SetRepeat(bool),
    /// 0 to 100.
    SetVolume(u8),
    /// Asks for the full state again.
    Refresh,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PlayerEvent {
    Connection(Connection),
    LoggedIn(bool),
    Track(Option<NowPlaying>),
    Status(Status),
    Position(Position),
    Volume(u8),
    /// A command was refused.
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Connection {
    /// Starting, or restarting after a crash.
    Starting,
    Connected,
    /// The Soloist build is over 90 days old. Final.
    Expired,
    /// Gave up after several attempts. Final.
    Failed(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Idle,
    Playing,
    Paused,
    Buffering,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NowPlaying {
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub duration_ms: u64,
}

/// A known position at a known time. The current one is computed, not polled.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Position {
    pub ms: u64,
    /// Unix time in milliseconds.
    pub at: u64,
    /// 0 when not advancing.
    pub speed: f64,
}

impl Position {
    pub fn now(ms: u64, speed: f64) -> Self {
        let at = unix_ms();
        Self { ms, at, speed }
    }

    pub fn current(&self) -> u64 {
        self.at_time(unix_ms())
    }

    fn at_time(&self, now: u64) -> u64 {
        self.ms + (now.saturating_sub(self.at) as f64 * self.speed) as u64
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_advances_with_speed() {
        let mut position = Position {
            ms: 1_000,
            at: 50_000,
            speed: 1.0,
        };
        assert_eq!(position.at_time(52_500), 3_500);
        // A clock that jumped back must not underflow.
        assert_eq!(position.at_time(40_000), 1_000);
        position.speed = 0.0;
        assert_eq!(position.at_time(52_500), 1_000);
    }
}
