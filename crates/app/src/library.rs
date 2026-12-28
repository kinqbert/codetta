//! The main view: a status line, a virtualized track list and the player bar.

use std::{ops::Range, time::Duration};

use codetta_core::Track;
use codetta_player::{NowPlaying, soloist};
use gpui_kit::{prelude::*, *};

use crate::{
    Options,
    bench::{Bench, mb},
    covers::Covers,
    memory,
    playback::{Playback, Stage},
    theme,
};

const ROW: f32 = 44.0;
const COVER: f32 = 34.0;
const SEEK_STEP: i64 = 10_000;
const VOLUME_STEP: i8 = 5;
/// Until M2 brings the real library, every row plays this. From Soloist's docs.
const TEST_TRACK: &str = "spotify:track:6rqhFgbbKwnb9MLmUQDhG6";

actions!(
    library,
    [
        Up,
        Down,
        PageUp,
        PageDown,
        Top,
        Bottom,
        Play,
        TogglePause,
        SeekBack,
        SeekForward,
        VolumeUp,
        VolumeDown,
        ChooseSoloist,
        Terms,
        Install,
        Download,
        GetKey,
        PasteKey,
        Retry
    ]
);

pub fn bind_keys(cx: &mut App) {
    let context = Some("Library");
    cx.bind_keys([
        KeyBinding::new("up", Up, context),
        KeyBinding::new("k", Up, context),
        KeyBinding::new("down", Down, context),
        KeyBinding::new("j", Down, context),
        KeyBinding::new("pageup", PageUp, context),
        KeyBinding::new("pagedown", PageDown, context),
        KeyBinding::new("home", Top, context),
        KeyBinding::new("end", Bottom, context),
        KeyBinding::new("enter", Play, context),
        KeyBinding::new("space", TogglePause, context),
        KeyBinding::new("left", SeekBack, context),
        KeyBinding::new("right", SeekForward, context),
        KeyBinding::new("-", VolumeDown, context),
        KeyBinding::new("=", VolumeUp, context),
        KeyBinding::new("o", ChooseSoloist, context),
        KeyBinding::new("d", Install, context),
        KeyBinding::new("t", Terms, context),
        KeyBinding::new("g", Download, context),
        KeyBinding::new("a", GetKey, context),
        KeyBinding::new("cmd-v", PasteKey, context),
        KeyBinding::new("ctrl-v", PasteKey, context),
        KeyBinding::new("r", Retry, context),
    ]);
}

pub struct Library {
    tracks: Vec<Track>,
    selected: usize,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    pub covers: Covers,
    pub playback: Entity<Playback>,
    bench: Option<Bench>,
}

