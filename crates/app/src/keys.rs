//! The list of keys, which `?` shows in place of the songs.

use gpui_kit::{prelude::*, *};

use crate::{library::Library, theme};

/// Keys are written the way a Mac does. This is how they read here.
pub fn name(key: &str) -> String {
    match cfg!(target_os = "macos") {
        true => key.into(),
        false => key.replace('⌘', "Ctrl+").replace('⇧', "Shift+"),
    }
}

const GROUPS: [(&str, &[(&str, &str)]); 5] = [
    (
        "Playing",
        &[
            ("Space", "Pause or play"),
            ("N   ⇧N", "Next, previous"),
            ("←   →", "Back or forward 10 seconds"),
            ("-   =", "Volume"),
            ("⇧S", "Shuffle"),
            ("⇧R", "Repeat all, one, off"),
        ],
    ),
    (
        "The selected song",
        &[
            ("Enter", "Play from here on"),
            ("⇧Enter", "Play the whole list"),
            ("E   ⇧E", "Add to the queue, play next"),
            ("⇧F", "Like or unlike"),
            ("A", "Add to a playlist"),
            ("X", "Remove from the queue"),
            ("⇧X", "Remove from the playlist"),
            ("⌘Z", "Put it back"),
            ("⇧J   ⇧K", "Move it in the queue"),
            ("B   I", "Go to its album, artist"),
            ("M", "All about the artist"),
        ],
    ),
    (
        "Pages",
        &[
            ("H", "Liked Songs"),
            ("P", "Playlists"),
            ("Q", "Queue"),
            ("Y", "History"),
            ("/", "Search"),
            ("C", "Find the song that plays"),
            ("⇧V", "The song view, in its own window"),
            ("Esc", "Back"),
        ],
    ),
    (
        "Moving",
        &[
            ("J   K", "Down, up. Arrows work too"),
            ("PgUp   PgDn", "A page at a time"),
            ("Home   End", "First, last"),
        ],
    ),
    (
        "Codetta",
        &[
            ("⌘R", "Sync your library"),
            ("⌘W", "Close, but keep playing"),
            ("⌘Q", "Quit"),
        ],
    ),
];

impl Library {
    pub fn toggle_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.showing_keys = !self.showing_keys;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub fn key_list(&self) -> Stateful<Div> {
        div()
            .id("keys")
            .size_full()
            .overflow_y_scroll()
            .p_3()
            .flex()
            .flex_wrap()
            .items_start()
            .content_start()
            .gap_x_6()
            .gap_y_4()
            .children(GROUPS.map(|(title, keys)| {
                div()
                    .w(px(248.0))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().pb_1().child(title))
                    .children(keys.iter().map(|(key, does)| {
                        div()
                            .flex()
                            .gap_3()
                            .text_xs()
                            .child(div().w(px(76.0)).flex_none().child(name(key)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(rgb(theme::MUTED))
                                    .child(*does),
                            )
                    }))
            }))
    }
}
