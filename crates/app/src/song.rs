//! The player bar made taller, with a large cover.

use codetta_core::clock;
use gpui_kit::{prelude::*, *};

use crate::{
    library::{Library, TogglePlayer},
    panels::{button, tip},
    playback::Stage,
    player_bar::controls,
    theme,
};

/// Quieter than the title, but readable on the brightest backdrop.
const SOFT: u32 = 0xccc9c4;
/// How much of the window it takes. The rest is for the list.
const SHARE: f32 = 0.62;
/// The two lines at the top of the window.
const TOP: Pixels = px(72.0);

impl Library {
    /// Switches between the bar and the tall player.
    pub fn toggle_player(&mut self, cx: &mut Context<Self>) {
        self.tall = !self.tall;
        // The list has another height now.
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Setting up needs the room more.
    pub fn is_tall(&self, cx: &App) -> bool {
        self.tall && self.panel(cx).is_none()
    }

    pub fn tall_player(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let playback = self.playback.read(cx);
        let playing = playback.track.clone();
        let next = playback.queue().next().next();
        let next = next.map(|next| format!("Next: {} · {}", next.title, next.artist));
        let position = playback.position();
        let bottom = match (&playback.message, &playback.stage) {
            (Some(message), _) => message.clone(),
            (_, Stage::Starting) => "Starting Soloist…".into(),
            _ => next.unwrap_or_default(),
        };
        let volume = format!("vol {}", playback.volume);
        let track = self.playing_track(cx).cloned();
        let artist_page = self.playing_artist(cx);
        let picture = self.song_picture.read(cx);
        let (image, backdrop) = (picture.image(), picture.backdrop());

        // The cover takes what there is to give, and the text follows it.
        let space = window.viewport_size();
        let height = (space.height * SHARE)
            .max(px(300.0))
            .min(space.height - TOP);
        let wide = space.width > height * 1.2;
        let padding = (space.width.min(height) * 0.08).clamp(px(16.0), px(72.0));
        let side = match wide {
            true => (height - padding * 2.0).min(space.width * 0.42),
            // The rest needs this much, however small the window is.
            false => (space.width - padding * 2.0)
                .min(height * 0.5)
                .min(height - padding * 2.0 - px(if height >= DETAILS { 230.0 } else { 170.0 })),
        };
        let title_size = (side * 0.11).clamp(px(20.0), px(64.0));
        let artist_size = (title_size * 0.55).clamp(px(14.0), px(32.0));
        let small = (title_size * 0.28).clamp(px(12.0), px(18.0));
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
                    .map(|title| match wide {
                        true => title.line_clamp(2).text_ellipsis(),
                        false => title.truncate(),
                    })
                    .child(match &playing {
                        Some(track) => track.title.clone(),
                        None => "Nothing playing".into(),
                    }),
            )
            .children(playing.as_ref().map(|track| {
                let artist = track.artist.clone();
                div()
                    .max_w_full()
                    .pt(title_size * 0.2)
                    .flex()
                    .text_size(artist_size)
                    .child(match artist_page {
                        Some(page) => self
                            .link("artist", artist, page, None, cx)
                            .into_any_element(),
                        None => div().truncate().child(artist).into_any_element(),
                    })
            }))
            .when(!album.is_empty() && height >= DETAILS, |words| {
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
        let details = div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(padding * 0.35)
            .map(|details| match wide {
                true => details.flex_1().max_w(px(900.0)),
                false => details.w(side.max(px(240.0)).min(space.width - padding * 2.0)),
            })
            .child(words)
            .when(duration > 0, |details| {
                details.child(self.progress(duration, position, small))
            })
            .child(
                div()
                    .flex()
                    .gap_2()
                    .when(!wide, |row| row.justify_center())
                    .children(controls(
                        self.playback.read(cx),
                        (title_size * 0.8).clamp(px(36.0), px(56.0)),
                        true,
                        rgba(0xffffff88),
                    )),
            )
            .when(height >= DETAILS || wide, |details| {
                details.child(
                    div()
                        .flex()
                        .gap_3()
                        .text_size(small)
                        .text_color(rgb(SOFT))
                        .child(div().flex_1().min_w_0().truncate().child(bottom))
                        .child(
                            div()
                                .id("volume")
                                .flex_none()
                                .child(volume)
                                .tooltip(tip("Volume", "- =")),
                        ),
                )
            });

        div()
            .flex_none()
            .h(height)
            .relative()
            .overflow_hidden()
            .bg(rgb(theme::RAISED))
            .children(backdrop.map(|image| {
                // Its edges fade out, so keep them outside.
                img(image)
                    .absolute()
                    .top(px(-4.0))
                    .left(px(-4.0))
                    .w(space.width + px(8.0))
                    .h(height + px(8.0))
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
                    // Too small to be worth its place.
                    .when(side >= px(56.0), |page| {
                        page.child(
                            div()
                                .id("cover")
                                .role(Role::Button)
                                .aria_label("Make the player smaller")
                                .flex_none()
                                .size(side)
                                .rounded_md()
                                .bg(rgba(0xffffff14))
                                .shadow_lg()
                                .cursor_pointer()
                                .tooltip(tip("Make the player smaller", "⇧V"))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(TogglePlayer), cx);
                                })
                                .children(image.map(|image| {
                                    img(image)
                                        .size_full()
                                        .rounded_md()
                                        .object_fit(ObjectFit::Cover)
                                })),
                        )
                    })
                    .child(details),
            )
            .child(
                div()
                    .absolute()
                    .top_2()
                    .right_2()
                    .child(button("smaller", "Smaller", "", TogglePlayer).bg(rgba(0x00000040))),
            )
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

/// From here on there is room for the album and what comes next.
const DETAILS: Pixels = px(400.0);

#[cfg(test)]
mod tests {
    use codetta_core::demo;
    use gpui_kit::{AppContext as _, Modifiers, TestAppContext, px};

    use crate::{
        Options,
        library::{Library, bind_keys},
        playback::Playback,
    };

    #[gpui_kit::test]
    fn grows_and_seeks_where_you_click(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::base::init(cx);
            bind_keys(cx);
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
        let (library, cx) = cx.add_window_view({
            let playback = playback.clone();
            |window, cx| Library::new(&options, playback, window, cx)
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter space shift-v");
        cx.run_until_parked();
        let has_picture =
            |library: &Library, cx: &gpui_kit::App| library.song_picture.read(cx).image().is_some();
        library.read_with(cx, |library, cx| assert!(has_picture(library, cx)));

        // The middle of the bar, wherever that is.
        let bar = library.read_with(cx, |library, _| library.bar.get());
        assert!(bar.size.width > px(100.0));
        cx.simulate_click(bar.center(), Modifiers::default());
        cx.run_until_parked();
        let half = u64::from(demo::track(0).duration_ms) / 2;
        let position = playback.read_with(cx, |playback, _| playback.position());
        assert!(position.abs_diff(half) < 2_000);

        // The keys of the list still work, and the large cover goes away.
        cx.simulate_keystrokes("j shift-v");
        cx.run_until_parked();
        library.read_with(cx, |library, cx| {
            assert_eq!(library.selected, 1);
            assert!(!has_picture(library, cx));
        });
    }
}
