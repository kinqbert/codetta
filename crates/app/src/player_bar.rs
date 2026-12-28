//! The bar at the bottom, and the setup panel that sits above it when Soloist
//! needs something from the user.

use codetta_player::Status;
use gpui_kit::{prelude::*, *};

use crate::{
    library::{
        ChooseSoloist, Download, GetKey, Install, Library, PasteKey, Retry, Terms, cover_box,
    },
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
        let cover = playback
            .track
            .as_ref()
            .and_then(|track| codetta_core::demo::find(&track.uri))
            .and_then(|track| self.covers.get(track.cover));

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
                            .child(div().child(format!("{state}{volume}"))),
                    ),
            )
    }

    pub fn setup_panel(&self, cx: &mut Context<Self>) -> Option<Div> {
        let playback = self.playback.read(cx);
        let choose = || button("choose", "Choose file", "O", ChooseSoloist);
        let page = || button("page", "Download page", "G", Download);

        let (title, text, buttons) = match &playback.stage {
            Stage::Ready | Stage::Starting => return None,
            Stage::NeedsBinary => (
                "1 of 3 · Get Soloist",
                "Soloist is Spotify's own player, and Codetta plays through it. You need \
                 Spotify Premium. Downloading it means you agree to Spotify's terms."
                    .into(),
                vec![
                    button("install", "Agree and download", "D", Install),
                    button("terms", "Read the terms", "T", Terms),
                    page(),
                    choose(),
                ],
            ),
            Stage::Installing => (
                "Downloading Soloist…",
                "This is about 11 MB, from Spotify's server.".into(),
                vec![],
            ),
            Stage::NeedsKey => (
                "2 of 3 · Add your API key",
                "Create a key on Spotify's site and copy it, then paste it here. \
                 It goes straight to Soloist."
                    .into(),
                vec![button("get-key", "Get a key", "A", GetKey), key_field()],
            ),
            Stage::NeedsPairing => (
                "3 of 3 · Pair with your account",
                "Open Spotify on a phone or computer on this network, start a song, \
                 and pick \"Codetta\" from its device list."
                    .into(),
                vec![],
            ),
            Stage::Expired => (
                "This Soloist build has expired",
                "Builds stop working after 90 days. Your key and pairing are kept.".into(),
                vec![
                    button("install", "Download the current one", "D", Install),
                    page(),
                    choose(),
                ],
            ),
            Stage::Failed(reason) => (
                "Soloist keeps stopping",
                reason.clone(),
                vec![
                    button("retry", "Try again", "R", Retry),
                    button("install", "Download again", "D", Install),
                    key_field(),
                    choose(),
                ],
            ),
        };
        Some(
            div()
                .flex_none()
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .bg(rgb(theme::SELECTED))
                .child(title)
                .child(div().text_xs().text_color(rgb(theme::MUTED)).child(text))
                .when(!buttons.is_empty(), |panel| {
                    panel.child(div().flex().flex_wrap().gap_2().children(buttons))
                }),
        )
    }
}

/// Looks like a field, but only takes a paste: nobody types an API key, and it
/// saves loading a text input.
fn key_field() -> Stateful<Div> {
    let key = if cfg!(target_os = "macos") {
        "⌘V"
    } else {
        "Ctrl+V"
    };
    button("key", "Paste your key here", key, PasteKey)
        .border_1()
        .border_color(rgb(theme::MUTED))
        .bg(rgb(theme::BACKGROUND))
}

fn button(id: &'static str, label: &str, key: &str, action: impl Action) -> Stateful<Div> {
    div()
        .id(id)
        .px_2()
        .py_1()
        .flex()
        .gap_2()
        .text_xs()
        .rounded_sm()
        .cursor_pointer()
        .bg(rgb(theme::LINE))
        .hover(|button| button.bg(rgb(theme::HOVER)))
        .child(label.to_owned())
        .child(div().text_color(rgb(theme::MUTED)).child(key.to_owned()))
        .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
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

fn clock(ms: u64) -> String {
    format!("{}:{:02}", ms / 60_000, ms / 1_000 % 60)
}
