//! The bar at the bottom.

use codetta_core::{Row, Track, clock, queue::Repeat};
use codetta_player::Status;
use gpui_kit::{prelude::*, *};

use crate::{
    library::{
        ChangeRepeat, FindPlaying, Library, NARROW, Next, Previous, TogglePause, TogglePlayer,
        ToggleShuffle, cover_box,
    },
    pages::Page,
    panels::tip,
    playback::{Playback, Stage},
    theme,
};

/// Below this, shuffle and repeat make way for the title.
const TINY: Pixels = px(360.0);

// Drawn on a 16 by 16 grid. Only the shape counts: the color comes from us.
const PREVIOUS: &[u8] = include_bytes!("../icons/previous.svg");
const NEXT: &[u8] = include_bytes!("../icons/next.svg");
const PLAY: &[u8] = include_bytes!("../icons/play.svg");
const PAUSE: &[u8] = include_bytes!("../icons/pause.svg");
const SHUFFLE: &[u8] = include_bytes!("../icons/shuffle.svg");
const REPEAT: &[u8] = include_bytes!("../icons/repeat.svg");
const REPEAT_ONE: &[u8] = include_bytes!("../icons/repeat-one.svg");

impl Library {
    pub fn player_bar(&mut self, width: Pixels, cx: &mut Context<Self>) -> Div {
        let playback = self.playback.read(cx);
        let (title, artist) = match &playback.track {
            Some(track) => (track.title.clone(), track.artist.clone()),
            None if self.rows.iter().any(|row| matches!(row, Row::Track(_))) => (
                "Nothing playing".into(),
                "Press Enter on a song, or double-click it".into(),
            ),
            None => ("Nothing playing".into(), String::new()),
        };
        let duration = playback.track.as_ref().map_or(0, |track| track.duration_ms);
        let position = playback.position();
        let played = position as f32 / duration.max(1) as f32;
        let failed = playback.message.is_some();
        let detail = match (&playback.message, &playback.stage) {
            (Some(message), _) => message.clone(),
            (None, Stage::Starting) => "Starting Soloist…".into(),
            _ => artist.clone(),
        };
        let time = match (duration, playback.status) {
            (0, _) => String::new(),
            (_, Status::Buffering) => "Loading…".into(),
            _ => format!("{} / {}", clock(position), clock(duration)),
        };
        let volume = format!("vol {}", playback.volume);
        let buttons = controls(playback, px(28.0), width >= TINY, rgb(theme::MUTED));
        let is_artist = detail == artist;
        let artist_page = self.playing_artist(cx).filter(|_| is_artist);
        let detail = match artist_page {
            Some(page) => self
                .link("artist", detail, page, None, cx)
                .into_any_element(),
            None => div().truncate().child(detail).into_any_element(),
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
                    .child(
                        cover_box(cover)
                            .id("cover")
                            .role(Role::Button)
                            .aria_label("Make the player larger")
                            .cursor_pointer()
                            .tooltip(tip("Make the player larger", "⇧V"))
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(TogglePlayer), cx);
                            }),
                    )
                    .child(
                        div()
                            .id("playing")
                            .flex_1()
                            .min_w_0()
                            .cursor_pointer()
                            .tooltip(tip("Find it on this page", "C"))
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(FindPlaying), cx);
                            })
                            .child(div().truncate().child(title))
                            .child(
                                div()
                                    .flex()
                                    .text_xs()
                                    .text_color(rgb(if failed {
                                        theme::ACCENT
                                    } else {
                                        theme::MUTED
                                    }))
                                    .child(detail),
                            ),
                    )
                    .child(div().flex_none().flex().children(buttons))
                    // The line above shows how far we are, too.
                    .when(width >= NARROW, |bar| {
                        bar.child(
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
                        )
                    }),
            )
    }

    /// What plays, if it is from our queue. It can be from another device.
    pub fn playing_track<'a>(&self, cx: &'a App) -> Option<&'a Track> {
        let playback = self.playback.read(cx);
        let playing = playback.track.as_ref()?;
        let current = playback.queue().current()?;
        (current.uri == playing.uri).then_some(current)
    }

    pub fn playing_artist(&self, cx: &App) -> Option<Page> {
        let uri = &self.playing_track(cx)?.artist_uri;
        (!uri.is_empty()).then(|| Page::Artist(uri.clone()))
    }

    /// Shows a setting that has no room in the player bar.
    pub fn tell(&mut self, setting: Setting, window: &Window, cx: &mut Context<Self>) {
        let width = window.viewport_size().width;
        let playback = self.playback.read(cx);
        let (hidden_below, notice) = match setting {
            Setting::Shuffle => (TINY, shuffle_label(playback).into()),
            Setting::Repeat => (TINY, repeat_label(playback).into()),
            Setting::Volume => (NARROW, format!("Volume {}", playback.volume)),
        };
        // The tall player always shows these two.
        let shown = self.is_tall(cx) && !matches!(setting, Setting::Volume);
        if width < hidden_below && !shown {
            self.show_notice(notice, cx);
        }
    }
}

