//! What is playing, and the connection to the player. Commands show their
//! effect at once; the player's own events then confirm or undo it.

use std::{env, fs, io, path::PathBuf, time::Duration};

use codetta_player::{
    Connection, FakePlayer, NowPlaying, Player, PlayerCommand, PlayerEvent, Position,
    SoloistPlayer, Status,
    install::Installer,
    soloist::{self, Config},
};
use gpui_kit::{Context, PathPromptOptions, Task};

/// Soloist only confirms that it received a command. Ask for the real state
/// this long after the last one, in case nothing came of it.
const CHECK_AFTER: Duration = Duration::from_secs(2);
const TICK: Duration = Duration::from_millis(500);
/// How often to see whether an update is due or waiting. Checks are weekly.
const UPDATE_TICK: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stage {
    NeedsBinary,
    Installing,
    NeedsKey,
    Starting,
    NeedsPairing,
    Ready,
    Expired,
    Failed(String),
}

impl Stage {
    pub fn offers_install(&self) -> bool {
        matches!(self, Self::NeedsBinary | Self::Expired | Self::Failed(_))
    }
}

pub struct Playback {
    player: Option<Box<dyn Player>>,
    pub demo: bool,
    pub stage: Stage,
    pub track: Option<NowPlaying>,
    pub status: Status,
    pub volume: u8,
    /// The last thing that went wrong, until the next command.
    pub message: Option<String>,
    position: Position,
    binary: Option<PathBuf>,
    listener: Option<Task<()>>,
    check: Option<Task<()>>,
    ticker: Option<Task<()>>,
    installer: Option<Installer>,
    updater: Option<Task<()>>,
    /// A download is running.
    fetching: bool,
}

impl Playback {
    pub fn new(demo: bool, cx: &mut Context<Self>) -> Self {
        // Dropping the player stops Soloist.
        cx.on_app_quit(|this, _| {
            this.player = None;
            async {}
        })
        .detach();

        let mut this = Self {
            player: None,
            demo,
            stage: Stage::Starting,
            track: None,
            status: Status::Idle,
            volume: 0,
            message: None,
            position: Position::default(),
            binary: None,
            listener: None,
            check: None,
            ticker: None,
            installer: data_dir().map(|dir| Installer::new(dir.join("soloist-app"))),
            updater: None,
            fetching: false,
        };
        if demo {
            this.connect(Box::new(FakePlayer::default()), cx);
        } else if let Some(saved) = saved_binary() {
            this.binary = Some(saved);
            this.start_updated(cx);
        } else {
            // Downloaded last time, but no key was added yet.
            this.binary = this
                .installer
                .as_ref()
                .map(Installer::binary)
                .filter(|binary| binary.is_file());
            this.stage = match this.binary {
                Some(_) => Stage::NeedsKey,
                None => Stage::NeedsBinary,
            };
        }
        this
    }

    pub fn position(&self) -> u64 {
        let end = self.track.as_ref().map_or(0, |track| track.duration_ms);
        self.position.current().min(end)
    }

    pub fn advancing(&self) -> bool {
        matches!(self.status, Status::Playing | Status::Buffering)
    }

    // Playback

    pub fn play(&mut self, track: NowPlaying, cx: &mut Context<Self>) {
        if self.send(PlayerCommand::Play(Some(track.uri.clone())), cx) {
            self.track = Some(track);
            self.position = Position::now(0, 0.0);
            self.set_status(Status::Buffering, cx);
        }
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.track.is_none() {
            return;
        }
        let now = self.position();
        if self.advancing() {
            if self.send(PlayerCommand::Pause, cx) {
                self.position = Position::now(now, 0.0);
                self.set_status(Status::Paused, cx);
            }
        } else if self.send(PlayerCommand::Play(None), cx) {
            self.position = Position::now(now, 1.0);
            self.set_status(Status::Playing, cx);
        }
    }

    pub fn seek(&mut self, ms: u64, cx: &mut Context<Self>) {
        let Some(track) = &self.track else { return };
        let ms = ms.min(track.duration_ms);
        if self.send(PlayerCommand::Seek(ms), cx) {
            self.position = Position::now(ms, self.position.speed);
        }
    }

    pub fn seek_by(&mut self, ms: i64, cx: &mut Context<Self>) {
        self.seek(self.position().saturating_add_signed(ms), cx);
    }

