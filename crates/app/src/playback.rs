//! What is playing, and the connection to the player. Commands show their
//! effect at once; the player's own events then confirm or undo it.

use std::{fs, io, path::PathBuf, time::Duration};

use codetta_core::{
    Track,
    queue::{Queue, Repeat, Session, Step},
};
use codetta_player::{
    Connection, FakePlayer, NowPlaying, Player, PlayerCommand, PlayerEvent, Position,
    SoloistPlayer, Status,
    install::Installer,
    soloist::{self, Config},
};
use codetta_spotify::CoverLoader;
use gpui_kit::{Context, PathPromptOptions, Task};

use crate::{
    listening::{Listening, paused_at},
    media::{Media, MediaKey, Shown},
    paths::{cache_dir, data_dir},
};

/// Soloist only confirms that it received a command. Ask for the real state
/// this long after the last one, in case nothing came of it.
const CHECK_AFTER: Duration = Duration::from_secs(2);
/// Give the player the next track this long before the current one ends: enough
/// to load it, and until then the queue can still change freely.
const HAND_OVER: Duration = Duration::from_secs(20);
/// Going back this far into a track, in milliseconds, restarts it instead.
const RESTART_AFTER: u64 = 3_000;
/// How near the end a track must be to have ended when it starts again.
const NEAR_END: u64 = 3_000;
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
    /// Set by the user in this run. A restarted player has forgotten it.
    chosen_volume: Option<u8>,
    /// The last thing that went wrong, until the next command.
    pub message: Option<String>,
    position: Position,
    binary: Option<PathBuf>,
    listener: Option<Task<()>>,
    check: Option<Task<()>>,
    ticker: Option<Task<()>>,
    queue: Queue,
    hand_over: Option<Task<()>>,
    /// What the player was told, if we know.
    repeats: Option<bool>,
    /// Our track is not loaded in the player: it is from the last run, or the
    /// player restarted. This is where it goes on, once the user wants it to.
    unloaded: Option<u64>,
    /// What the player reports in the meantime. It counts only if it plays.
    reported: Option<NowPlaying>,
    /// Go here as soon as the track plays.
    resume_at: Option<u64>,
    /// Asked to play while Soloist was still starting.
    play_when_ready: bool,
    pub listening: Listening,
    /// The system's media controls, once something has played.
    media: Option<Media>,
    pub cover_loader: Option<CoverLoader>,
    installer: Option<Installer>,
    updater: Option<Task<()>>,
    /// A download is running.
    fetching: bool,
}

