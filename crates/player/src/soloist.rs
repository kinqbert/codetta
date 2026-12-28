//! Runs Soloist as a child process and talks to its local WebSocket.
//!
//! One thread owns both. It sleeps until Soloist sends something, the app sends
//! a command, or the process exits.

use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use async_channel::{Receiver, Sender, unbounded};
use async_tungstenite::{WebSocketStream, client_async, tungstenite::Message};
use smol::{Timer, future::or, net::TcpStream, process, stream::StreamExt};

use crate::{Connection, NotConnected, Player, PlayerCommand, PlayerEvent, protocol};

pub const DOWNLOAD_URL: &str =
    "https://developer.spotify.com/documentation/soloist/reference/downloads-and-updates";
pub const TERMS_URL: &str = "https://www.spotify.com/legal/end-user-agreement/";
pub const API_KEY_URL: &str = "https://developer.spotify.com/dashboard/soloist";

/// Shown in Spotify's device list.
pub const DEVICE_NAME: &str = if cfg!(target_os = "macos") {
    "Codetta Mac"
} else {
    "Codetta PC"
};
const CACHE_MB: &str = "1024";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const STOP_TIMEOUT: Duration = Duration::from_secs(2);
/// Give up after this many quick failures in a row.
const MAX_FAILURES: u32 = 5;
/// A run this long counts as healthy and resets the failure count.
const HEALTHY: Duration = Duration::from_secs(30);
const EXIT_EXPIRED: i32 = 10;

#[derive(Clone, Debug)]
pub struct Config {
    pub binary: PathBuf,
    /// Ours alone, so we never clash with a Soloist the user runs themselves.
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
}

pub struct SoloistPlayer {
    commands: Sender<PlayerCommand>,
    events: Receiver<PlayerEvent>,
    connected: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl SoloistPlayer {
    pub fn start(config: Config) -> io::Result<Self> {
        let (commands, command_queue) = unbounded();
        let (event_queue, events) = unbounded();
        let connected = Arc::new(AtomicBool::new(false));
        let supervisor = Supervisor {
            config,
            commands: command_queue,
            events: event_queue,
            connected: connected.clone(),
        };
        let thread = std::thread::Builder::new()
            .name("soloist".into())
            .spawn(move || smol::block_on(supervisor.run()))?;
        Ok(Self {
            commands,
            events,
            connected,
            thread: Some(thread),
        })
    }
}

impl Player for SoloistPlayer {
    fn send(&self, command: PlayerCommand) -> Result<(), NotConnected> {
        if !self.connected.load(Ordering::Relaxed) {
            return Err(NotConnected);
        }
        self.commands.try_send(command).map_err(|_| NotConnected)
    }

    fn events(&self) -> Receiver<PlayerEvent> {
        self.events.clone()
    }
}

impl Drop for SoloistPlayer {
    /// Stops Soloist and waits for it, a little over two seconds at worst.
    fn drop(&mut self) {
        self.commands.close();
        if let Some(thread) = self.thread.take() {
            thread.join().ok();
        }
    }
}

/// Hands the key to Soloist on stdin, so it never shows up in process listings.
pub fn save_api_key(config: &Config, key: &str) -> Result<(), String> {
    let key = key.trim();
    if key.is_empty() || key.len() > 4096 || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err("That doesn't look like an API key".into());
    }
    create_private_dir(&config.data_dir).map_err(|error| error.to_string())?;
    let mut child = std::process::Command::new(&config.binary)
        .arg("setup-api-key")
        .arg("--data-dir")
        .arg(&config.data_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("Could not run Soloist: {error}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        // If this fails, Soloist has already exited and its status says why.
        writeln!(stdin, "{key}").ok();
    }
    let output = child
        .wait_with_output()
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        return Ok(());
    }
    let reason = String::from_utf8_lossy(&output.stderr).replace(key, "[key]");
    Err(last_line(&reason).unwrap_or_else(|| describe_exit(output.status)))
}