    pub fn change_volume(&mut self, by: i8, cx: &mut Context<Self>) {
        let volume = self.volume.saturating_add_signed(by).min(100);
        if self.send(PlayerCommand::SetVolume(volume), cx) {
            self.volume = volume;
        }
    }

    /// Returns whether the command went out.
    fn send(&mut self, command: PlayerCommand, cx: &mut Context<Self>) -> bool {
        cx.notify();
        let sent = self.stage == Stage::Ready
            && self
                .player
                .as_ref()
                .is_some_and(|player| player.send(command).is_ok());
        if sent {
            self.message = None;
            self.check = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(CHECK_AFTER).await;
                this.update(cx, |this, _| {
                    if let Some(player) = &this.player {
                        player.send(PlayerCommand::Refresh).ok();
                    }
                })
                .ok();
            }));
        }
        sent
    }

    // Connection

    fn connect(&mut self, player: Box<dyn Player>, cx: &mut Context<Self>) {
        let events = player.events();
        self.player = Some(player);
        self.stage = Stage::Starting;
        self.listener = Some(cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                if this.update(cx, |this, cx| this.receive(event, cx)).is_err() {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn receive(&mut self, event: PlayerEvent, cx: &mut Context<Self>) {
        match event {
            PlayerEvent::Connection(connection) => {
                match connection {
                    // Logged in or not: the next event says.
                    Connection::Starting | Connection::Connected => self.stage = Stage::Starting,
                    Connection::Expired => self.stage = Stage::Expired,
                    Connection::Failed(reason) => self.stage = Stage::Failed(reason),
                }
                if matches!(self.stage, Stage::Expired | Stage::Failed(_)) && self.undo_update(cx) {
                    return;
                }
                self.position = Position::now(self.position(), 0.0);
                self.set_status(Status::Idle, cx);
            }
            PlayerEvent::LoggedIn(true) => {
                self.stage = Stage::Ready;
                self.build_works(cx);
                if let Some(player) = &self.player {
                    player.send(PlayerCommand::Refresh).ok();
                }
            }
            PlayerEvent::LoggedIn(false) => {
                self.build_works(cx);
                self.stage = Stage::NeedsPairing;
                self.track = None;
                self.set_status(Status::Idle, cx);
            }
            PlayerEvent::Track(track) => self.track = track,
            PlayerEvent::Status(status) => self.set_status(status, cx),
            PlayerEvent::Position(position) => self.position = position,
            PlayerEvent::Volume(volume) => self.volume = volume,
            PlayerEvent::Error(message) => self.message = Some(message),
        }
        cx.notify();
    }

    /// Redraws twice a second while playing, and never otherwise.
    fn set_status(&mut self, status: Status, cx: &mut Context<Self>) {
        self.status = status;
        if status != Status::Playing {
            self.ticker = None;
        } else if self.ticker.is_none() {
            self.ticker = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }));
        }
    }

    // Setup

    pub fn start(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.config() else { return };
        // The old one must be gone first: they share a data directory.
        self.player = None;
        match SoloistPlayer::start(config) {
            Ok(player) => self.connect(Box::new(player), cx),
            Err(error) => self.stage = Stage::Failed(error.to_string()),
        }
        cx.notify();
    }

    /// Downloads Soloist because the user asked for it.
    pub fn install(&mut self, cx: &mut Context<Self>) {
        let Some(installer) = self.installer.clone().filter(|_| !self.fetching) else {
            return;
        };
        let before = std::mem::replace(&mut self.stage, Stage::Installing);
        // An expired build is intact, so only a different one helps. Otherwise
        // the copy we have may be damaged.
        let force = before != Stage::Expired;
        self.message = None;
        self.fetching = true;
        let fetch = cx
            .background_executor()
            .spawn(async move { installer.fetch(force) });
        cx.spawn(async move |this, cx| {
            let fetched = fetch.await;
            this.update(cx, |this, cx| {
                this.fetching = false;
                this.stage = before;
                match fetched {
                    Ok(true) => this.use_managed_binary(cx),
                    Ok(false) => {
                        this.message = Some("Spotify has no newer build yet".into());
                    }
                    Err(reason) => this.message = Some(reason),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn use_managed_binary(&mut self, cx: &mut Context<Self>) {
        let Some(installer) = &self.installer else {
            return;
        };
        let binary = installer.binary();
        if saved_binary().is_some() {
            if let Err(error) = save_binary(&binary) {
                self.message = Some(error.to_string());
            }
            self.binary = Some(binary);
            self.start_updated(cx);
        } else if let Err(error) = installer.activate() {
            self.message = Some(error.to_string());
        } else {
            self.binary = Some(binary);
            self.stage = Stage::NeedsKey;
        }
    }

    /// Whether we installed the build in use, rather than the user.
    fn managed(&self) -> Option<&Installer> {
        let installer = self.installer.as_ref()?;
        (self.binary.as_ref() == Some(&installer.binary())).then_some(installer)
    }

    /// Starts Soloist, first swapping in a new build if one is waiting.
    fn start_updated(&mut self, cx: &mut Context<Self>) {
        // It must not run while its files move.
        self.player = None;
        if let Some(installer) = self.managed().filter(|installer| installer.has_staged())
            && let Err(error) = installer.activate()
        {
            self.message = Some(error.to_string());
        }
        self.start(cx);
    }

    /// Returns true if there was an older build to go back to.
    fn undo_update(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(installer) = self
            .managed()
            .filter(|installer| installer.has_previous())
            .cloned()
        else {
            return false;
        };
        self.player = None;
        if installer.roll_back().is_err() {
            return false;
        }
        self.start(cx);
        true
    }

    /// Soloist started, so drop the older build and keep this one current.
    fn build_works(&mut self, cx: &mut Context<Self>) {
        let Some(installer) = self.managed().cloned() else {
            return;
        };
        installer.keep();
        if self.updater.is_some() {
            return;
        }
        self.updater = Some(cx.spawn(async move |this, cx| {
            loop {
                let due = installer.check_is_due() && !installer.has_staged();
                let free = this.update(cx, |this, _| {
                    let free = due && !this.fetching;
                    this.fetching |= free;
                    free
                });
                if free.unwrap_or(false) {
                    let installer = installer.clone();
                    // Offline or refused: try again on the next round.
                    cx.background_executor()
                        .spawn(async move { installer.fetch(false).ok() })
                        .await;
                    this.update(cx, |this, _| this.fetching = false).ok();
                }
                let updated = this.update(cx, |this, cx| {
                    // Not while paused either: a restart loses the position.
                    let unused = this.stage == Stage::Ready && this.status == Status::Idle;
                    if unused && this.managed().is_some_and(Installer::has_staged) {
                        this.start_updated(cx);
                    }
                });
                if updated.is_err() {
                    break;
                }
                cx.background_executor().timer(UPDATE_TICK).await;
            }
        }));
    }

    pub fn choose_binary(&mut self, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use This Soloist".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = answer.await else {
                return;
            };
            this.update(cx, |this, cx| this.use_binary(paths.into_iter().next(), cx))
                .ok();
        })
        .detach();
    }

    fn use_binary(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        cx.notify();
        let Some(path) = path.filter(|path| path.ends_with("soloist") && path.is_file()) else {
            self.message = Some("Choose the file named \"soloist\" from the download".into());
            return;
        };
        self.message = None;
        let has_key = saved_binary().is_some();
        if has_key {
            if let Err(error) = save_binary(&path) {
                self.message = Some(error.to_string());
            }
            self.binary = Some(path);
            self.start(cx);
        } else {
            self.binary = Some(path);
            self.stage = Stage::NeedsKey;
        }
    }

    pub fn use_key(&mut self, key: String, cx: &mut Context<Self>) {
        let Some(config) = self.config() else { return };
        self.player = None;
        self.message = None;
        let saving = cx.background_executor().spawn(async move {
            soloist::save_api_key(&config, &key)?;
            save_binary(&config.binary).map_err(|error| error.to_string())
        });
        cx.spawn(async move |this, cx| {
            let saved = saving.await;
            this.update(cx, |this, cx| match saved {
                Ok(()) => this.start(cx),
                Err(reason) => {
                    this.message = Some(reason);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn config(&self) -> Option<Config> {
        Some(Config {
            binary: self.binary.clone()?,
            data_dir: data_dir()?.join("soloist"),
            cache_dir: cache_dir()?.join("soloist"),
        })
    }
}

fn data_dir() -> Option<PathBuf> {
    user_dir(
        "Library/Application Support",
        "XDG_DATA_HOME",
        ".local/share",
    )
}

fn cache_dir() -> Option<PathBuf> {
    user_dir("Library/Caches", "XDG_CACHE_HOME", ".cache")
}

fn user_dir(macos: &str, variable: &str, linux: &str) -> Option<PathBuf> {
    let home = || env::home_dir();
    let parent = if cfg!(target_os = "macos") {
        home()?.join(macos)
    } else {
        env::var_os(variable)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| Some(home()?.join(linux)))?
    };
    Some(parent.join("codetta"))
}

/// Holds the path to Soloist. Written once a key is saved, so if it exists,
/// setup is done.
fn saved_binary_file() -> Option<PathBuf> {
    Some(data_dir()?.join("soloist-path"))
}

fn saved_binary() -> Option<PathBuf> {
    let path = fs::read_to_string(saved_binary_file()?).ok()?;
    Some(PathBuf::from(path.trim_end()))
}

fn save_binary(path: &std::path::Path) -> io::Result<()> {
    let file = saved_binary_file().ok_or(io::ErrorKind::NotFound)?;
    fs::create_dir_all(file.parent().ok_or(io::ErrorKind::NotFound)?)?;
    fs::write(file, path.to_string_lossy().as_bytes())
}

#[cfg(test)]
mod tests {
    use codetta_player::{NotConnected, Receiver};
    use gpui_kit::{AppContext as _, TestAppContext};

    use super::*;

    /// Accepts everything and does nothing, but answers honestly when asked.
    struct Stuck(async_channel::Sender<PlayerEvent>, Receiver<PlayerEvent>);

    impl Player for Stuck {
        fn send(&self, command: PlayerCommand) -> Result<(), NotConnected> {
            if command == PlayerCommand::Refresh {
                self.0.try_send(PlayerEvent::Status(Status::Playing)).ok();
            }
            Ok(())
        }

        fn events(&self) -> Receiver<PlayerEvent> {
            self.1.clone()
        }
    }

    fn song(index: u32) -> NowPlaying {
        let track = codetta_core::demo::track(index);
        NowPlaying {
            uri: track.uri,
            title: track.title,
            artist: track.artist,
            duration_ms: track.seconds as u64 * 1000,
        }
    }

    #[gpui_kit::test]
    fn shows_pause_at_once_and_undoes_it_if_ignored(cx: &mut TestAppContext) {
        let (sender, receiver) = async_channel::unbounded();
        let playback = cx.new(|cx| {
            let mut playback = Playback::new(true, cx);
            playback.connect(Box::new(Stuck(sender.clone(), receiver)), cx);
            playback
        });
        sender.try_send(PlayerEvent::LoggedIn(true)).unwrap();
        sender.try_send(PlayerEvent::Track(Some(song(1)))).unwrap();
        sender
            .try_send(PlayerEvent::Status(Status::Playing))
            .unwrap();
        cx.run_until_parked();

        playback.update(cx, |playback, cx| playback.toggle(cx));
        playback.read_with(cx, |playback, _| {
            assert_eq!(playback.status, Status::Paused)
        });
        cx.executor().advance_clock(CHECK_AFTER);
        cx.run_until_parked();
        playback.read_with(cx, |playback, _| {
            assert_eq!(playback.status, Status::Playing)
        });
        // Stop the ticker, or the test never runs out of work.
        playback.update(cx, |playback, cx| playback.set_status(Status::Idle, cx));
    }

    #[gpui_kit::test]
    fn demo_player_drives_the_state(cx: &mut TestAppContext) {
        let playback = cx.new(|cx| Playback::new(true, cx));
        cx.run_until_parked();
        playback.update(cx, |playback, cx| {
            assert_eq!(playback.stage, Stage::Ready);
            playback.play(song(3), cx);
            playback.toggle(cx);
            playback.seek(5_000, cx);
            playback.change_volume(5, cx);
        });
        cx.run_until_parked();
        playback.read_with(cx, |playback, _| {
            assert_eq!(playback.track, Some(song(3)));
            assert_eq!(playback.status, Status::Paused);
            assert_eq!(playback.position(), 5_000);
            assert!(playback.volume > 0);
        });
    }
}
