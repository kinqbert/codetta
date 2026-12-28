//! The bar at the bottom.

use codetta_core::{clock, queue::Repeat};
use codetta_player::Status;
use gpui_kit::{prelude::*, *};

use crate::{
    library::{Library, cover_box},
    playback::{Playback, Stage},
    theme,
};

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
        let detail = playback.message.clone().unwrap_or(artist);
        let failed = playback.message.is_some();
        let state = state_label(playback);
        let time = match duration {
            0 => String::new(),
            _ => format!("{} / {}", clock(position), clock(duration)),
        };
        let volume = format!("vol {}", playback.volume);
        let shuffle = if playback.queue().shuffle() {
            "shuffle · "
        } else {
            ""
        };
        let repeat = match playback.queue().repeat() {
            Repeat::Off => "",
            Repeat::All => "repeat all · ",
            Repeat::One => "repeat one · ",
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
                            .text_xs()
                            .text_right()
                            .text_color(rgb(theme::MUTED))
                            .child(div().child(time))
                            .child(div().child(format!("{state}{shuffle}{repeat}{volume}"))),
                    ),
            )
    }
}

fn state_label(playback: &Playback) -> &'static str {
    match (&playback.stage, playback.status) {
        (Stage::Starting, _) => "Starting Soloist · ",
        (Stage::Ready, Status::Playing) if playback.demo => "Playing, no sound · ",
        (Stage::Ready, Status::Playing) => "Playing · ",
        (Stage::Ready, Status::Paused) => "Paused · ",
        (Stage::Ready, Status::Buffering) => "Loading · ",
        _ => "",
    }
}
