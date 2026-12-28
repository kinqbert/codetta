//! The main view: a status line, a virtualized track list and the player bar.

use std::{
    fs,
    ops::Range,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use codetta_core::{CoverId, Track, store::Store};
use codetta_player::{NowPlaying, soloist};
use codetta_spotify::{CoverLoader, LibraryEvent, LibraryService};
use gpui_kit::{prelude::*, *};

use crate::{
    Options,
    bench::{Bench, mb},
    covers::Covers,
    memory, paths,
    playback::{Playback, Stage},
    theme,
};

const ROW: f32 = 44.0;
/// Spotify's small covers are 64 pixels, so this is sharp on a 2x display.
const COVER: f32 = 32.0;
/// Rows above and below the viewport whose covers load early.
const MARGIN: usize = 12;
const SEEK_STEP: i64 = 10_000;
const VOLUME_STEP: i8 = 5;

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
        Retry,
        LogIn,
        Sync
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
        KeyBinding::new("l", LogIn, context),
        KeyBinding::new("cmd-r", Sync, context),
        KeyBinding::new("ctrl-r", Sync, context),
    ]);
}

pub struct Library {
    tracks: Vec<Track>,
    selected: usize,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    pub covers: Covers,
    pub playback: Entity<Playback>,
    /// What plays and its cover, kept so drawing doesn't search for it.
    playing_cover: (Option<String>, Option<CoverId>),
    /// `None` in demo mode, or if it could not start.
    service: Option<LibraryService>,
    pub account: LibraryEvent,
    timing: Option<Instant>,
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
        cx.observe(&playback, |this, _, cx| {
            this.find_playing_cover(false, cx);
            cx.notify();
        })
        .detach();

        let mut account = LibraryEvent::UpToDate;
        let (mut service, mut loader) = (None, None);
        if !options.demo {
            Self::load(cx);
            match start_service() {
                Ok(started) => service = Some(started),
                Err(reason) => account = LibraryEvent::Failed(reason),
            }
            loader = paths::cache_dir().and_then(|dir| CoverLoader::start(dir.join("covers")).ok());
        }
        if let Some(service) = &service {
            let events = service.events();
            cx.spawn(async move |this, cx| {
                while let Ok(event) = events.recv().await {
                    if this.update(cx, |this, cx| this.receive(event, cx)).is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        Self {
            tracks: if options.demo {
                codetta_core::demo::library(options.tracks)
            } else {
                Vec::new()
            },
            playing_cover: (None, None),
            service,
            account,
            timing: options.timing,
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            focus,
            playback,
            covers: Covers::new(options.cover_mb * 1024 * 1024, loader),
            bench: options.bench.map(Bench::new),
        }
    }

    fn receive(&mut self, event: LibraryEvent, cx: &mut Context<Self>) {
        match event {
            LibraryEvent::Changed => return Self::load(cx),
            // We are online, so covers that failed may work now.
            LibraryEvent::UpToDate => self.covers.retry_failed(),
            _ => {}
        }
        self.account = event;
        cx.notify();
    }

    /// Reads the library from disk, off the UI thread.
    fn load(cx: &mut Context<Self>) {
        let read = cx.background_executor().spawn(async {
            let store = Store::open(&database()?).ok()?;
            store.liked_tracks().ok()
        });
        cx.spawn(async move |this, cx| {
            if let Some(tracks) = read.await {
                this.update(cx, |this, cx| this.show(tracks, cx)).ok();
            }
        })
        .detach();
    }

    /// Swaps in a new list and keeps the same track selected.
    fn show(&mut self, tracks: Vec<Track>, cx: &mut Context<Self>) {
        // At the top, stay at the top, so new songs come into view.
        let selected = self.tracks.get(self.selected).filter(|_| self.selected > 0);
        self.selected = selected
            .and_then(|old| tracks.iter().position(|track| track.uri == old.uri))
            .unwrap_or(0);
        self.tracks = tracks;
        self.find_playing_cover(true, cx);
        if !self.tracks.is_empty()
            && let Some(started) = self.timing.take()
        {
            let count = self.tracks.len();
            println!("{count} tracks after {} ms", started.elapsed().as_millis());
        }
        cx.notify();
    }

    fn find_playing_cover(&mut self, reloaded: bool, cx: &App) {
        let playing = self.playback.read(cx).track.as_ref();
        let uri = playing.map(|track| track.uri.as_str());
        if reloaded || uri != self.playing_cover.0.as_deref() {
            let cover = uri
                .and_then(|uri| self.tracks.iter().find(|track| track.uri == uri))
                .and_then(|track| track.cover);
            self.playing_cover = (uri.map(str::to_owned), cover);
        }
    }

    pub fn cover_of_playing(&mut self) -> Option<Arc<RenderImage>> {
        self.covers.get(self.playing_cover.1?)
    }

    fn log_in(&mut self) {
        let wanted = matches!(
            self.account,
            LibraryEvent::LoggedOut | LibraryEvent::LoggingIn | LibraryEvent::Failed(_)
        );
        if let Some(service) = self.service.as_ref().filter(|_| wanted) {
            service.log_in();
        }
    }

    fn sync(&mut self) {
        let idle = matches!(
            self.account,
            LibraryEvent::UpToDate | LibraryEvent::Failed(_)
        );
        if let Some(service) = self.service.as_ref().filter(|_| idle) {
            service.sync();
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
            let track = NowPlaying {
                uri: track.uri.clone(),
                title: track.title.clone(),
                artist: track.artist.clone(),
                duration_ms: track.duration_ms as u64,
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
        let near =
            visible.start.saturating_sub(MARGIN)..(visible.end + MARGIN).min(self.tracks.len());
        let wanted: Vec<_> = self.tracks[near]
            .iter()
            .filter_map(|track| track.cover)
            .chain(self.playing_cover.1)
            .collect();
        self.covers.want(&wanted, pixels, window, cx);
        visible.map(|index| self.row(index, cx)).collect()
    }

    fn row(&mut self, index: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let cover = self.tracks[index].cover.and_then(|id| self.covers.get(id));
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

    fn status(&self, cx: &App) -> Div {
        let name = match self.playback.read(cx).demo {
            true => "Demo library",
            false => "Liked Songs",
        };
        let state = match self.account {
            LibraryEvent::Syncing => " · syncing",
            _ => "",
        };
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
            .child(format!("{name} · {} tracks{state}", self.tracks.len()))
            .child(format!(
                "app {memory} · {} covers, {:.1} MB",
                self.covers.len(),
                mb(self.covers.bytes() as u64)
            ))
    }
}

fn database() -> Option<PathBuf> {
    Some(paths::data_dir()?.join("library.db"))
}

fn start_service() -> Result<LibraryService, String> {
    let database = database().ok_or("There is no home folder")?;
    if let Some(folder) = database.parent() {
        fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    }
    LibraryService::start(database).map_err(|error| error.to_string())
}

pub fn cover_box(image: Option<Arc<RenderImage>>) -> Div {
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
            .on_action(cx.listener(|this, _: &LogIn, _, _| this.log_in()))
            .on_action(cx.listener(|this, _: &Sync, _, _| this.sync()))
            .child(self.status(cx))
            .child(
                uniform_list("tracks", self.tracks.len(), cx.processor(Self::rows))
                    .track_scroll(&self.scroll)
                    .flex_1()
                    .min_h_0(),
            )
            .children(self.panel(cx))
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
            timing: None,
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
