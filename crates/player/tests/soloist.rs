//! Runs the real supervisor against `fake_soloist`.

use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

use codetta_player::{
    Connection, NotConnected, Player, PlayerCommand, PlayerEvent, Receiver, SoloistPlayer, Status,
    soloist::{Config, save_api_key},
};

struct Setup(Config);

impl Setup {
    fn new(name: &str) -> Self {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        fs::remove_dir_all(&root).ok();
        let config = Config {
            binary: env!("CARGO_BIN_EXE_fake_soloist").into(),
            data_dir: root.join("data"),
            cache_dir: root.join("cache"),
        };
        save_api_key(&config, "test-key\n").unwrap();
        Self(config)
    }

    fn start(&self) -> (SoloistPlayer, Receiver<PlayerEvent>) {
        let player = SoloistPlayer::start(self.0.clone()).unwrap();
        let events = player.events();
        (player, events)
    }

    fn write(&self, file: &str, text: &str) {
        fs::write(self.0.data_dir.join(file), text).unwrap();
    }

    fn pid(&self) -> String {
        fs::read_to_string(self.0.data_dir.join("soloist.pid")).unwrap()
    }
}

/// Skips events until one matches.
fn wait_for<T>(events: &Receiver<PlayerEvent>, pick: impl Fn(PlayerEvent) -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        match events.try_recv() {
            Ok(event) => {
                if let Some(found) = pick(event) {
                    return found;
                }
            }
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    panic!("the event never came");
}

fn wait(events: &Receiver<PlayerEvent>, expected: PlayerEvent) {
    wait_for(events, |event| (event == expected).then_some(()));
}

fn alive(pid: &str) -> bool {
    let state = Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .output()
        .unwrap();
    let state = String::from_utf8(state.stdout).unwrap();
    !state.trim().is_empty() && !state.trim().starts_with('Z')
}

#[test]
fn plays_pauses_seeks_and_stops_with_the_app() {
    let setup = Setup::new("plays");
    let (player, events) = setup.start();
    assert_eq!(player.send(PlayerCommand::Pause), Err(NotConnected));
    wait(&events, PlayerEvent::LoggedIn(true));

    let uri = "spotify:track:1".to_owned();
    player.send(PlayerCommand::Play(Some(uri.clone()))).unwrap();
    wait_for(&events, |event| match event {
        PlayerEvent::Track(Some(track)) if track.uri == uri => Some(()),
        _ => None,
    });
    wait(&events, PlayerEvent::Status(Status::Playing));
    player.send(PlayerCommand::Pause).unwrap();
    wait(&events, PlayerEvent::Status(Status::Paused));
    player.send(PlayerCommand::Seek(90_000)).unwrap();
    wait_for(&events, |event| match event {
        PlayerEvent::Position(position) if position.ms == 90_000 => Some(()),
        _ => None,
    });
    player.send(PlayerCommand::SetVolume(70)).unwrap();
    wait(&events, PlayerEvent::Volume(70));

    let pid = setup.pid();
    assert!(alive(&pid));
    drop(player);
    assert!(!alive(&pid));
}

#[test]
fn plays_what_was_enqueued() {
    let setup = Setup::new("queue");
    let (player, events) = setup.start();
    wait(&events, PlayerEvent::LoggedIn(true));
    for command in [
        PlayerCommand::Play(Some("spotify:track:one".into())),
        PlayerCommand::Enqueue("spotify:track:two".into()),
        PlayerCommand::Next,
    ] {
        player.send(command).unwrap();
    }
    wait_for(&events, |event| match event {
        PlayerEvent::Track(Some(track)) => (track.uri == "spotify:track:two").then_some(()),
        _ => None,
    });
}

#[test]
fn recovers_when_soloist_is_killed() {
    let setup = Setup::new("killed");
    let (player, events) = setup.start();
    wait(&events, PlayerEvent::LoggedIn(true));
    let first = setup.pid();
    Command::new("kill").args(["-9", &first]).status().unwrap();
    wait(&events, PlayerEvent::Connection(Connection::Starting));
    wait(&events, PlayerEvent::LoggedIn(true));
    assert_ne!(setup.pid(), first);
    player.send(PlayerCommand::SetVolume(10)).unwrap();
    wait(&events, PlayerEvent::Volume(10));
}

#[test]
fn reports_login_when_paired() {
    let setup = Setup::new("pairing");
    setup.write("fake-logged-out", "");
    let (player, events) = setup.start();
    wait(&events, PlayerEvent::LoggedIn(false));
    player.send(PlayerCommand::Play(None)).unwrap();
    wait(
        &events,
        PlayerEvent::Error("command requires authentication".into()),
    );
    fs::remove_file(setup.0.data_dir.join("fake-logged-out")).unwrap();
    wait(&events, PlayerEvent::LoggedIn(true));
}

#[test]
fn stops_at_an_expired_build() {
    let setup = Setup::new("expired");
    setup.write("fake-exit", "10");
    let (_player, events) = setup.start();
    wait(&events, PlayerEvent::Connection(Connection::Expired));
}

#[test]
fn gives_up_with_the_reason() {
    let setup = Setup::new("broken");
    setup.write("fake-exit", "1");
    let (_player, events) = setup.start();
    wait(
        &events,
        PlayerEvent::Connection(Connection::Failed("told to exit".into())),
    );
}

#[test]
fn quits_quickly_while_waiting_to_restart() {
    let setup = Setup::new("quit");
    setup.write("fake-exit", "1");
    let (player, _events) = setup.start();
    std::thread::sleep(Duration::from_millis(1_200));
    let started = Instant::now();
    drop(player);
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn takes_over_after_a_crash_of_the_app() {
    let setup = Setup::new("leftover");
    // Start it from a shell that exits, so it has no Codetta as its parent.
    let script = format!(
        "'{}' --data-dir '{}' >/dev/null 2>&1 &",
        setup.0.binary.display(),
        setup.0.data_dir.display()
    );
    Command::new("sh").args(["-c", &script]).status().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !setup.0.data_dir.join("ws.port").exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let leftover = setup.pid();
    let (_player, events) = setup.start();
    wait(&events, PlayerEvent::LoggedIn(true));
    assert!(!alive(&leftover));
}

#[test]
fn refuses_bad_keys_without_leaking_them() {
    let setup = Setup::new("keys");
    assert!(save_api_key(&setup.0, "two words").is_err());
    assert!(save_api_key(&setup.0, "").is_err());
    let error = save_api_key(&setup.0, "bad").unwrap_err();
    assert_eq!(error, "rejected key [key]");
}