impl Library {
    pub fn new(options: &Options, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        if options.bench.is_some() {
            cx.on_next_frame(window, Self::bench_frame);
        }
        let playback = cx.new(|cx| Playback::new(options.demo, cx));
        cx.observe(&playback, |_, _, cx| cx.notify()).detach();
        Self {
            tracks: codetta_core::demo::library(options.tracks),
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            focus,
            playback,
            covers: Covers::new(options.cover_mb * 1024 * 1024),
            bench: options.bench.map(Bench::new),
        }
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = index.min(self.tracks.len().saturating_sub(1));
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn page(&self) -> usize {
        let height = f32::from(self.scroll.0.borrow().base_handle.bounds().size.height);
        ((height / ROW) as usize).saturating_sub(1).max(1)
    }

    fn play(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(track) = self.tracks.get(index) else {
            return;
        };
        self.playback.update(cx, |playback, cx| {
            let track = if playback.demo {
                NowPlaying {
                    uri: track.uri.clone(),
                    title: track.title.clone(),
                    artist: track.artist.clone(),
                    duration_ms: track.seconds as u64 * 1000,
                }
            } else {
                NowPlaying {
                    uri: TEST_TRACK.into(),
                    title: "Test track".into(),
                    artist: String::new(),
                    duration_ms: 0,
                }
            };
            playback.play(track, cx);
        });
    }

    /// An action handler that goes straight to playback.
    fn control<A: Action>(
        &self,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Playback, &A, &mut Context<Playback>) + 'static,
    ) -> impl Fn(&A, &mut Window, &mut App) + 'static {
        cx.listener(move |this, action: &A, _, cx| {
            this.playback
                .update(cx, |playback, cx| run(playback, action, cx));
        })
    }

    fn paste_key(&mut self, cx: &mut Context<Self>) {
        // Only when the panel asks for it, so a stray paste can't replace the key.
        let wanted = matches!(
            self.playback.read(cx).stage,
            Stage::NeedsKey | Stage::Failed(_)
        );
        let text = cx.read_from_clipboard().and_then(|item| item.text());
        if let (true, Some(key)) = (wanted, text) {
            self.playback
                .update(cx, |playback, cx| playback.use_key(key, cx));
        }
    }

    fn choose_soloist(&mut self, cx: &mut Context<Self>) {
        self.playback.update(cx, |playback, cx| {
            if playback.stage.offers_install() {
                playback.choose_binary(cx);
            }
        });
    }

    fn bench_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.tracks.len();
        let Some(bench) = &mut self.bench else { return };
        bench.frame(&self.covers);

        if bench.finished() {
            // Let memory settle, then report.
            cx.spawn(async move |library, cx| {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                library
                    .update(cx, |library, cx| {
                        if let Some(bench) = &mut library.bench {
                            bench.report();
                        }
                        cx.quit();
                    })
                    .ok();
            })
            .detach();
            return;
        }

        let handle = self.scroll.0.borrow().base_handle.clone();
        let bottom = f32::from(handle.max_offset().y).abs();
        handle.set_offset(point(px(0.0), px(-bottom * bench.position(rows))));
        cx.notify();
        cx.on_next_frame(window, Self::bench_frame);
    }

    fn rows(
        &mut self,
        visible: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let pixels = (COVER * window.scale_factor()).ceil() as u32;
        self.covers
            .want(visible.clone(), &self.tracks, pixels, window, cx);
        visible.map(|index| self.row(index, cx)).collect()
    }

    fn row(&mut self, index: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let cover = self.covers.get(self.tracks[index].cover);
        let track = &self.tracks[index];
        let playing = self
            .playback
            .read(cx)
            .track
            .as_ref()
            .is_some_and(|playing| playing.uri == track.uri);

        div()
            .id(index)
            .h(px(ROW))
            .w_full()
            .px_3()
            .flex()
            .items_center()
            .gap_3()
            .hover(|row| row.bg(rgb(theme::HOVER)))
            .when(self.selected == index, |row| row.bg(rgb(theme::SELECTED)))
            .on_click(cx.listener(move |library, event: &ClickEvent, _, cx| {
                library.select(index, cx);
                if event.click_count() == 2 {
                    library.play(index, cx);
                }
            }))
            .child(cover_box(cover))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .when(playing, |title| title.text_color(rgb(theme::ACCENT)))
                            .child(track.title.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(rgb(theme::MUTED))
                            .child(format!("{} · {}", track.artist, track.album)),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(theme::MUTED))
                    .child(track.length()),
            )
    }

    fn status(&self) -> Div {
        let memory = memory::used().map_or("n/a".into(), |m| format!("{:.0} MB", mb(m)));
        div()
            .flex_none()
            .h(px(28.0))
            .px_3()
            .flex()
            .items_center()
            .justify_between()
            .text_xs()
            .text_color(rgb(theme::MUTED))
            .border_b_1()
            .border_color(rgb(theme::LINE))
            .child(format!("Demo library · {} tracks", self.tracks.len()))
            .child(format!(
                "app {memory} · {} covers, {:.1} MB",
                self.covers.len(),
                mb(self.covers.bytes() as u64)
            ))
    }
}

