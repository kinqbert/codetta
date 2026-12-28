//! The song that plays, large, in a window of its own. Made to be left open on
//! a second screen.

use std::{cell::Cell, rc::Rc, time::Duration};

use codetta_core::clock;
use gpui_kit::{prelude::*, *};

use crate::{
    library::{
        Back, ChangeRepeat, Next, Previous, SEEK_STEP, SeekBack, SeekForward, TogglePause,
        ToggleShuffle, VOLUME_STEP, VolumeDown, VolumeUp,
    },
    picture::Picture,
    playback::{Playback, Stage},
    player_bar::controls,
    theme,
};

actions!(song, [ToggleFullScreen]);

/// Quieter than the title, but readable on the brightest backdrop.
const SOFT: u32 = 0xccc9c4;
const VOLUME_TIME: Duration = Duration::from_secs(2);

pub fn bind_keys(cx: &mut App) {
    let context = Some("Song");
    cx.bind_keys([
        KeyBinding::new("space", TogglePause, context),
        KeyBinding::new("n", Next, context),
        KeyBinding::new("shift-n", Previous, context),
        KeyBinding::new("left", SeekBack, context),
        KeyBinding::new("right", SeekForward, context),
        KeyBinding::new("-", VolumeDown, context),
        KeyBinding::new("=", VolumeUp, context),
        KeyBinding::new("shift-s", ToggleShuffle, context),
        KeyBinding::new("shift-r", ChangeRepeat, context),
        KeyBinding::new("escape", Back, context),
        KeyBinding::new("shift-v", Back, context),
        KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, context),
        KeyBinding::new("f11", ToggleFullScreen, context),
    ]);
}

/// The window is on its way, so a second key press shouldn't open another.
struct Opening;

impl Global for Opening {}

/// Opens the song view, on another screen than `from` if there is one, or
/// brings it to the front.
pub fn open(playback: Entity<Playback>, from: &Window, cx: &mut App) {
    let mut windows = cx.windows().into_iter();
    if let Some(open) = windows.find_map(|window| window.downcast::<SongView>()) {
        // That window can't change while this one handles a key.
        return cx.defer(move |cx| {
            open.update(cx, |_, window, _| window.activate_window())
                .ok();
        });
    }
    if cx.has_global::<Opening>() {
        return;
    }
    cx.set_global(Opening);
    let here = from.display(cx).map(|display| display.id());
    let mut displays = cx.displays().into_iter().map(|display| display.id());
    let display = displays.find(|id| here.is_some() && Some(*id) != here);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(
            display.or(here),
            size(px(960.0), px(600.0)),
            cx,
        )),
        display_id: display.or(here),
        window_min_size: Some(size(px(280.0), px(320.0))),
        app_id: Some("codetta".into()),
        titlebar: Some(TitlebarOptions {
            title: Some("Codetta: song".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    cx.spawn(async move |cx| {
        let opened = cx
            .update(|cx| {
                cx.open_window(options, move |window, cx| {
                    cx.new(|cx| SongView::new(playback, window, cx))
                })
            })
            .await;
        cx.update(|cx| {
            cx.remove_global::<Opening>();
        });
        if let Err(error) = opened {
            eprintln!("could not open the song view: {error:#}");
        }
    })
    .detach();
}

pub struct SongView {
    playback: Entity<Playback>,
    picture: Entity<Picture>,
    focus: FocusHandle,
    /// Where the progress bar was drawn, to know what a click on it means.
    bar: Rc<Cell<Bounds<Pixels>>>,
    /// Shows the volume for a moment after it changed.
    volume: Option<Task<()>>,
}

impl SongView {
    pub fn new(playback: Entity<Playback>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let picture = cx.new(|_| Picture::new(true));
        cx.observe(&playback, |_, _, cx| cx.notify()).detach();
        cx.observe(&picture, |_, _, cx| cx.notify()).detach();
        Self {
            playback,
            picture,
            focus,
            bar: Rc::default(),
            volume: None,
        }
    }

    fn control<A: Action>(
        cx: &mut Context<Self>,
        run: impl Fn(&mut Playback, &mut Context<Playback>) + 'static,
    ) -> impl Fn(&A, &mut Window, &mut App) + 'static {
        cx.listener(move |this, _: &A, _, cx| this.playback.update(cx, &run))
    }

    fn change_volume(&mut self, by: i8, cx: &mut Context<Self>) {
        self.playback
            .update(cx, |playback, cx| playback.change_volume(by, cx));
        self.volume = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(VOLUME_TIME).await;
            this.update(cx, |this, cx| {
                this.volume = None;
                cx.notify();
            })
            .ok();
        }));
    }

    fn progress(&self, duration: u64, position: u64, text: Pixels) -> Div {
        let played = position as f32 / duration.max(1) as f32;
        let (bar, playback) = (self.bar.clone(), self.playback.clone());
        let place = self.bar.clone();
        div()
            .w_full()
            .child(
                // Taller than it looks, so it is easy to hit.
                div()
                    .id("progress")
                    .relative()
                    .h(px(16.0))
                    .w_full()
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_click(move |event: &ClickEvent, _, cx| {
                        let bar = bar.get();
                        let x = event.position().x - bar.left();
                        let part = (x / bar.size.width.max(px(1.0))).clamp(0.0, 1.0);
                        playback.update(cx, |playback, cx| {
                            playback.seek((duration as f32 * part) as u64, cx);
                        });
                    })
                    .child(
                        canvas(move |bounds, _, _| place.set(bounds), |_, _, _, _| {})
                            .absolute()
                            .size_full(),
                    )
                    .child(
                        div()
                            .h(px(4.0))
                            .w_full()
                            .rounded_full()
                            .bg(rgba(0xffffff33))
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(played))
                                    .rounded_full()
                                    .bg(rgb(theme::ACCENT)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_size(text)
                    .text_color(rgb(SOFT))
                    .child(clock(position))
                    .child(clock(duration)),
            )
    }
}