#[derive(Clone, Copy)]
pub enum Setting {
    Shuffle,
    Repeat,
    Volume,
}

fn shuffle_label(playback: &Playback) -> &'static str {
    match playback.queue().shuffle() {
        true => "Shuffle is on",
        false => "Shuffle is off",
    }
}

fn repeat_label(playback: &Playback) -> &'static str {
    match playback.queue().repeat() {
        Repeat::Off => "Repeat is off",
        Repeat::All => "Repeats all",
        Repeat::One => "Repeats this song",
    }
}

/// The buttons that every view of the player has. `off` colors a setting that
/// is not on.
pub fn controls(
    playback: &Playback,
    size: Pixels,
    settings: bool,
    off: Rgba,
) -> Vec<Stateful<Div>> {
    let (play_icon, play_label) = match playback.advancing() || playback.plays_when_ready() {
        true => (PAUSE, "Pause"),
        false => (PLAY, "Play"),
    };
    let shuffle = playback.queue().shuffle();
    let repeat = playback.queue().repeat();
    let repeat_icon = match repeat {
        Repeat::One => REPEAT_ONE,
        _ => REPEAT,
    };
    let repeats = repeat != Repeat::Off;
    let control = |icon, label, key, on: bool, action| {
        let color = if on { rgb(theme::TEXT) } else { off };
        control(size, icon, label, key, color, action)
    };
    let mut buttons = vec![
        control(PREVIOUS, "Previous", "⇧N", true, Box::new(Previous)),
        control(play_icon, play_label, "Space", true, Box::new(TogglePause)),
        control(NEXT, "Next", "N", true, Box::new(Next)),
    ];
    if settings {
        let label = shuffle_label(playback);
        let shuffle = control(SHUFFLE, label, "⇧S", shuffle, Box::new(ToggleShuffle));
        buttons.insert(0, shuffle);
        let label = repeat_label(playback);
        buttons.push(control(
            repeat_icon,
            label,
            "⇧R",
            repeats,
            Box::new(ChangeRepeat),
        ));
    }
    buttons
}

/// What it does and its key show on hover.
fn control(
    size: Pixels,
    icon: &'static [u8],
    label: &'static str,
    key: &'static str,
    color: Rgba,
    action: Box<dyn Action>,
) -> Stateful<Div> {
    div()
        .id(action.name())
        .role(Role::Button)
        .aria_label(label)
        .size(size)
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .cursor_pointer()
        .hover(|control| control.bg(rgb(theme::SELECTED)))
        .active(|control| control.bg(rgb(theme::LINE)))
        .child(svg().data(icon).size(size * 0.5).text_color(color))
        .tooltip(tip(label, key))
        .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
}