struct Supervisor {
    config: Config,
    commands: Receiver<PlayerCommand>,
    events: Sender<PlayerEvent>,
    connected: Arc<AtomicBool>,
}

enum End {
    /// The app dropped the player.
    Quit,
    Exited(io::Result<ExitStatus>),
    /// Soloist runs, but we can't talk to it.
    Unreachable,
}

impl Supervisor {
    async fn run(self) {
        let mut failures = 0;
        loop {
            self.emit(PlayerEvent::Connection(Connection::Starting));
            let started = Instant::now();
            let end = self.run_once().await;
            self.connected.store(false, Ordering::Relaxed);

            let reason = match end {
                Ok(End::Quit) => return,
                Ok(End::Exited(Ok(status))) if status.code() == Some(EXIT_EXPIRED) => {
                    return self.emit(PlayerEvent::Connection(Connection::Expired));
                }
                Ok(End::Exited(Ok(status))) => fs::read_to_string(self.log_path())
                    .ok()
                    .and_then(|log| last_line(&log))
                    .unwrap_or_else(|| describe_exit(status)),
                Ok(End::Unreachable) => {
                    "Soloist started, but its local connection did not open".into()
                }
                Ok(End::Exited(Err(error))) | Err(error) => {
                    format!("Could not run Soloist: {error}")
                }
            };

            if started.elapsed() >= HEALTHY {
                failures = 0;
            }
            failures += 1;
            if failures >= MAX_FAILURES {
                return self.emit(PlayerEvent::Connection(Connection::Failed(reason)));
            }
            let delay = Duration::from_millis(250 << failures);
            let quit = or(
                async {
                    sleep(delay).await;
                    false
                },
                async {
                    self.wait_for_quit().await;
                    true
                },
            );
            if quit.await {
                return;
            }
        }
    }

    async fn run_once(&self) -> io::Result<End> {
        let Config {
            binary,
            data_dir,
            cache_dir,
        } = &self.config;
        create_private_dir(data_dir)?;
        create_private_dir(cache_dir)?;
        stop_leftover(data_dir);
        // Left behind by a crash, these would point at a dead port.
        fs::remove_file(data_dir.join("ws.port")).ok();
        fs::remove_file(data_dir.join("ws.addr")).ok();

        let log = File::create(self.log_path())?;
        let mut child = process::Command::new(binary)
            .args(["--device-name", DEVICE_NAME, "--ws", "127.0.0.1:0"])
            .args(["--cache-size", CACHE_MB])
            // Its own default is 40.
            .args(["--initial-volume", "100"])
            .arg("--data-dir")
            .arg(data_dir)
            .arg("--cache-dir")
            .arg(cache_dir)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .kill_on_drop(true)
            .spawn()?;

        let exited = child.status();
        let end = or(self.talk(), async { End::Exited(exited.await) }).await;
        if !matches!(end, End::Exited(_)) {
            stop(&mut child).await;
        }
        Ok(end)
    }

    /// Connects, and reconnects if only the connection drops.
    async fn talk(&self) -> End {
        loop {
            let socket = or(async { Ok(self.connect().await) }, async {
                self.wait_for_quit().await;
                Err(End::Quit)
            });
            let mut socket = match socket.await {
                Ok(Some(socket)) => socket,
                Ok(None) => return End::Unreachable,
                Err(end) => return end,
            };
            self.connected.store(true, Ordering::Relaxed);
            self.emit(PlayerEvent::Connection(Connection::Connected));
            if self.session(&mut socket).await {
                return End::Quit;
            }
            self.connected.store(false, Ordering::Relaxed);
            self.emit(PlayerEvent::Connection(Connection::Starting));
            sleep(Duration::from_millis(250)).await;
        }
    }

    async fn connect(&self) -> Option<WebSocketStream<TcpStream>> {
        let attempts = async {
            loop {
                if let Some(socket) = self.try_connect().await {
                    return Some(socket);
                }
                sleep(Duration::from_millis(50)).await;
            }
        };
        or(attempts, async {
            sleep(CONNECT_TIMEOUT).await;
            None
        })
        .await
    }

