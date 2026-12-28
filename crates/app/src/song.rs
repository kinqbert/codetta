//! The player bar made taller, with a large cover on the right.

use gpui_kit::{prelude::*, *};

use crate::{
    library::{Library, TogglePlayer},
    panels::tip,
    player_bar::controls,
    theme,
};

/// Quieter than the title, but readable on the brightest backdrop.
const SOFT: u32 = 0xccc9c4;
/// From here on there is room for what comes next.
const NEXT: Pixels = px(240.0);

/// How large everything is in the tall player, for a window of some size.
pub struct Sizes {
    pub height: Pixels,
    padding: Pixels,
    cover: Pixels,
    button: Pixels,
    pub has_settings: bool,
    pub has_volume: bool,
}

impl Sizes {
    pub fn new(window: Size<Pixels>) -> Self {
        let height = (window.height * 0.28).clamp(px(150.0), px(300.0));
        let padding = (height * 0.08).clamp(px(12.0), px(20.0));
        // The progress line has its own padding.
        let cover = (height - px(8.0) - padding * 2.0).min(window.width * 0.4);
        let button = (height * 0.15).clamp(px(28.0), px(40.0));
        // What the cover leaves for the text and the buttons.
        let room = window.width - cover - padding * 3.0;
        Self {
            height,
            padding,
            cover,
            button,
            has_settings: room >= button * 5.0,
            has_volume: room >= button * 5.0 + px(90.0),
        }
    }
}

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
        let space = window.viewport_size();
        let sizes = Sizes::new(space);
        let height = sizes.height;
        let title_size = (height * 0.11).clamp(px(18.0), px(32.0));
        let small = (title_size * 0.5).clamp(px(12.0), px(16.0));
        let playback = self.playback.read(cx);
        let next = playback.queue().next().next();
        let next = next.map(|next| format!("Next: {} · {}", next.title, next.artist));
        let next = next.filter(|_| height >= NEXT);
        let buttons = controls(playback, sizes.button, sizes.has_settings, rgba(0xffffff88));
        let album = self.playing_track(cx).map(|track| track.album.clone());
        let album = album.filter(|album| !album.is_empty());
        let picture = self.song_picture.read(cx);
        let (image, backdrop) = (picture.image(), picture.backdrop());

        let details = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .justify_between()
            .child(
                self.title_and_artist(small, SOFT, cx)
                    .text_size(title_size)
                    .line_height(relative(1.3))
                    .font_weight(FontWeight::SEMIBOLD)
                    .children(album.map(|album| {
                        div()
                            .truncate()
                            .text_size(small)
                            .font_weight(FontWeight::NORMAL)
                            .text_color(rgb(SOFT))
                            .child(album)
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            // The first icon, not its button, lines up with the text.
                            .child(div().ml(-sizes.button * 0.25).flex().children(buttons))
                            .when(sizes.has_volume, |row| {
                                row.child(self.time_and_volume(SOFT, cx))
                            }),
                    )
                    .children(next.map(|next| {
                        div()
                            .truncate()
                            .text_size(small)
                            .text_color(rgb(SOFT))
                            .child(next)
                    })),
            );

        div()
            .flex_none()
            .h(height)
            .relative()
            .overflow_hidden()
            .flex()
            .flex_col()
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
            .child(self.progress_line(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .p(sizes.padding)
                    .flex()
                    .items_center()
                    .gap(sizes.padding)
                    .child(details)
                    .child(
                        div()
                            .id("cover")
                            .role(Role::Button)
                            .aria_label("Make the player smaller")
                            .flex_none()
                            .size(sizes.cover)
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
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use codetta_core::demo;
    use gpui_kit::{AppContext as _, Modifiers, TestAppContext, point, px};

    use super::Sizes;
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

        // The middle of the progress line, at the top of the player.
        let space = cx.update(|window, _| window.viewport_size());
        let top = space.height - Sizes::new(space).height;
        let middle = point(space.width / 2.0, top + px(4.0));
        cx.simulate_click(middle, Modifiers::default());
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
