//! The bar at the bottom.

use codetta_core::{clock, queue::Repeat};
use codetta_player::Status;
use gpui_kit::{prelude::*, *};

use crate::{
    library::{ChangeRepeat, Library, Next, Previous, TogglePause, ToggleShuffle, cover_box},
    panels::tip,
    playback::Stage,
    theme,
};

// Drawn on a 16 by 16 grid. Only the shape counts: the color comes from us.
const PREVIOUS: &[u8] = include_bytes!("../icons/previous.svg");
const NEXT: &[u8] = include_bytes!("../icons/next.svg");
const PLAY: &[u8] = include_bytes!("../icons/play.svg");
const PAUSE: &[u8] = include_bytes!("../icons/pause.svg");
const SHUFFLE: &[u8] = include_bytes!("../icons/shuffle.svg");
const REPEAT: &[u8] = include_bytes!("../icons/repeat.svg");
const REPEAT_ONE: &[u8] = include_bytes!("../icons/repeat-one.svg");

impl Library {
    pub fn player_bar(&mut self, cx: &mut Context<Self>) -> Div {
        let playback = self.playback.read(cx);
        let (title, artist) = match &playback.track {
            Some(track) => (track.title.clone(), track.artist.clone()),
            None => ("Nothing playing".into(), "Enter or double-click".into()),
        };
        let duration = playback.track.as_ref().map_or(0, |track| track.duration_ms);
        let position = playback.position();
        let played = position as f32 / duration.max(1) as f32;
        let failed = playback.message.is_some();
        let detail = match (&playback.message, &playback.stage) {
            (Some(message), _) => message.clone(),
            (None, Stage::Starting) => "Starting Soloist…".into(),
            _ => artist,
        };
        let time = match (duration, playback.status) {
            (0, _) => String::new(),
            (_, Status::Buffering) => "Loading…".into(),
            _ => format!("{} / {}", clock(position), clock(duration)),
        };
        let volume = format!("vol {}", playback.volume);
        let (play_icon, play_label) = match playback.advancing() || playback.plays_when_ready() {
            true => (PAUSE, "Pause"),
            false => (PLAY, "Play"),
        };
        let shuffle = playback.queue().shuffle();
        let (repeat_icon, repeat_label) = match playback.queue().repeat() {
            Repeat::Off => (REPEAT, "Repeat is off"),
            Repeat::All => (REPEAT, "Repeats all"),
            Repeat::One => (REPEAT_ONE, "Repeats this song"),
        };
        let repeat = playback.queue().repeat() != Repeat::Off;
        let shuffle_label = match shuffle {
            true => "Shuffle is on",
            false => "Shuffle is off",
        };
        let cover = self.cover_of_playing();

        div()
            .flex_none()
            .bg(rgb(theme::RAISED))
            .child(
                // Taller than it looks, so it is easy to hit.
                div()
                    .id("progress")
                    .h(px(8.0))
                    .w_full()
                    .cursor_pointer()
                    .on_click(cx.listener(move |library, event: &ClickEvent, window, cx| {
                        // The bar is as wide as the window.
                        let width = f32::from(window.viewport_size().width).max(1.0);
                        let part = (f32::from(event.position().x) / width).clamp(0.0, 1.0);
                        library.playback.update(cx, |playback, cx| {
                            playback.seek((duration as f32 * part) as u64, cx);
                        });
                    }))
                    .child(
                        div()
                            .h(px(2.0))
                            .w_full()
                            .bg(rgb(theme::LINE))
                            .child(div().h_full().w(relative(played)).bg(rgb(theme::ACCENT))),
                    ),
            )
            .child(
                div()
                    .h(px(50.0))
                    .px_3()
                    .pb_2()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(cover_box(cover))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(title))
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(rgb(if failed {
                                        theme::ACCENT
                                    } else {
                                        theme::MUTED
                                    }))
                                    .child(detail),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .child(control(
                                SHUFFLE,
                                shuffle_label,
                                "⇧S",
                                shuffle,
                                ToggleShuffle,
                            ))
                            .child(control(PREVIOUS, "Previous", "⇧N", true, Previous))
                            .child(control(play_icon, play_label, "Space", true, TogglePause))
                            .child(control(NEXT, "Next", "N", true, Next))
                            .child(control(
                                repeat_icon,
                                repeat_label,
                                "⇧R",
                                repeat,
                                ChangeRepeat,
                            )),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_right()
                            .text_color(rgb(theme::MUTED))
                            .child(div().child(time))
                            .child(
                                div()
                                    .id("volume")
                                    .child(volume)
                                    .tooltip(tip("Volume", "- =")),
                            ),
                    ),
            )
    }
}

/// `on` is bright and off is grey. What it does and its key show on hover.
fn control(
    icon: &'static [u8],
    label: &'static str,
    key: &'static str,
    on: bool,
    action: impl Action,
) -> Stateful<Div> {
    div()
        .id(action.name())
        .role(Role::Button)
        .aria_label(label)
        .size(px(28.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .cursor_pointer()
        .hover(|control| control.bg(rgb(theme::SELECTED)))
        .active(|control| control.bg(rgb(theme::LINE)))
        .child(svg().data(icon).size(px(14.0)).text_color(rgb(if on {
            theme::TEXT
        } else {
            theme::MUTED
        })))
        .tooltip(tip(label, key))
        .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
}
