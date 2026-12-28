//! The panel above the player bar, for when we need something from the user.

use codetta_player::soloist::DEVICE_NAME;
use codetta_spotify::LibraryEvent;
use gpui_kit::{prelude::*, *};

use crate::{
    keys,
    library::{
        ChooseSoloist, Download, GetKey, Install, Library, LogIn, PasteKey, Retry, Sync, Terms,
    },
    playback::Stage,
    theme,
};

impl Library {
    /// One thing at a time: first Soloist, then the login.
    pub fn panel(&self, cx: &App) -> Option<Div> {
        self.soloist_panel(cx).or_else(|| self.account_panel())
    }

    fn account_panel(&self) -> Option<Div> {
        let (title, text, label) = match &self.account {
            LibraryEvent::LoggedOut => (
                "Log in to load your library",
                "This opens Spotify in your browser. Use the account you paired Soloist with.",
                "Log in",
            ),
            LibraryEvent::LoggingIn => (
                "Waiting for your browser…",
                "Finish logging in there. If you closed the tab, start again.",
                "Start again",
            ),
            LibraryEvent::Failed(reason) => {
                return Some(panel(
                    "Couldn't update your library",
                    reason.clone(),
                    vec![
                        main_button("sync", "Try again", "⌘R", Sync),
                        button("log-in", "Log in again", "L", LogIn),
                    ],
                ));
            }
            _ => return None,
        };
        let buttons = vec![main_button("log-in", label, "L", LogIn)];
        Some(panel(title, text.into(), buttons))
    }

    fn soloist_panel(&self, cx: &App) -> Option<Div> {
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
                    main_button("install", "Agree and download", "D", Install),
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
                vec![
                    main_button("get-key", "Get a key", "W", GetKey),
                    key_field(),
                ],
            ),
            Stage::NeedsPairing => (
                "3 of 3 · Pair with your account",
                format!(
                    "Open Spotify on a phone or computer on this network, start a song, \
                     and pick \"{DEVICE_NAME}\" from its device list."
                ),
                vec![],
            ),
            Stage::Expired => (
                "This Soloist build has expired",
                "Builds stop working after 90 days. Your key and pairing are kept.".into(),
                vec![
                    main_button("install", "Download the current one", "D", Install),
                    page(),
                    choose(),
                ],
            ),
            Stage::Failed(reason) => (
                "Soloist keeps stopping",
                reason.clone(),
                vec![
                    main_button("retry", "Try again", "R", Retry),
                    button("install", "Download again", "D", Install),
                    key_field(),
                    choose(),
                ],
            ),
        };
        Some(panel(title, text, buttons))
    }
}

fn panel(title: &str, text: String, buttons: Vec<Stateful<Div>>) -> Div {
    div()
        .flex_none()
        .p_3()
        .flex()
        .flex_col()
        .gap_2()
        .bg(rgb(theme::RAISED))
        .border_t_1()
        .border_color(rgb(theme::EDGE))
        .child(title.to_owned())
        .child(div().text_xs().text_color(rgb(theme::MUTED)).child(text))
        .when(!buttons.is_empty(), |panel| {
            panel.child(div().flex().flex_wrap().gap_2().children(buttons))
        })
}

/// Looks like a field, but only takes a paste: nobody types an API key, and it
/// saves loading a text input.
fn key_field() -> Stateful<Div> {
    button("key", "Paste your key here", "⌘V", PasteKey)
        .border_1()
        .border_color(rgb(theme::MUTED))
        .bg(rgb(theme::BACKGROUND))
}

/// The one that most people want.
pub fn main_button(id: &'static str, label: &str, key: &str, action: impl Action) -> Stateful<Div> {
    let colors = (theme::ACCENT, theme::ACCENT_HOVER, theme::BACKGROUND);
    colored_button(id, label, key, colors, action)
}

/// Tighter without a key.
pub fn button(id: &'static str, label: &str, key: &str, action: impl Action) -> Stateful<Div> {
    let colors = (theme::LINE, theme::HOVER, theme::TEXT);
    colored_button(id, label, key, colors, action)
}

/// The colors are for the button, the button under the mouse, and its text.
fn colored_button(
    id: &'static str,
    label: &str,
    key: &str,
    (color, hover, text): (u32, u32, u32),
    action: impl Action,
) -> Stateful<Div> {
    let key = keys::name(key);
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.to_owned())
        .aria_keyshortcuts(key.clone())
        .px(px(if key.is_empty() { 4.0 } else { 8.0 }))
        .py_1()
        .flex()
        .gap_2()
        .text_xs()
        .rounded_sm()
        .cursor_pointer()
        .bg(rgb(color))
        .hover(move |button| button.bg(rgb(hover)))
        .text_color(rgb(text))
        .child(label.to_owned())
        .when(!key.is_empty(), |button| {
            button.child(div().opacity(0.75).child(key))
        })
        .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
}

/// Says what something does and its key, when the mouse stays on it.
pub fn tip(
    label: &'static str,
    key: &'static str,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |_, cx| cx.new(|_| Tip(label, key)).into()
}

struct Tip(&'static str, &'static str);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .flex()
            .gap_2()
            .text_xs()
            .rounded_sm()
            .border_1()
            .border_color(rgb(theme::MUTED))
            .bg(rgb(theme::BACKGROUND))
            .text_color(rgb(theme::TEXT))
            .child(self.0)
            .child(
                div()
                    .text_color(rgb(theme::MUTED))
                    .child(keys::name(self.1)),
            )
    }
}
