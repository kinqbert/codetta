//! Media keys and the system's "now playing" display.

#[cfg(target_os = "linux")]
#[path = "media/linux.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "media/macos.rs"]
mod system;

use std::time::Instant;

use codetta_core::CoverId;
use codetta_spotify::CoverLoader;
use gpui_kit::{Context, Task};

use crate::playback::Playback;

/// The system counts along by itself. Correct it when it is off by more.
const DRIFT_MS: u64 = 1_500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKey {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    /// Milliseconds from the start.
    SeekTo(u64),
    #[cfg(target_os = "linux")]
    SeekBy(i64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u64,
    pub cover: Option<CoverId>,
    pub playing: bool,
}

pub struct Media {
    controls: system::Controls,
    shown: Option<Shown>,
    position: u64,
    at: Instant,
    _keys: Task<()>,
    #[cfg(target_os = "macos")]
    cover: Option<Task<()>>,
}

impl Media {
    pub fn new(cx: &mut Context<Playback>) -> Self {
        let (sender, keys) = async_channel::unbounded();
        Self {
            controls: system::Controls::new(sender, cx),
            shown: None,
            position: 0,
            at: Instant::now(),
            _keys: cx.spawn(async move |playback, cx| {
                while let Ok(key) = keys.recv().await {
                    let pressed = playback.update(cx, |playback, cx| playback.press(key, cx));
                    if pressed.is_err() {
                        break;
                    }
                }
            }),
            #[cfg(target_os = "macos")]
            cover: None,
        }
    }

    pub fn show(
        &mut self,
        shown: Option<Shown>,
        position: u64,
        loader: Option<&CoverLoader>,
        cx: &mut Context<Playback>,
    ) {
        self.controls.set_position(position);
        let playing = self.shown.as_ref().is_some_and(|shown| shown.playing);
        let passed = if playing {
            self.at.elapsed()
        } else {
            Default::default()
        };
        let expected = self.position + passed.as_millis() as u64;
        let jumped = expected.abs_diff(position) > DRIFT_MS;
        if shown == self.shown && !(jumped && shown.is_some()) {
            return;
        }
        self.controls.show(shown.as_ref(), position, jumped);
        let cover = |shown: &Option<Shown>| shown.as_ref().and_then(|shown| shown.cover);
        if cover(&shown) != cover(&self.shown) {
            self.load_cover(cover(&shown), loader, cx);
        }
        self.shown = shown;
        self.position = position;
        self.at = Instant::now();
    }

    /// macOS wants the image itself. Linux gets a link with the rest.
    #[cfg(target_os = "macos")]
    fn load_cover(
        &mut self,
        cover: Option<CoverId>,
        loader: Option<&CoverLoader>,
        cx: &mut Context<Playback>,
    ) {
        self.controls.set_cover(None);
        self.cover = None;
        let (Some(CoverId::Spotify(id)), Some(loader)) = (cover, loader.cloned()) else {
            return;
        };
        self.cover = Some(cx.spawn(async move |playback, cx| {
            let mut file = loader.get(codetta_spotify::larger_cover(id)).recv().await;
            if file.is_err() {
                file = loader.get(id).recv().await;
            }
            let Ok(file) = file else { return };
            playback
                .update(cx, |playback, _| {
                    if let Some(media) = playback.media() {
                        media.controls.set_cover(Some(&file));
                    }
                })
                .ok();
        }));
    }

    #[cfg(target_os = "linux")]
    fn load_cover(
        &mut self,
        _: Option<CoverId>,
        _: Option<&CoverLoader>,
        _: &mut Context<Playback>,
    ) {
    }
}
