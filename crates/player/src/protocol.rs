//! Soloist's JSON messages. Parsing is lenient: unknown messages and missing
//! fields are skipped, so a newer Soloist doesn't break us.

use serde_json::{Value, json};

use crate::{NowPlaying, PlayerCommand, PlayerEvent, Position, Status};

pub fn encode(command: &PlayerCommand) -> String {
    let mut message = match command {
        PlayerCommand::Play(None) => json!({ "command": "play" }),
        PlayerCommand::Play(Some(uri)) => json!({ "command": "play", "uri": uri }),
        PlayerCommand::Next => json!({ "command": "skip_next" }),
        PlayerCommand::Enqueue(uri) => json!({ "command": "add_to_queue", "uri": uri }),
        PlayerCommand::SetRepeat(on) => json!({ "command": "set_repeat_track", "enabled": on }),
        PlayerCommand::Pause => json!({ "command": "pause" }),
        PlayerCommand::Seek(ms) => json!({ "command": "seek", "position_ms": ms }),
        PlayerCommand::SetVolume(volume) => {
            json!({ "command": "set_volume", "volume": volume.min(&100) })
        }
        PlayerCommand::Refresh => json!({ "command": "get_state" }),
    };
    message["type"] = "command".into();
    message.to_string()
}

pub fn decode(text: &str) -> Vec<PlayerEvent> {
    let Ok(message) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let track = || {
        message
            .get("item")
            .map(|item| PlayerEvent::Track(track(item)))
    };
    let status = || status(&message["status"]).map(PlayerEvent::Status);
    let position = || position(&message["position"]).map(PlayerEvent::Position);
    let volume = || {
        let volume = message["volume"].as_f64()?;
        Some(PlayerEvent::Volume(volume.clamp(0.0, 100.0) as u8))
    };

    let events = match message["type"].as_str().unwrap_or_default() {
        "auth_state" => vec![message["logged_in"].as_bool().map(PlayerEvent::LoggedIn)],
        "playback_state" => vec![track(), status(), position(), volume()],
        "track_changed" => vec![track()],
        "playback_changed" => vec![status()],
        "position_sync" => vec![position()],
        "volume_changed" => vec![volume()],
        "error" => vec![Some(PlayerEvent::Error(
            message["message"]
                .as_str()
                .unwrap_or("unknown error")
                .to_owned(),
        ))],
        _ => vec![],
    };
    events.into_iter().flatten().collect()
}

fn status(value: &Value) -> Option<Status> {
    match value.as_str()? {
        "idle" => Some(Status::Idle),
        "playing" => Some(Status::Playing),
        "paused" => Some(Status::Paused),
        "buffering" => Some(Status::Buffering),
        _ => None,
    }
}

fn position(value: &Value) -> Option<Position> {
    Some(Position {
        ms: value["position_ms"].as_f64()? as u64,
        at: value["timestamp_ms"].as_f64()? as u64,
        speed: value["speed"].as_f64().unwrap_or(0.0),
    })
}

/// `None` when nothing is loaded, which Soloist sends as an empty URI.
fn track(item: &Value) -> Option<NowPlaying> {
    let uri = item["uri"].as_str().filter(|uri| !uri.is_empty())?;
    let details = &item["decorations"];
    let creators = details["creators"].as_array();
    let artists: Vec<_> = creators
        .into_iter()
        .flatten()
        .filter_map(|creator| name(&creator["entity"]["decorations"]))
        .collect();
    Some(NowPlaying {
        uri: uri.to_owned(),
        title: name(details).unwrap_or("Unknown track").to_owned(),
        artist: artists.join(", "),
        duration_ms: details["playback"]["duration_ms"].as_f64().unwrap_or(0.0) as u64,
    })
}

fn name(decorations: &Value) -> Option<&str> {
    decorations["identity"]["name"].as_str()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_commands() {
        let seek: Value = serde_json::from_str(&encode(&PlayerCommand::Seek(30_000))).unwrap();
        assert_eq!(
            seek,
            json!({ "type": "command", "command": "seek", "position_ms": 30000 })
        );
    }

    #[test]
    fn decodes_full_state() {
        let state = json!({
            "type": "playback_state",
            "status": "playing",
            "item": {
                "uri": "spotify:track:1",
                "decorations": {
                    "identity": { "name": "Song" },
                    "creators": [
                        { "entity": { "decorations": { "identity": { "name": "A" } } } },
                        { "entity": { "decorations": { "identity": { "name": "B" } } } },
                    ],
                    "playback": { "duration_ms": 200_000 },
                },
            },
            "position": { "position_ms": 45_000, "timestamp_ms": 1_747_654_321_000u64, "speed": 1.0 },
            "volume": 42,
        });
        assert_eq!(
            decode(&state.to_string()),
            [
                PlayerEvent::Track(Some(NowPlaying {
                    uri: "spotify:track:1".into(),
                    title: "Song".into(),
                    artist: "A, B".into(),
                    duration_ms: 200_000,
                })),
                PlayerEvent::Status(Status::Playing),
                PlayerEvent::Position(Position {
                    ms: 45_000,
                    at: 1_747_654_321_000,
                    speed: 1.0,
                }),
                PlayerEvent::Volume(42),
            ]
        );
    }

    #[test]
    fn tolerates_unknown_and_partial_messages() {
        assert!(decode("not json").is_empty());
        assert!(decode(r#"{"type":"brand_new"}"#).is_empty());
        assert!(decode(r#"{"type":"playback_state","status":"dancing"}"#).is_empty());
        assert_eq!(
            decode(r#"{"type":"track_changed","item":{"uri":""}}"#),
            [PlayerEvent::Track(None)]
        );
    }
}
