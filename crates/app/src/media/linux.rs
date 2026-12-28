//! MPRIS, which desktops, `playerctl` and media keys use on Linux.

use async_channel::{Receiver, Sender, unbounded};
use codetta_core::CoverId;
use codetta_spotify::{cover_url, larger_cover};
use gpui_kit::{Context, Task};
use mpris_server::{Metadata, PlaybackStatus, Player, Time, TrackId, zbus};

use super::{MediaKey, Shown};
use crate::playback::Playback;

enum Update {
    Show(Option<Shown>, u64, bool),
    Position(u64),
}

pub struct Controls {
    updates: Sender<Update>,
    _server: Task<()>,
}

impl Controls {
    pub fn new(keys: Sender<MediaKey>, cx: &mut Context<Playback>) -> Self {
        let (updates, queue) = unbounded();
        let server = cx.spawn(async move |_, _| {
            // Without D-Bus, or with a second Codetta, there are just no keys.
            if let Err(error) = serve(keys, queue).await {
                eprintln!("no media keys: {error}");
            }
        });
        Self {
            updates,
            _server: server,
        }
    }

    pub fn show(&mut self, shown: Option<&Shown>, position: u64, jumped: bool) {
        let update = Update::Show(shown.cloned(), position, jumped);
        self.updates.try_send(update).ok();
    }

    /// Programs ask for the position whenever they like, so keep it fresh.
    pub fn set_position(&self, position: u64) {
        self.updates.try_send(Update::Position(position)).ok();
    }
}

async fn serve(keys: Sender<MediaKey>, updates: Receiver<Update>) -> zbus::Result<()> {
    let player = Player::builder("codetta")
        .identity("Codetta")
        .desktop_entry("codetta")
        .can_play(true)
        .can_pause(true)
        .can_go_next(true)
        .can_go_previous(true)
        .can_seek(true)
        .can_control(true)
        .build()
        .await?;
    let send = move |key| {
        keys.try_send(key).ok();
    };
    let on = |key| {
        let send = send.clone();
        move |_: &Player| send(key)
    };
    player.connect_play(on(MediaKey::Play));
    player.connect_pause(on(MediaKey::Pause));
    player.connect_stop(on(MediaKey::Pause));
    player.connect_play_pause(on(MediaKey::Toggle));
    player.connect_next(on(MediaKey::Next));
    player.connect_previous(on(MediaKey::Previous));
    player.connect_seek({
        let send = send.clone();
        move |_, by| send(MediaKey::SeekBy(by.as_millis()))
    });
    player.connect_set_position(move |player, track, position| {
        // Meant for a track that ended in the meantime.
        if player.metadata().trackid().as_ref() == Some(track) {
            send(MediaKey::SeekTo(position.as_millis().max(0) as u64));
        }
    });

    let running = player.run();
    let updating = async {
        while let Ok(update) = updates.recv().await {
            match update {
                Update::Position(ms) => player.set_position(time(ms)),
                Update::Show(shown, ms, jumped) => {
                    player.set_position(time(ms));
                    let status = match &shown {
                        None => PlaybackStatus::Stopped,
                        Some(shown) if shown.playing => PlaybackStatus::Playing,
                        Some(_) => PlaybackStatus::Paused,
                    };
                    player.set_metadata(metadata(shown)).await?;
                    player.set_playback_status(status).await?;
                    if jumped {
                        player.seeked(time(ms)).await?;
                    }
                }
            }
        }
        Ok(())
    };
    smol::future::or(updating, async {
        running.await;
        Ok(())
    })
    .await
}

fn time(ms: u64) -> Time {
    Time::from_millis(ms as i64)
}

fn metadata(shown: Option<Shown>) -> Metadata {
    let Some(shown) = shown else {
        return Metadata::new();
    };
    // Only letters, digits and underscores are allowed.
    let id = shown.uri.replace(|c: char| !c.is_ascii_alphanumeric(), "_");
    let mut metadata = Metadata::builder()
        .title(shown.title)
        .artist([shown.artist])
        .album(shown.album)
        .length(time(shown.duration_ms));
    if let Ok(id) = TrackId::try_from(format!("/codetta/{id}")) {
        metadata = metadata.trackid(id);
    }
    if let Some(CoverId::Spotify(id)) = shown.cover {
        metadata = metadata.art_url(cover_url(larger_cover(id)));
    }
    metadata.build()
}

#[cfg(test)]
mod tests {
    use async_channel::unbounded;
    use mpris_server::zbus::{self, Connection, Proxy};

    use super::{MediaKey, Shown, Update, serve};

    /// Needs a session bus: `dbus-run-session -- cargo test`.
    #[test]
    fn answers_on_the_session_bus() {
        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
            return eprintln!("skipped: no session bus");
        }
        let (keys, pressed) = unbounded();
        let (updates, queue) = unbounded();
        let shown = Shown {
            uri: "spotify:track:1".into(),
            title: "Song".into(),
            artist: "Band".into(),
            album: "Album".into(),
            duration_ms: 200_000,
            cover: None,
            playing: true,
        };
        updates
            .try_send(Update::Show(Some(shown), 5_000, false))
            .unwrap();

        let client = async {
            let bus = Connection::session().await?;
            let player = Proxy::new(
                &bus,
                "org.mpris.MediaPlayer2.codetta",
                "/org/mpris/MediaPlayer2",
                "org.mpris.MediaPlayer2.Player",
            )
            .await?;
            // The server starts alongside us.
            while player.get_property::<i64>("Position").await.unwrap_or(0) != 5_000_000 {
                smol::Timer::after(std::time::Duration::from_millis(20)).await;
            }
            player.call_method("PlayPause", &()).await?;
            player.call_method("Seek", &(-2_000_000i64)).await?;
            player.get_property::<String>("PlaybackStatus").await
        };
        let status = smol::block_on(smol::future::or(client, async {
            serve(keys, queue).await?;
            Ok("the server stopped".into())
        }));
        assert_eq!(status.unwrap(), "Playing");
        assert_eq!(pressed.try_recv(), Ok(MediaKey::Toggle));
        assert_eq!(pressed.try_recv(), Ok(MediaKey::SeekBy(-2_000)));
    }
}