impl Playback {
    pub fn new(demo: bool, cx: &mut Context<Self>) -> Self {
        // Dropping the player stops Soloist.
        cx.on_app_quit(|this, _| {
            this.save_now();
            this.player = None;
            async {}
        })
        .detach();

        cx.observe_self(Self::note_listening).detach();
        if !demo {
            cx.observe_self(Self::update_media).detach();
        }

        let mut this = Self {
            player: None,
            demo,
            stage: Stage::Starting,
            track: None,
            status: Status::Idle,
            volume: 0,
            chosen_volume: None,
            message: None,
            position: Position::default(),
            binary: None,
            listener: None,
            check: None,
            ticker: None,
            queue: Queue::default(),
            hand_over: None,
            repeats: None,
            unloaded: None,
            reported: None,
            resume_at: None,
            play_when_ready: false,
            listening: Listening::default(),
            media: None,
            cover_loader: None,
            installer: data_dir().map(|dir| Installer::new(dir.join("soloist-app"))),
            updater: None,
            fetching: false,
        };
        if !demo {
            this.listening.database = library_file();
            this.restore_session(cx);
        }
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

    /// Plays a list from the given track on.
    pub fn play(&mut self, tracks: Vec<Track>, index: usize, cx: &mut Context<Self>) {
        self.play_from(|queue| queue.start(tracks, index), cx);
    }

    /// Plays all of a list, from a random track if shuffled.
    pub fn play_all(&mut self, tracks: Vec<Track>, cx: &mut Context<Self>) {
        self.play_from(|queue| queue.start_all(tracks), cx);
    }

    /// Plays what `pick` takes from the queue, as soon as Soloist is there.
    fn play_from(&mut self, pick: impl FnOnce(&mut Queue) -> Option<Step>, cx: &mut Context<Self>) {
        match self.stage {
            Stage::Ready => {
                let step = pick(&mut self.queue);
                self.follow(step, cx);
            }
            Stage::Starting if pick(&mut self.queue).is_some() => {
                self.finish_track(cx);
                self.track = self.queue.current().map(now_playing);
                self.unload(0, cx);
                self.play_when_ready = true;
                cx.notify();
            }
            _ => {}
        }
    }

    pub fn plays_when_ready(&self) -> bool {
        self.play_when_ready
    }

    pub fn toggle_shuffle(&mut self, cx: &mut Context<Self>) {
        let on = !self.queue.shuffle();
        self.edit_queue(|queue| queue.set_shuffle(on), cx);
    }

    pub fn change_repeat(&mut self, cx: &mut Context<Self>) {
        let next = match self.queue.repeat() {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        };
        self.edit_queue(|queue| queue.set_repeat(next), cx);
    }

    /// Shows the queue of the last run, unless something else came first.
    pub fn show_session(&mut self, session: Session, cx: &mut Context<Self>) {
        if self.queue.version() != 0 {
            return;
        }
        let position = session.position_ms;
        self.queue.restore(session);
        if let Some(current) = self.queue.current() {
            self.track = Some(now_playing(current));
            self.unload(position, cx);
        }
        cx.notify();
    }

    /// Our track is not in the player any more, or not yet.
    fn unload(&mut self, position: u64, cx: &mut Context<Self>) {
        self.unloaded = Some(position);
        self.reported = None;
        self.resume_at = None;
        self.position = paused_at(position);
        self.set_status(Status::Paused, cx);
    }

    pub fn next(&mut self, cx: &mut Context<Self>) {
        if self.stage == Stage::Ready {
            // With nothing of ours left, Spotify has its own ideas.
            let step = self.queue.skip().unwrap_or(Step::Skip);
            self.follow(Some(step), cx);
        }
    }

    /// Back to the start, or to the previous track if we are there already.
    pub fn previous(&mut self, cx: &mut Context<Self>) {
        if self.stage != Stage::Ready {
            return;
        }
        if self.position() < RESTART_AFTER
            && let Some(step) = self.queue.back()
        {
            return self.follow(Some(step), cx);
        }
        self.seek(0, cx);
    }

    /// Plays a track from the queue now.
    pub fn jump(&mut self, index: usize, cx: &mut Context<Self>) {
        self.play_from(|queue| queue.jump(index), cx);
    }

    pub fn edit_queue(&mut self, edit: impl FnOnce(&mut Queue), cx: &mut Context<Self>) {
        edit(&mut self.queue);
        self.plan_hand_over(cx);
        cx.notify();
    }

    pub fn queue(&self) -> &Queue {
        &self.queue
    }

    fn follow(&mut self, step: Option<Step>, cx: &mut Context<Self>) {
        let sent = match step {
            None => return,
            Some(Step::Skip) => self.send(PlayerCommand::Next, cx),
            Some(Step::Play(uri)) => {
                // Even if it is the same one: then it plays twice.
                self.finish_track(cx);
                let sent = self.send(PlayerCommand::Play(Some(uri)), cx);
                if sent {
                    self.track = self.queue.current().map(now_playing);
                }
                sent
            }
        };
        if sent {
            self.unloaded = None;
            self.resume_at = None;
            self.position = paused_at(0);
            self.set_status(Status::Buffering, cx);
        }
        self.plan_hand_over(cx);
    }

    /// Gives the player the next track, or waits until it is time to.
    fn plan_hand_over(&mut self, cx: &mut Context<Self>) {
        // Dropping the old plan cancels it.
        self.hand_over = None;
        let duration = self.track.as_ref().map_or(0, |track| track.duration_ms);
        let playing = self.status == Status::Playing && duration > 0;
        let left = Duration::from_millis(duration.saturating_sub(self.position()));
        let wait = left.saturating_sub(HAND_OVER);
        if playing && wait.is_zero() {
            return self.hand_over_now(cx);
        }
        // Too early to repeat anything, so skipping works as usual.
        self.set_repeats(false);
        if playing && self.queue.goes_on() {
            self.hand_over = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                this.update(cx, |this, cx| this.hand_over_now(cx)).ok();
            }));
        }
    }

    fn hand_over_now(&mut self, cx: &mut Context<Self>) {
        if self.stage != Stage::Ready {
            return;
        }
        let repeats = self.queue.repeats_current();
        self.set_repeats(repeats);
        if let Some(uri) = self.queue.hand_over() {
            self.send(PlayerCommand::Enqueue(uri), cx);
        }
    }

    fn set_repeats(&mut self, on: bool) {
        if self.stage == Stage::Ready
            && self.repeats != Some(on)
            && let Some(player) = &self.player
            && player.send(PlayerCommand::SetRepeat(on)).is_ok()
        {
            self.repeats = Some(on);
        }
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        let Some(track) = &self.track else { return };
        if self.stage == Stage::Starting {
            self.play_when_ready = !self.play_when_ready;
            return cx.notify();
        }
        if let Some(position) = self.unloaded {
            let uri = track.uri.clone();
            self.follow(Some(Step::Play(uri)), cx);
            if self.unloaded.is_none() && position > 0 {
                self.position = paused_at(position);
                self.resume_at = Some(position);
            }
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
        if self.unloaded.is_some() {
            self.unload(ms, cx);
            return cx.notify();
        }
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
            self.chosen_volume = Some(volume);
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

    // Media keys

    pub fn press(&mut self, key: MediaKey, cx: &mut Context<Self>) {
        match key {
            MediaKey::Play if self.advancing() => {}
            MediaKey::Pause if !self.advancing() => {}
            MediaKey::Play | MediaKey::Pause | MediaKey::Toggle => self.toggle(cx),
            MediaKey::Next => self.next(cx),
            MediaKey::Previous => self.previous(cx),
            MediaKey::SeekTo(ms) => self.seek(ms, cx),
            #[cfg(target_os = "linux")]
            MediaKey::SeekBy(ms) => self.seek_by(ms, cx),
        }
    }

    #[cfg(target_os = "macos")]
    pub fn media(&mut self) -> Option<&mut Media> {
        self.media.as_mut()
    }

    /// Tells the system what plays. Runs after every change here, so
    /// [`Media::show`] leaves out what the system knows already.
    fn update_media(&mut self, cx: &mut Context<Self>) {
        // Another player may have the media keys. Take them only to play.
        if self.media.is_none() && self.status != Status::Playing {
            return;
        }
        let shown = self.track.as_ref().map(|track| {
            let queued = self.queue.current();
            Shown {
                uri: track.uri.clone(),
                title: track.title.clone(),
                artist: track.artist.clone(),
                album: queued.map_or(String::new(), |track| track.album.clone()),
                duration_ms: track.duration_ms,
                cover: queued.and_then(|track| track.cover),
                playing: self.advancing(),
            }
        });
        let position = self.position();
        let media = self.media.get_or_insert_with(|| Media::new(cx));
        media.show(shown, position, self.cover_loader.as_ref(), cx);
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
        if self.unloaded.is_some() {
            match &event {
                PlayerEvent::Track(track) => {
                    self.reported = track.clone();
                    return;
                }
                PlayerEvent::Status(Status::Playing | Status::Buffering)
                    if self.reported.is_some() =>
                {
                    // Started from another device, so that is what we show.
                    self.unloaded = None;
                    let track = self.reported.take();
                    self.receive(PlayerEvent::Track(track), cx);
                }
                PlayerEvent::Status(_) | PlayerEvent::Position(_) => return,
                _ => {}
            }
        }
        match event {
            PlayerEvent::Connection(connection) => {
                self.queue.player_lost();
                self.repeats = None;
                match connection {
                    // Logged in or not: the next event says.
                    Connection::Starting | Connection::Connected => self.stage = Stage::Starting,
                    Connection::Expired => self.stage = Stage::Expired,
                    Connection::Failed(reason) => self.stage = Stage::Failed(reason),
                }
                if matches!(self.stage, Stage::Expired | Stage::Failed(_)) {
                    if self.undo_update(cx) {
                        return;
                    }
                    self.play_when_ready = false;
                }
                let position = self.position();
                self.position = paused_at(position);
                self.set_status(Status::Idle, cx);
                if self.track.is_some() {
                    // A new Soloist doesn't know what the old one played.
                    self.unload(position, cx);
                }
            }
            PlayerEvent::LoggedIn(true) => {
                self.stage = Stage::Ready;
                self.build_works(cx);
                if let (Some(volume), Some(player)) = (self.chosen_volume, &self.player) {
                    player.send(PlayerCommand::SetVolume(volume)).ok();
                }
                if std::mem::take(&mut self.play_when_ready) {
                    // This asks for the player's state too, a little later.
                    self.toggle(cx);
                } else if let Some(player) = &self.player {
                    player.send(PlayerCommand::Refresh).ok();
                }
            }
            PlayerEvent::LoggedIn(false) => {
                self.build_works(cx);
                self.stage = Stage::NeedsPairing;
                self.play_when_ready = false;
                self.track = None;
                self.unloaded = None;
                self.set_status(Status::Idle, cx);
            }
            PlayerEvent::Track(track) => {
                let changed = track.as_ref().map(|track| &track.uri)
                    != self.track.as_ref().map(|track| &track.uri);
                if changed {
                    // Until it tells us, or we would think this one ends soon.
                    self.position = Position::now(0, self.position.speed);
                }
                let step = track
                    .as_ref()
                    .and_then(|playing| self.queue.started(to_track(playing)));
                self.track = track;
                self.follow(step, cx);
            }
            PlayerEvent::Status(status) => {
                self.set_status(status, cx);
                if status == Status::Playing
                    && let Some(position) = self.resume_at.take()
                {
                    self.seek(position, cx);
                }
            }
            PlayerEvent::Position(position) => {
                let duration = self.track.as_ref().map_or(0, |track| track.duration_ms);
                let ended = self.position() + NEAR_END >= duration;
                if self.repeats == Some(true) && ended && position.current() < NEAR_END {
                    self.finish_track(cx);
                    self.queue.replayed();
                }
                self.position = position;
            }
            PlayerEvent::Volume(volume) => self.volume = volume,
            PlayerEvent::Error(message) => self.message = Some(message),
        }
        self.plan_hand_over(cx);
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
                    let idle = this.status == Status::Idle || this.unloaded.is_some();
                    let unused = this.stage == Stage::Ready && idle;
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

fn now_playing(track: &Track) -> NowPlaying {
    NowPlaying {
        uri: track.uri.clone(),
        title: track.title.clone(),
        artist: track.artist.clone(),
        duration_ms: track.duration_ms.into(),
    }
}

/// For tracks we didn't start, so this is all we know.
fn to_track(playing: &NowPlaying) -> Track {
    Track {
        uri: playing.uri.clone(),
        title: playing.title.clone(),
        artist: playing.artist.clone(),
        album: String::new(),
        duration_ms: playing.duration_ms.try_into().unwrap_or(u32::MAX),
        cover: None,
        album_uri: String::new(),
        artist_uri: String::new(),
    }
}

/// Your library, history and queue.
pub fn library_file() -> Option<PathBuf> {
    Some(data_dir()?.join("library.db"))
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

    use codetta_core::store::Store;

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
        now_playing(&codetta_core::demo::track(index))
    }

    /// Writes down what it is told.
    struct Recorder(async_channel::Sender<PlayerCommand>, Receiver<PlayerEvent>);

    impl Player for Recorder {
        fn send(&self, command: PlayerCommand) -> Result<(), NotConnected> {
            self.0.try_send(command).map_err(|_| NotConnected)
        }

        fn events(&self) -> Receiver<PlayerEvent> {
            self.1.clone()
        }
    }

    #[gpui_kit::test]
    fn hands_over_the_next_track_in_time(cx: &mut TestAppContext) {
        let (told, commands) = async_channel::unbounded();
        let (sender, receiver) = async_channel::unbounded();
        let playback = cx.new(|cx| {
            let mut playback = Playback::new(true, cx);
            playback.connect(Box::new(Recorder(told, receiver)), cx);
            playback
        });
        let tell = |event| sender.try_send(event).unwrap();
        let next = || loop {
            match commands.try_recv() {
                Ok(PlayerCommand::Refresh | PlayerCommand::SetRepeat(_)) => {}
                command => break command.ok(),
            }
        };
        tell(PlayerEvent::LoggedIn(true));
        cx.run_until_parked();
        let tracks: Vec<_> = (0..4).map(codetta_core::demo::track).collect();
        playback.update(cx, |playback, cx| playback.play(tracks, 0, cx));
        assert_eq!(next(), Some(PlayerCommand::Play(Some(song(0).uri))));

        let play_until = |left: u64| {
            tell(PlayerEvent::Track(Some(song(0))));
            tell(PlayerEvent::Status(Status::Playing));
            let position = song(0).duration_ms - left;
            tell(PlayerEvent::Position(Position::now(position, 1.0)));
        };
        play_until(50_000);
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(25));
        cx.run_until_parked();
        assert_eq!(next(), None);
        cx.executor().advance_clock(Duration::from_secs(10));
        cx.run_until_parked();
        assert_eq!(next(), Some(PlayerCommand::Enqueue(song(1).uri)));

        // Removed too late: the one after it goes out too, and it gets skipped.
        play_until(10_000);
        cx.run_until_parked();
        playback.update(cx, |playback, cx| {
            playback.edit_queue(|queue| queue.remove(0), cx);
        });
        assert_eq!(next(), Some(PlayerCommand::Enqueue(song(2).uri)));
        tell(PlayerEvent::Track(Some(song(1))));
        cx.run_until_parked();
        assert_eq!(next(), Some(PlayerCommand::Next));
        tell(PlayerEvent::Track(Some(song(2))));
        cx.run_until_parked();
        assert_eq!(next(), None);
        playback.update(cx, |playback, cx| {
            assert_eq!(playback.queue().current().unwrap().uri, song(2).uri);
            assert_eq!(playback.queue().next().count(), 1);
            playback.set_status(Status::Idle, cx);
        });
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
    fn goes_on_where_the_last_run_stopped(cx: &mut TestAppContext) {
        let folder = std::env::temp_dir().join(format!("codetta-session-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let database = folder.join("library.db");
        let mut store = Store::open(&database).unwrap();
        let tracks: Vec<_> = (0..3)
            .map(|index| Track {
                cover: None,
                ..codetta_core::demo::track(index)
            })
            .collect();
        let mut last = Queue::default();
        last.start(tracks, 1);
        store.save_session(&last.save(60_000)).unwrap();

        let (told, commands) = async_channel::unbounded();
        let (sender, receiver) = async_channel::unbounded();
        let playback = cx.new(|cx| {
            let mut playback = Playback::new(true, cx);
            playback.connect(Box::new(Recorder(told, receiver)), cx);
            playback.listening.database = Some(database);
            playback.restore_session(cx);
            playback
        });
        let tell = |event| sender.try_send(event).unwrap();
        let next = || loop {
            match commands.try_recv() {
                Ok(PlayerCommand::Refresh) => {}
                command => break command.ok(),
            }
        };
        cx.executor().allow_parking();
        cx.run_until_parked();
        // The player knows nothing of it, and says so.
        tell(PlayerEvent::LoggedIn(true));
        tell(PlayerEvent::Track(None));
        tell(PlayerEvent::Status(Status::Idle));
        cx.run_until_parked();
        assert_eq!(next(), Some(PlayerCommand::SetRepeat(false)));
        playback.update(cx, |playback, cx| {
            assert_eq!(playback.track, Some(song(1)));
            assert_eq!(playback.status, Status::Paused);
            assert_eq!(playback.position(), 60_000);
            playback.seek_by(5_000, cx);
            assert_eq!(playback.position(), 65_000);
            playback.toggle(cx);
        });
        assert_eq!(next(), Some(PlayerCommand::Play(Some(song(1).uri))));
        assert_eq!(next(), None);
        tell(PlayerEvent::Track(Some(song(1))));
        tell(PlayerEvent::Status(Status::Playing));
        cx.run_until_parked();
        assert_eq!(next(), Some(PlayerCommand::Seek(65_000)));

        // One track over and over: the player repeats it, and each time counts.
        playback.update(cx, |playback, cx| {
            playback.change_repeat(cx);
            playback.change_repeat(cx);
        });
        let end = song(1).duration_ms - 1_000;
        for _ in 0..2 {
            tell(PlayerEvent::Position(Position::now(end, 1.0)));
            cx.run_until_parked();
            assert_eq!(next(), Some(PlayerCommand::SetRepeat(true)));
            tell(PlayerEvent::Position(Position::now(0, 1.0)));
            cx.run_until_parked();
            assert_eq!(next(), Some(PlayerCommand::SetRepeat(false)));
        }
        let plays = || store.play_count().unwrap();
        assert_eq!(plays(), 2);

        // Soloist crashes. The track stays, ready to load again.
        tell(PlayerEvent::Position(Position::now(30_000, 0.0)));
        tell(PlayerEvent::Connection(Connection::Starting));
        tell(PlayerEvent::LoggedIn(true));
        tell(PlayerEvent::Track(None));
        cx.run_until_parked();
        playback.update(cx, |playback, cx| {
            assert_eq!(playback.track, Some(song(1)));
            assert_eq!(playback.position(), 30_000);
            playback.save_now();
            playback.set_status(Status::Idle, cx);
        });
        let session = store.session().unwrap().unwrap();
        assert_eq!((session.current, session.position_ms), (Some(1), 30_000));
        assert_eq!(session.repeat, Repeat::One);
        assert_eq!(plays(), 3);

        // Music from another device wins over what we had.
        playback.update(cx, |playback, cx| playback.unload(1_000, cx));
        tell(PlayerEvent::Track(Some(song(7))));
        tell(PlayerEvent::Status(Status::Playing));
        cx.run_until_parked();
        playback.update(cx, |playback, cx| {
            assert_eq!(playback.track, Some(song(7)));
            playback.set_status(Status::Idle, cx);
        });
    }

    #[gpui_kit::test]
    fn plays_once_soloist_is_ready(cx: &mut TestAppContext) {
        let (told, commands) = async_channel::unbounded();
        let (sender, receiver) = async_channel::unbounded();
        let playback = cx.new(|cx| {
            let mut playback = Playback::new(true, cx);
            playback.connect(Box::new(Recorder(told, receiver)), cx);
            playback
        });
        let tracks = vec![codetta_core::demo::track(0), codetta_core::demo::track(1)];
        playback.update(cx, |playback, cx| {
            playback.play(tracks, 1, cx);
            assert_eq!(playback.track, Some(song(1)));
            assert!(playback.plays_when_ready());
            // Changed their mind, twice.
            playback.toggle(cx);
            assert!(!playback.plays_when_ready());
            playback.toggle(cx);
        });
        assert!(commands.is_empty());
        sender.try_send(PlayerEvent::LoggedIn(true)).unwrap();
        cx.run_until_parked();
        let sent = std::iter::from_fn(|| commands.try_recv().ok());
        assert!(
            sent.into_iter()
                .any(|sent| sent == PlayerCommand::Play(Some(song(1).uri)))
        );
        playback.read_with(cx, |playback, _| assert!(!playback.plays_when_ready()));
    }

    #[gpui_kit::test]
    fn a_restarted_player_keeps_the_volume(cx: &mut TestAppContext) {
        let (told, commands) = async_channel::unbounded();
        let (sender, receiver) = async_channel::unbounded();
        let playback = cx.new(|cx| {
            let mut playback = Playback::new(true, cx);
            playback.connect(Box::new(Recorder(told, receiver)), cx);
            playback
        });
        let volumes = |cx: &mut TestAppContext| {
            cx.run_until_parked();
            let mut volumes = Vec::new();
            while let Ok(command) = commands.try_recv() {
                if let PlayerCommand::SetVolume(volume) = command {
                    volumes.push(volume);
                }
            }
            volumes
        };
        // Left alone until the user changes it.
        sender.try_send(PlayerEvent::LoggedIn(true)).unwrap();
        sender.try_send(PlayerEvent::Volume(100)).unwrap();
        assert!(volumes(cx).is_empty());
        playback.update(cx, |playback, cx| playback.change_volume(-30, cx));
        assert_eq!(volumes(cx), [70]);

        let lost = PlayerEvent::Connection(Connection::Starting);
        sender.try_send(lost).unwrap();
        sender.try_send(PlayerEvent::LoggedIn(true)).unwrap();
        assert_eq!(volumes(cx), [70]);
    }

    #[gpui_kit::test]
    fn demo_player_drives_the_state(cx: &mut TestAppContext) {
        let playback = cx.new(|cx| Playback::new(true, cx));
        cx.run_until_parked();
        playback.update(cx, |playback, cx| {
            assert_eq!(playback.stage, Stage::Ready);
            playback.play(vec![codetta_core::demo::track(3)], 0, cx);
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