    async fn try_connect(&self) -> Option<WebSocketStream<TcpStream>> {
        let port = fs::read_to_string(self.config.data_dir.join("ws.port")).ok()?;
        let port: u16 = port.trim().parse().ok()?;
        let stream = TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        let (socket, _) = client_async(format!("ws://127.0.0.1:{port}/"), stream)
            .await
            .ok()?;
        Some(socket)
    }

    /// Returns true when the app quits, false when the connection drops.
    async fn session(&self, socket: &mut WebSocketStream<TcpStream>) -> bool {
        enum Wake {
            Command(Option<PlayerCommand>),
            Message(Option<Message>),
        }
        loop {
            let wake = or(
                async { Wake::Command(self.commands.recv().await.ok()) },
                async { Wake::Message(socket.next().await.and_then(Result::ok)) },
            );
            match wake.await {
                Wake::Command(None) => return true,
                Wake::Command(Some(command)) => {
                    let message = Message::text(protocol::encode(&command));
                    if socket.send(message).await.is_err() {
                        return false;
                    }
                }
                Wake::Message(None) => return false,
                Wake::Message(Some(Message::Text(text))) => {
                    protocol::decode(&text)
                        .into_iter()
                        .for_each(|event| self.emit(event));
                }
                Wake::Message(Some(_)) => {}
            }
        }
    }

    /// Also throws away commands sent just before the connection dropped, so
    /// they don't fire much later.
    async fn wait_for_quit(&self) {
        while self.commands.recv().await.is_ok() {}
    }

    fn emit(&self, event: PlayerEvent) {
        self.events.try_send(event).ok();
    }

    fn log_path(&self) -> PathBuf {
        self.config.data_dir.join("soloist.log")
    }
}

async fn sleep(duration: Duration) {
    Timer::after(duration).await;
}

async fn stop(child: &mut process::Child) {
    signal(child.id(), libc::SIGTERM);
    let exited = child.status();
    let stopped = or(async { exited.await.is_ok() }, async {
        sleep(STOP_TIMEOUT).await;
        false
    });
    if !stopped.await {
        child.kill().ok();
        child.status().await.ok();
    }
}

/// If Codetta itself was killed, its Soloist lives on and locks the data
/// directory. Stop it, unless another running Codetta owns it.
fn stop_leftover(data_dir: &Path) {
    let Some(pid) = fs::read_to_string(data_dir.join("soloist.pid"))
        .ok()
        .and_then(|pid| pid.trim().parse::<u32>().ok())
    else {
        return;
    };
    let is_ours =
        || ps(pid, "args=").is_some_and(|args| args.contains(&*data_dir.to_string_lossy()));
    let has_owner = || {
        let parent = ps(pid, "ppid=").and_then(|parent| parent.parse().ok());
        let parent = parent.and_then(|parent| ps(parent, "comm="));
        let own = std::env::current_exe().ok();
        let own = own.as_deref().and_then(Path::file_name);
        parent.is_some_and(|parent| Path::new(&parent).file_name() == own)
    };
    if !is_ours() || has_owner() {
        return;
    }
    signal(pid, libc::SIGTERM);
    let deadline = Instant::now() + STOP_TIMEOUT;
    while is_ours() {
        if Instant::now() >= deadline {
            signal(pid, libc::SIGKILL);
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn ps(pid: u32, field: &str) -> Option<String> {
    let output = std::process::Command::new("ps")
        .args(["-ww", "-o", field, "-p", &pid.to_string()])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn signal(pid: u32, signal: libc::c_int) {
    // SAFETY: `kill` takes plain integers and touches no memory of ours.
    unsafe { libc::kill(pid as libc::pid_t, signal) };
}

pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

pub(crate) fn last_line(text: &str) -> Option<String> {
    let line = text.lines().rev().find(|line| !line.trim().is_empty())?;
    Some(line.trim().to_owned())
}

fn describe_exit(status: ExitStatus) -> String {
    format!("Soloist stopped ({status})")
}
