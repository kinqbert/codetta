//! The main view: a virtualized track list, a status line and a player bar.

use std::{ops::Range, time::Duration};

use codetta_core::Track;
use gpui_kit::{prelude::*, *};

use crate::{
    Options,
    bench::{Bench, mb},
    covers::Covers,
    memory, theme,
};

const ROW: f32 = 44.0;
const COVER: f32 = 34.0;

actions!(
    library,
    [Up, Down, PageUp, PageDown, Top, Bottom, Play, TogglePause]
);

pub fn bind_keys(cx: &mut App) {
    let context = Some("Library");
    cx.bind_keys([
        KeyBinding::new("up", Up, context),
        KeyBinding::new("k", Up, context),
        KeyBinding::new("down", Down, context),
        KeyBinding::new("j", Down, context),
        KeyBinding::new("pageup", PageUp, context),
        KeyBinding::new("pagedown", PageDown, context),
        KeyBinding::new("home", Top, context),
        KeyBinding::new("end", Bottom, context),
        KeyBinding::new("enter", Play, context),
        KeyBinding::new("space", TogglePause, context),
    ]);
}

pub struct Library {
    tracks: Vec<Track>,
    selected: usize,
    playing: Option<usize>,
    paused: bool,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    pub covers: Covers,
    bench: Option<Bench>,
}

impl Library {
    pub fn new(options: &Options, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        if options.bench.is_some() {
            cx.on_next_frame(window, Self::bench_frame);
        }
        Self {
            tracks: codetta_core::demo::library(options.tracks),
            selected: 0,
            playing: None,
            paused: false,
            scroll: UniformListScrollHandle::new(),
            focus,
            covers: Covers::new(options.cover_mb * 1024 * 1024),
            bench: options.bench.map(Bench::new),
        }
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = index.min(self.tracks.len().saturating_sub(1));
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn page(&self) -> usize {
        let height = f32::from(self.scroll.0.borrow().base_handle.bounds().size.height);
        ((height / ROW) as usize).saturating_sub(1).max(1)
    }

    fn play(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.tracks.len() {
            self.playing = Some(index);
            self.paused = false;
            cx.notify();
        }
    }

    fn bench_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.tracks.len();
        let Some(bench) = &mut self.bench else { return };
        bench.frame(&self.covers);

        if bench.finished() {
            // Let memory settle, then report.
            cx.spawn(async move |library, cx| {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                library
                    .update(cx, |library, cx| {
                        if let Some(bench) = &mut library.bench {
                            bench.report();
                        }
                        cx.quit();
                    })
                    .ok();
            })
            .detach();
            return;
        }

        let handle = self.scroll.0.borrow().base_handle.clone();
        let bottom = f32::from(handle.max_offset().y).abs();
        handle.set_offset(point(px(0.0), px(-bottom * bench.position(rows))));
        cx.notify();
        cx.on_next_frame(window, Self::bench_frame);
    }

    fn rows(
        &mut self,
        visible: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let pixels = (COVER * window.scale_factor()).ceil() as u32;
        self.covers
            .want(visible.clone(), &self.tracks, pixels, window, cx);
        visible.map(|index| self.row(index, cx)).collect()
    }

    fn row(&mut self, index: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let cover = self.covers.get(self.tracks[index].cover);
        let track = &self.tracks[index];
        let playing = self.playing == Some(index);

        div()
            .id(index)
            .h(px(ROW))
            .w_full()
            .px_3()
            .flex()
            .items_center()
            .gap_3()
            .hover(|row| row.bg(rgb(theme::HOVER)))
            .when(self.selected == index, |row| row.bg(rgb(theme::SELECTED)))
            .on_click(cx.listener(move |library, event: &ClickEvent, _, cx| {
                library.select(index, cx);
                if event.click_count() == 2 {
                    library.play(index, cx);
                }
            }))
            .child(cover_box(cover))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .when(playing, |title| title.text_color(rgb(theme::ACCENT)))
                            .child(track.title.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(rgb(theme::MUTED))
                            .child(format!("{} · {}", track.artist, track.album)),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(theme::MUTED))
                    .child(track.length()),
            )
    }

    fn status(&self) -> Div {
        let memory = memory::used().map_or("n/a".into(), |m| format!("{:.0} MB", mb(m)));
        div()
            .flex_none()
            .h(px(28.0))
            .px_3()
            .flex()
            .items_center()
            .justify_between()
            .text_xs()
            .text_color(rgb(theme::MUTED))
            .border_b_1()
            .border_color(rgb(theme::LINE))
            .child(format!("Demo library · {} tracks", self.tracks.len()))
            .child(format!(
                "app {memory} · {} covers, {:.1} MB",
                self.covers.len(),
                mb(self.covers.bytes() as u64)
            ))
    }

    fn player(&mut self) -> Div {
        let cover = self
            .playing
            .and_then(|index| self.covers.get(self.tracks[index].cover));
        let (title, detail) = match self.playing.map(|index| &self.tracks[index]) {
            Some(track) => (track.title.clone(), track.artist.clone()),
            None => ("Nothing playing".into(), "Enter or double-click".into()),
        };
        let state = match (self.playing, self.paused) {
            (None, _) => "",
            (_, true) => "Paused",
            (_, false) => "Playing (demo, no sound)",
        };
        div()
            .flex_none()
            .h(px(56.0))
            .px_3()
            .flex()
            .items_center()
            .gap_3()
            .bg(rgb(theme::RAISED))
            .border_t_1()
            .border_color(rgb(theme::LINE))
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
                            .text_color(rgb(theme::MUTED))
                            .child(detail),
                    ),
            )
            .child(div().text_xs().text_color(rgb(theme::MUTED)).child(state))
    }
}

fn cover_box(image: Option<std::sync::Arc<RenderImage>>) -> Div {
    div()
        .flex_none()
        .size(px(COVER))
        .bg(rgb(theme::LINE))
        .children(image.map(|image| img(image).size_full()))
}

impl Render for Library {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context("Library")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::BACKGROUND))
            .text_color(rgb(theme::TEXT))
            .text_sm()
            .on_action(cx.listener(|this, _: &Up, _, cx| {
                this.select(this.selected.saturating_sub(1), cx);
            }))
            .on_action(cx.listener(|this, _: &Down, _, cx| {
                this.select(this.selected + 1, cx);
            }))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| {
                this.select(this.selected.saturating_sub(this.page()), cx);
            }))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| {
                this.select(this.selected + this.page(), cx);
            }))
            .on_action(cx.listener(|this, _: &Top, _, cx| this.select(0, cx)))
            .on_action(cx.listener(|this, _: &Bottom, _, cx| {
                this.select(this.tracks.len(), cx);
            }))
            .on_action(cx.listener(|this, _: &Play, _, cx| this.play(this.selected, cx)))
            .on_action(cx.listener(|this, _: &TogglePause, _, cx| {
                this.paused = !this.paused;
                cx.notify();
            }))
            .child(self.status())
            .child(
                uniform_list("tracks", self.tracks.len(), cx.processor(Self::rows))
                    .track_scroll(&self.scroll)
                    .flex_1()
                    .min_h_0(),
            )
            .child(self.player())
    }
}