impl Render for SongView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let playback = self.playback.read(cx);
        let playing = playback.track.clone();
        let track = playback.queue().current().cloned();
        // The player can be on a song that isn't from our queue.
        let track = track.filter(|track| playing.as_ref().is_some_and(|now| now.uri == track.uri));
        let next = playback.queue().next().next();
        let next = next.map(|next| format!("Next: {} · {}", next.title, next.artist));
        let position = playback.position();
        let bottom = match (&playback.message, &playback.stage, &self.volume) {
            (_, _, Some(_)) => format!("Volume {}", playback.volume),
            (Some(message), _, _) => message.clone(),
            (_, Stage::Starting, _) => "Starting Soloist…".into(),
            _ => next.unwrap_or_default(),
        };
        let loader = playback.cover_loader.clone();
        let cover = track.as_ref().and_then(|track| track.cover);
        self.picture.update(cx, |picture, cx| {
            picture.show(cover, loader, window, cx);
        });
        let picture = self.picture.read(cx);
        let (image, backdrop) = (picture.image(), picture.backdrop());

        // The cover takes what the window has to give, and the text follows it.
        let space = window.viewport_size();
        let wide = space.width > space.height * 1.2;
        let padding = (space.width.min(space.height) * 0.08).clamp(px(16.0), px(96.0));
        let side = match wide {
            true => (space.height - padding * 2.0).min(space.width * 0.42),
            // The rest needs this much, however small the window is.
            false => (space.width - padding * 2.0)
                .min(space.height * 0.5)
                .min(space.height - padding * 2.0 - px(170.0)),
        };
        let title_size = (side * 0.11).clamp(px(20.0), px(72.0));
        let artist_size = (title_size * 0.55).clamp(px(14.0), px(36.0));
        let small = (title_size * 0.28).clamp(px(12.0), px(20.0));
        let album = track.map(|track| track.album).unwrap_or_default();

        let words = div()
            .w_full()
            .flex()
            .flex_col()
            .when(!wide, |words| words.items_center().text_center())
            .child(
                div()
                    .max_w_full()
                    .text_size(title_size)
                    .line_height(relative(1.15))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_clamp(2)
                    .child(match &playing {
                        Some(track) => track.title.clone(),
                        None => "Nothing playing".into(),
                    }),
            )
            .children(playing.as_ref().map(|track| {
                div()
                    .max_w_full()
                    .pt(title_size * 0.25)
                    .truncate()
                    .text_size(artist_size)
                    .child(track.artist.clone())
            }))
            .when(!album.is_empty() && space.height >= px(440.0), |words| {
                words.child(
                    div()
                        .max_w_full()
                        .truncate()
                        .text_size((artist_size * 0.8).max(px(13.0)))
                        .text_color(rgb(SOFT))
                        .child(album),
                )
            });
        let duration = playing.as_ref().map_or(0, |track| track.duration_ms);
        let panel = div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(padding * 0.4)
            .map(|panel| match wide {
                true => panel.flex_1().max_w(px(900.0)),
                false => panel.w(side.max(px(240.0)).min(space.width - padding * 2.0)),
            })
            .child(words)
            .when(duration > 0, |panel| {
                panel.child(self.progress(duration, position, small))
            })
            .child(
                div()
                    .flex()
                    .gap_2()
                    .when(!wide, |row| row.justify_center())
                    .children(controls(
                        self.playback.read(cx),
                        (title_size * 0.8).clamp(px(40.0), px(56.0)),
                        true,
                        rgba(0xffffff88),
                    )),
            )
            .when(space.height >= px(440.0), |panel| {
                panel.child(
                    div()
                        .h(small * 1.6)
                        .truncate()
                        .text_size(small)
                        .text_color(rgb(SOFT))
                        .when(!wide, |line| line.text_center())
                        .child(bottom),
                )
            });

        div()
            .key_context("Song")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(rgb(theme::BACKGROUND))
            .text_color(rgb(theme::TEXT))
            .on_action(Self::control::<TogglePause>(cx, Playback::toggle))
            .on_action(Self::control::<Next>(cx, Playback::next))
            .on_action(Self::control::<Previous>(cx, Playback::previous))
            .on_action(Self::control::<ToggleShuffle>(cx, Playback::toggle_shuffle))
            .on_action(Self::control::<ChangeRepeat>(cx, Playback::change_repeat))
            .on_action(Self::control::<SeekBack>(cx, |playback, cx| {
                playback.seek_by(-SEEK_STEP, cx);
            }))
            .on_action(Self::control::<SeekForward>(cx, |playback, cx| {
                playback.seek_by(SEEK_STEP, cx);
            }))
            .on_action(cx.listener(|this, _: &VolumeDown, _, cx| {
                this.change_volume(-VOLUME_STEP, cx);
            }))
            .on_action(cx.listener(|this, _: &VolumeUp, _, cx| {
                this.change_volume(VOLUME_STEP, cx);
            }))
            .on_action(|_: &ToggleFullScreen, window, _| window.toggle_fullscreen())
            .on_action(|_: &Back, window, _| match window.is_fullscreen() {
                true => window.toggle_fullscreen(),
                false => window.remove_window(),
            })
            .children(backdrop.map(|image| {
                // Its edges fade out, so keep them outside of the window.
                img(image)
                    .absolute()
                    .top(px(-4.0))
                    .left(px(-4.0))
                    .w(space.width + px(8.0))
                    .h(space.height + px(8.0))
                    .object_fit(ObjectFit::Fill)
            }))
            .child(
                div()
                    .absolute()
                    .size_full()
                    .p(padding)
                    .flex()
                    .when(!wide, |page| page.flex_col())
                    .items_center()
                    .justify_center()
                    .gap(padding * 0.75)
                    .child(
                        div()
                            .id("cover")
                            .flex_none()
                            .size(side)
                            .rounded_md()
                            .bg(rgba(0xffffff14))
                            .shadow_lg()
                            .on_click(|event: &ClickEvent, window, _| {
                                if event.click_count() == 2 {
                                    window.toggle_fullscreen();
                                }
                            })
                            .children(image.map(|image| {
                                img(image)
                                    .size_full()
                                    .rounded_md()
                                    .object_fit(ObjectFit::Cover)
                            })),
                    )
                    .child(panel),
            )
    }
}

