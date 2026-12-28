//! A stand-in for Soloist: same flags, files and messages, no account and no
//! sound. Tests use it, and so can you when working on the setup screens.
//!
//! Text in the file `fake-exit` in the data directory makes it exit at once
//! with that code. It starts logged out if `fake-logged-out` exists, and logs in
//! when that file is deleted. With `fake-playing`, a song is already playing.

use std::{
    collections::VecDeque,
    fs,
    io::stdin,
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::exit,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use async_tungstenite::tungstenite::{Error, Message, WebSocket, accept};
use serde_json::{Value, json};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--version") {
        println!("fake soloist");
        return;
    }
    let data_dir = args
        .iter()
        .position(|arg| arg == "--data-dir")
        .and_then(|index| args.get(index + 1))
        .map(PathBuf::from)
        .expect("--data-dir is required");

    if args[0] == "setup-api-key" {
        let mut key = String::new();
        stdin().read_line(&mut key).unwrap();
        if key.trim() == "bad" {
            eprintln!("rejected key bad");
            exit(1);
        }
        fs::write(data_dir.join("fake-key"), key.trim()).unwrap();
        return;
    }
    if let Ok(code) = fs::read_to_string(data_dir.join("fake-exit")) {
        eprintln!("told to exit");
        exit(code.trim().parse().unwrap());
    }
    if !data_dir.join("fake-key").exists() {
        eprintln!("no API key saved");
        exit(1);
    }

    fs::write(data_dir.join("soloist.pid"), std::process::id().to_string()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    fs::write(data_dir.join("ws.port"), port.to_string()).unwrap();
    for stream in listener.incoming() {
        serve(stream.unwrap(), &data_dir).ok();
    }
}

struct Playback {
    uri: String,
    status: &'static str,
    ms: u64,
    at: u64,
    volume: u64,
    queue: VecDeque<String>,
}

impl Playback {
    fn position(&self) -> u64 {
        let elapsed = if self.status == "playing" {
            now() - self.at
        } else {
            0
        };
        self.ms + elapsed
    }

    fn message(&self) -> Value {
        json!({
            "type": "playback_state",
            "status": self.status,
            "item": {
                "uri": self.uri,
                "decorations": {
                    "identity": { "name": "Fake Song" },
                    "creators": [{ "entity": { "decorations": { "identity": { "name": "Fake Band" } } } }],
                    "playback": { "duration_ms": 200_000 },
                },
            },
            "position": {
                "position_ms": self.position(),
                "timestamp_ms": now(),
                "speed": if self.status == "playing" { 1.0 } else { 0.0 },
            },
            "volume": self.volume,
        })
    }
}

// Tungstenite's error is large, and this is a test tool.
#[allow(clippy::result_large_err)]
fn serve(stream: TcpStream, data_dir: &Path) -> Result<(), Error> {
    let Ok(mut socket) = accept(stream) else {
        return Ok(());
    };
    socket
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(50)))?;
    let mut playback = Playback {
        uri: String::new(),
        status: "idle",
        ms: 0,
        at: now(),
        volume: 100,
        queue: VecDeque::new(),
    };
    if data_dir.join("fake-playing").exists() {
        playback.uri = "spotify:track:fake".into();
        playback.status = "playing";
    }
    let mut logged_in = !data_dir.join("fake-logged-out").exists();
    send(
        &mut socket,
        json!({ "type": "auth_state", "logged_in": logged_in }),
    )?;
    loop {
        let message = match socket.read() {
            Ok(Message::Text(text)) => serde_json::from_str::<Value>(&text).unwrap(),
            Ok(_) => continue,
            Err(Error::Io(_)) => {
                if !logged_in && !data_dir.join("fake-logged-out").exists() {
                    logged_in = true;
                    send(
                        &mut socket,
                        json!({ "type": "auth_state", "logged_in": true }),
                    )?;
                }
                continue;
            }
            Err(error) => return Err(error),
        };
        assert_eq!(message["type"], "command");
        if !logged_in {
            let error = "command requires authentication";
            send(&mut socket, json!({ "type": "error", "message": error }))?;
            continue;
        }
        let position = playback.position();
        let command = message["command"].as_str().unwrap();
        match command {
            "play" => {
                playback.ms = position;
                if let Some(uri) = message["uri"].as_str() {
                    playback.uri = uri.to_owned();
                    playback.ms = 0;
                }
                playback.status = "playing";
            }
            "pause" => {
                playback.ms = position;
                playback.status = "paused";
            }
            "seek" => playback.ms = message["position_ms"].as_u64().unwrap(),
            "set_volume" => playback.volume = message["volume"].as_u64().unwrap(),
            "add_to_queue" => {
                let uri = message["uri"].as_str().unwrap().to_owned();
                playback.queue.push_back(uri);
            }
            "skip_next" => {
                playback.uri = playback.queue.pop_front().unwrap_or_default();
                playback.ms = 0;
            }
            "set_repeat_track" => assert!(message["enabled"].is_boolean()),
            "get_state" => {}
            other => {
                let error = format!("unknown command {other}");
                send(&mut socket, json!({ "type": "error", "message": error }))?;
                continue;
            }
        }
        if command != "get_state" {
            playback.at = now();
            send(
                &mut socket,
                json!({ "type": "command_result", "command": command }),
            )?;
        }
        send(&mut socket, playback.message())?;
    }
}

#[allow(clippy::result_large_err)]
fn send(socket: &mut WebSocket<TcpStream>, message: Value) -> Result<(), Error> {
    socket.send(Message::text(message.to_string()))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}
