//! A silent player for demo mode and UI tests.

use std::sync::Mutex;

use async_channel::{Receiver, Sender, unbounded};
use codetta_core::demo;

use crate::{
    Connection, NotConnected, NowPlaying, Player, PlayerCommand, PlayerEvent, Position, Status,
};

pub struct FakePlayer {
    sender: Sender<PlayerEvent>,
    receiver: Receiver<PlayerEvent>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    track: Option<NowPlaying>,
    status: Status,
    position: Position,
    volume: u8,
}

impl Default for FakePlayer {
    fn default() -> Self {
        let (sender, receiver) = unbounded();
        let player = Self {
            sender,
            receiver,
            state: Mutex::new(State {
                volume: 40,
                ..Default::default()
            }),
        };
        player.emit(PlayerEvent::Connection(Connection::Connected));
        player.emit(PlayerEvent::LoggedIn(true));
        player
    }
}

impl FakePlayer {
    fn emit(&self, event: PlayerEvent) {
        self.sender.try_send(event).ok();
    }
}

impl Player for FakePlayer {
    fn send(&self, command: PlayerCommand) -> Result<(), NotConnected> {
        let mut state = self.state.lock().unwrap();
        match command {
            PlayerCommand::Play(Some(uri)) => match demo::find(&uri) {
                Some(track) => {
                    state.track = Some(NowPlaying {
                        uri,
                        title: track.title,
                        artist: track.artist,
                        duration_ms: track.seconds as u64 * 1000,
                    });
                    state.status = Status::Playing;
                    state.position = Position::now(0, 1.0);
                }
                None => self.emit(PlayerEvent::Error(format!("unknown track {uri}"))),
            },
            PlayerCommand::Play(None) if state.track.is_some() => {
                state.status = Status::Playing;
                state.position = Position::now(state.position.current(), 1.0);
            }
            PlayerCommand::Pause if state.track.is_some() => {
                state.status = Status::Paused;
                state.position = Position::now(state.position.current(), 0.0);
            }
            PlayerCommand::Play(None) | PlayerCommand::Pause => {
                self.emit(PlayerEvent::Error("nothing to play".into()));
            }
            PlayerCommand::Seek(ms) => state.position = Position::now(ms, state.position.speed),
            PlayerCommand::SetVolume(volume) => state.volume = volume,
            PlayerCommand::Refresh => {}
        }
        self.emit(PlayerEvent::Track(state.track.clone()));
        self.emit(PlayerEvent::Status(state.status));
        self.emit(PlayerEvent::Position(state.position));
        self.emit(PlayerEvent::Volume(state.volume));
        Ok(())
    }

    fn events(&self) -> Receiver<PlayerEvent> {
        self.receiver.clone()
    }
}