pub fn cover_box(image: Option<std::sync::Arc<RenderImage>>) -> Div {
    div()
        .flex_none()
        .size(px(COVER))
        .bg(rgb(theme::LINE))
        .children(image.map(|image| img(image).size_full()))
}

impl Render for Library {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context("Library")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::BACKGROUND))
            .text_color(rgb(theme::TEXT))
            .text_sm()
            .on_action(cx.listener(|this, _: &Up, _, cx| {
                this.select(this.selected.saturating_sub(1), cx);
            }))
            .on_action(cx.listener(|this, _: &Down, _, cx| {
                this.select(this.selected + 1, cx);
            }))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| {
                this.select(this.selected.saturating_sub(this.page()), cx);
            }))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| {
                this.select(this.selected + this.page(), cx);
            }))
            .on_action(cx.listener(|this, _: &Top, _, cx| this.select(0, cx)))
            .on_action(cx.listener(|this, _: &Bottom, _, cx| {
                this.select(this.tracks.len(), cx);
            }))
            .on_action(cx.listener(|this, _: &Play, _, cx| this.play(this.selected, cx)))
            .on_action(self.control(cx, |playback, _: &TogglePause, cx| playback.toggle(cx)))
            .on_action(self.control(cx, |playback, _: &SeekBack, cx| {
                playback.seek_by(-SEEK_STEP, cx);
            }))
            .on_action(self.control(cx, |playback, _: &SeekForward, cx| {
                playback.seek_by(SEEK_STEP, cx);
            }))
            .on_action(self.control(cx, |playback, _: &VolumeDown, cx| {
                playback.change_volume(-VOLUME_STEP, cx);
            }))
            .on_action(self.control(cx, |playback, _: &VolumeUp, cx| {
                playback.change_volume(VOLUME_STEP, cx);
            }))
            .on_action(self.control(cx, |playback, _: &Retry, cx| {
                if matches!(playback.stage, Stage::Failed(_)) {
                    playback.start(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ChooseSoloist, _, cx| this.choose_soloist(cx)))
            .on_action(cx.listener(|this, _: &PasteKey, _, cx| this.paste_key(cx)))
            .on_action(self.control(cx, |playback, _: &Install, cx| {
                if playback.stage.offers_install() {
                    playback.install(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Download, _, cx| {
                if this.playback.read(cx).stage.offers_install() {
                    cx.open_url(soloist::DOWNLOAD_URL);
                }
            }))
            .on_action(cx.listener(|this, _: &Terms, _, cx| {
                if this.playback.read(cx).stage == Stage::NeedsBinary {
                    cx.open_url(soloist::TERMS_URL);
                }
            }))
            .on_action(cx.listener(|this, _: &GetKey, _, cx| {
                if this.playback.read(cx).stage == Stage::NeedsKey {
                    cx.open_url(soloist::API_KEY_URL);
                }
            }))
            .child(self.status())
            .child(
                uniform_list("tracks", self.tracks.len(), cx.processor(Self::rows))
                    .track_scroll(&self.scroll)
                    .flex_1()
                    .min_h_0(),
            )
            .children(self.setup_panel(cx))
            .child(self.player_bar(cx))
    }
}

#[cfg(test)]
mod tests {
    use codetta_player::Status;
    use gpui_kit::TestAppContext;

    use super::{Library, SEEK_STEP, bind_keys};
    use crate::Options;

    #[gpui_kit::test]
    fn keys_reach_the_player(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let options = Options {
            demo: true,
            tracks: 100,
            cover_mb: 1,
            bench: None,
            empty: false,
        };
        let (library, cx) = cx.add_window_view(|window, cx| Library::new(&options, window, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("j j enter right space = =");
        library.read_with(cx, |library, cx| {
            let playback = library.playback.read(cx);
            let track = playback.track.as_ref().unwrap();
            assert_eq!(track.uri, library.tracks[2].uri);
            assert_eq!(playback.status, Status::Paused);
            assert!(playback.position() >= SEEK_STEP as u64);
            assert_eq!(playback.volume, 50);
        });
    }
}