#[cfg(test)]
mod tests {
    use codetta_core::demo;
    use codetta_player::Status;
    use gpui_kit::{AppContext as _, Modifiers, TestAppContext, point, px};

    use super::SongView;
    use crate::{
        Options,
        library::{self, Library},
        playback::Playback,
        song,
    };

    #[gpui_kit::test]
    fn opens_once_and_closes_alone(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::base::init(cx);
            library::bind_keys(cx);
            song::bind_keys(cx);
        });
        let options = Options {
            demo: true,
            tracks: 3,
            cover_mb: 1,
            bench: None,
            empty: false,
            stats: false,
            timing: None,
        };
        let playback = cx.new(|cx| Playback::new(true, cx));
        let (_, cx) = cx.add_window_view(|window, cx| Library::new(&options, playback, window, cx));
        cx.simulate_keystrokes("shift-v shift-v");
        cx.run_until_parked();
        cx.simulate_keystrokes("shift-v");
        cx.run_until_parked();
        let windows = cx.windows();
        assert_eq!(windows.len(), 2);
        let song = windows
            .iter()
            .find(|window| window.downcast::<SongView>().is_some());
        let song = *song.unwrap();
        song.update(cx, |_, window, cx| {
            window.dispatch_keystroke(gpui_kit::Keystroke::parse("escape").unwrap(), cx)
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
    }

    #[gpui_kit::test]
    fn controls_the_player_from_its_own_window(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::base::init(cx);
            song::bind_keys(cx);
        });
        let playback = cx.new(|cx| Playback::new(true, cx));
        cx.run_until_parked();
        playback.update(cx, |playback, cx| playback.play(demo::library(3), 0, cx));
        let (view, cx) = cx.add_window_view({
            let playback = playback.clone();
            |window, cx| SongView::new(playback, window, cx)
        });
        cx.run_until_parked();
        let state = |cx: &mut gpui_kit::VisualTestContext| {
            cx.run_until_parked();
            playback.read_with(cx, |playback, _| {
                let uri = playback.track.as_ref().unwrap().uri.clone();
                (uri, playback.status, playback.position())
            })
        };
        cx.simulate_keystrokes("n space");
        let (uri, status, _) = state(cx);
        assert_eq!((uri, status), (demo::track(1).uri, Status::Paused));

        // A click in the middle of the bar, wherever that is.
        let bar = view.read_with(cx, |view, _| view.bar.get());
        assert!(bar.size.width > px(100.0));
        cx.simulate_click(point(bar.center().x, bar.center().y), Modifiers::default());
        let half = u64::from(demo::track(1).duration_ms) / 2;
        assert!(state(cx).2.abs_diff(half) < 2_000);

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
    }
}
