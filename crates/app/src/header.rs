//! What stands above the list on an album's or artist's page.

use codetta_core::Header;
use gpui_kit::{prelude::*, *};

use crate::{
    library::{Library, NARROW, PlayPage, ToggleAbout},
    pages::Page,
    panels::{button, main_button},
    song::Sizes,
    theme,
};

/// Below this, the list needs the room more than a biography does.
const SHORT: Pixels = px(560.0);
/// Below this, a tall player leaves the list no room for a header.
const TINY: Pixels = px(300.0);

impl Library {
    pub fn header(&self, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let header = self.header.as_ref()?;
        let title = match (header.title.as_str(), &self.loading) {
            ("", None) => return None,
            ("", Some(_)) => "Loading…",
            (title, _) => title,
        };
        let space = window.viewport_size();
        // As if the window were that much shorter.
        let height = match self.is_tall(cx) {
            true => space.height - Sizes::new(space).height + px(58.0),
            false => space.height,
        };
        if self.is_tall(cx) && height < TINY {
            return None;
        }
        let small = space.width < NARROW || height < SHORT;
        let round = matches!(self.page, Page::Artist(_));
        let image = self.picture.read(cx).image();
        let artist = header.artist.clone();
        let about = !header.about.is_empty();
        let details = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .truncate()
                    .map(|title| {
                        if small {
                            title.text_lg()
                        } else {
                            title.text_2xl()
                        }
                    })
                    .child(title.to_owned()),
            )
            .child(
                div()
                    .flex()
                    .text_xs()
                    .text_color(rgb(theme::MUTED))
                    .children(artist.map(|artist| {
                        let page = Page::Artist(artist.uri);
                        self.link("by", artist.name, page, None, cx)
                            .flex_shrink_0()
                            .max_w(relative(0.7))
                            .text_color(rgb(theme::TEXT))
                    }))
                    .when(
                        header.artist.is_some() && !header.detail.is_empty(),
                        |line| line.child(div().flex_none().child("\u{a0}·\u{a0}")),
                    )
                    .child(div().min_w_0().truncate().child(header.detail.clone())),
            )
            .child(
                div()
                    .pt_1()
                    .flex()
                    .gap_2()
                    .when(self.has_tracks(), |buttons| {
                        buttons.child(main_button("play-page", "Play", "", PlayPage).px_3())
                    })
                    .when(about, |buttons| {
                        let label = if self.more { "Less" } else { "More" };
                        buttons.child(button("about", label, "M", ToggleAbout))
                    }),
            );
        Some(
            div()
                .flex_none()
                .p_3()
                .flex()
                .flex_col()
                .gap_3()
                .border_b_1()
                .border_color(rgb(theme::LINE))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_4()
                        .child(
                            div()
                                .flex_none()
                                .size(px(if small { 72.0 } else { 112.0 }))
                                .bg(rgb(theme::LINE))
                                .when(round, |image| image.rounded_full())
                                .children(image.map(|image| {
                                    img(image)
                                        .size_full()
                                        .object_fit(ObjectFit::Cover)
                                        .when(round, |image| image.rounded_full())
                                })),
                        )
                        .child(details),
                )
                .when(about && (self.more || height >= SHORT), |page| {
                    page.child(self.about(header, height))
                }),
        )
    }

    fn about(&self, header: &Header, height: Pixels) -> Stateful<Div> {
        div()
            .id("about-text")
            .max_w(px(640.0))
            .text_xs()
            .text_color(rgb(theme::MUTED))
            .map(|text| match self.more {
                // Leaves room for a row of the list and the player.
                true => text
                    .max_h((height - px(340.0)).min(height * 0.4).max(px(48.0)))
                    .overflow_y_scroll(),
                false => text.line_clamp(3).text_ellipsis(),
            })
            .child(header.about.clone())
    }

    /// Text that leads to a page. With a row, going back leads to that row.
    pub fn link(
        &self,
        id: &'static str,
        text: String,
        page: Page,
        row: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .role(Role::Link)
            .aria_label(text.clone())
            .min_w_0()
            .truncate()
            .cursor_pointer()
            .hover(|link| link.underline())
            .on_click(cx.listener(move |library, _, window, cx| {
                // The row underneath would take the click as well.
                cx.stop_propagation();
                window.focus(&library.focus, cx);
                if let Some(row) = row {
                    library.select(row, cx);
                }
                library.open_page(page.clone(), cx);
            }))
            .child(text)
    }
}
