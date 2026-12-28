//! The main view: a status line, a virtualized track list and the player bar.

use std::{
    cell::Cell,
    collections::HashSet,
    fs,
    ops::Range,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use codetta_core::{CoverId, Header, Row, Track, clock};
use codetta_player::soloist;
use codetta_spotify::{Change, CoverLoader, LibraryEvent, LibraryService, Remote};
use gpui_kit::{
    base::input::{Input, InputEvent, InputState},
    prelude::*,
    *,
};

use crate::{
    Options,
    bench::{Bench, mb},
    covers::Covers,
    keys, memory,
    pages::Page,
    panels::button,
    paths,
    picture::Picture,
    playback::{Playback, Stage, library_file},
    player_bar::Setting,
    theme,
};

const ROW: f32 = 44.0;
/// Spotify's small covers are 64 pixels, so this is sharp on a 2x display.
const COVER: f32 = 32.0;
/// Rows above and below the viewport whose covers load early.
const MARGIN: usize = 12;
/// Below this, there is only room for what matters most.
pub const NARROW: Pixels = px(460.0);
/// From here on, albums get a column of their own.
const WIDE: Pixels = px(760.0);
pub const SEEK_STEP: i64 = 10_000;
pub const VOLUME_STEP: i8 = 5;

actions!(
    library,
    [
        Up,
        Down,
        PageUp,
        PageDown,
        Top,
        Bottom,
        Play,
        TogglePause,
        SeekBack,
        SeekForward,
        VolumeUp,
        VolumeDown,
        ChooseSoloist,
        Terms,
        Install,
        Download,
        GetKey,
        PasteKey,
        Retry,
        LogIn,
        Sync,
        PlayAll,
        Back,
        Search,
        FocusList,
        ShowLiked,
        ShowPlaylists,
        OpenAlbum,
        OpenArtist,
        ToggleLiked,
        AddTo,
        Remove,
        RemoveFromPlaylist,
        Undo,
        Next,
        Previous,
        ShowQueue,
        AddToQueue,
        PlayNext,
        MoveUp,
        MoveDown,
        ToggleShuffle,
        ChangeRepeat,
        ShowHistory,
        ToggleKeys,
        FindPlaying,
        TogglePlayer,
        PlayPage,
        ToggleAbout
    ]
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
        KeyBinding::new("left", SeekBack, context),
        KeyBinding::new("right", SeekForward, context),
        KeyBinding::new("-", VolumeDown, context),
        KeyBinding::new("=", VolumeUp, context),
        KeyBinding::new("o", ChooseSoloist, context),
        KeyBinding::new("d", Install, context),
        KeyBinding::new("t", Terms, context),
        KeyBinding::new("g", Download, context),
        KeyBinding::new("w", GetKey, context),
        KeyBinding::new("cmd-v", PasteKey, context),
        KeyBinding::new("ctrl-v", PasteKey, context),
        KeyBinding::new("r", Retry, context),
        KeyBinding::new("l", LogIn, context),
        KeyBinding::new("shift-enter", PlayAll, context),
        KeyBinding::new("escape", Back, context),
        KeyBinding::new("backspace", Back, context),
        KeyBinding::new("/", Search, context),
        KeyBinding::new("cmd-f", Search, context),
        KeyBinding::new("ctrl-f", Search, context),
        KeyBinding::new("h", ShowLiked, context),
        KeyBinding::new("p", ShowPlaylists, context),
        KeyBinding::new("b", OpenAlbum, context),
        KeyBinding::new("i", OpenArtist, context),
        KeyBinding::new("shift-f", ToggleLiked, context),
        KeyBinding::new("a", AddTo, context),
        KeyBinding::new("x", Remove, context),
        KeyBinding::new("shift-x", RemoveFromPlaylist, context),
        KeyBinding::new("cmd-z", Undo, context),
        KeyBinding::new("ctrl-z", Undo, context),
        KeyBinding::new("n", Next, context),
        KeyBinding::new("shift-n", Previous, context),
        KeyBinding::new("q", ShowQueue, context),
        KeyBinding::new("e", AddToQueue, context),
        KeyBinding::new("shift-e", PlayNext, context),
        // With Shift, because they are easy to press by accident.
        KeyBinding::new("shift-s", ToggleShuffle, context),
        KeyBinding::new("shift-r", ChangeRepeat, context),
        KeyBinding::new("y", ShowHistory, context),
        KeyBinding::new("c", FindPlaying, context),
        KeyBinding::new("shift-v", TogglePlayer, context),
        KeyBinding::new("m", ToggleAbout, context),
        KeyBinding::new("?", ToggleKeys, context),
        KeyBinding::new("?", ToggleKeys, Some("Keys")),
        KeyBinding::new("escape", ToggleKeys, Some("Keys")),
        KeyBinding::new("backspace", ToggleKeys, Some("Keys")),
        KeyBinding::new("space", TogglePause, Some("Keys")),
        KeyBinding::new("shift-up", MoveUp, context),
        KeyBinding::new("shift-k", MoveUp, context),
        KeyBinding::new("shift-down", MoveDown, context),
        KeyBinding::new("shift-j", MoveDown, context),
        // From the search field into the results, and out of it.
        KeyBinding::new("down", FocusList, Some("Search > Input")),
        KeyBinding::new("escape", Back, Some("Search > Input")),
        KeyBinding::new("cmd-r", Sync, context),
        KeyBinding::new("ctrl-r", Sync, context),
    ]);
}

pub struct Library {
    pub page: Page,
    /// Where Back goes, and what was selected there.
    pub history: Vec<(Page, usize)>,
    pub rows: Vec<Row>,
    /// What `rows` is made of: the database's part and Spotify's part.
    pub local: Vec<Row>,
    pub remote: Vec<Row>,
    /// What stands above the rows, on pages about one thing.
    pub header: Option<Header>,
    pub picture: Entity<Picture>,
    /// The player is tall, with a large cover.
    pub tall: bool,
    pub song_picture: Entity<Picture>,
    /// Where the tall player drew its progress bar, to know what a click on it
    /// means.
    pub bar: Rc<Cell<Bounds<Pixels>>>,
    /// All of the biography is on screen, not just the start.
    pub more: bool,
    /// What we are waiting for Spotify to tell us.
    pub loading: Option<Remote>,
    pub liked: HashSet<String>,
    pub selected: usize,
    pub scroll: UniformListScrollHandle,
    pub focus: FocusHandle,
    /// The list of keys is on screen, instead of the rows.
    pub showing_keys: bool,
    pub search: Entity<InputState>,
    /// What would put back the tracks removed from playlists, the last one last.
    pub undo: Vec<Change>,
    pub notice: Option<String>,
    pub notice_timer: Option<Task<()>>,
    pub reading: Option<Task<()>>,
    pub asking: Option<Task<()>>,
    /// Asked for this playlist's tracks already.
    pub asked_outdated: bool,
    /// Play this page once it is all there.
    pub play_when_loaded: bool,
    /// Its tracks, or their details, are still on the way.
    pub incomplete: bool,
    /// The database has answered for this page.
    pub read: bool,
    /// The version of the queue on screen.
    pub queue_version: u64,
    /// How many of its tracks are under "Added by you".
    pub added_first: usize,
    /// `None` in demo mode.
    pub database: Option<PathBuf>,
    pub covers: Covers,
    pub playback: Entity<Playback>,
    /// What plays and its cover, kept so drawing doesn't search for it.
    playing_cover: (Option<String>, Option<CoverId>),
    /// `None` in demo mode, or if it could not start.
    pub service: Option<LibraryService>,
    pub account: LibraryEvent,
    pub timing: Option<Instant>,
    /// Show how much memory we use.
    stats: bool,
    bench: Option<Bench>,
}

impl Library {
    pub fn new(
        options: &Options,
        playback: Entity<Playback>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        if options.bench.is_some() {
            cx.on_next_frame(window, Self::bench_frame);
        }
        cx.observe(&playback, |this, _, cx| {
            this.find_playing_cover(cx);
            this.queue_changed(cx);
            cx.notify();
        })
        .detach();

        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search your library and Spotify"));
        cx.subscribe_in(
            &search,
            window,
            |this, search, event, window, cx| match event {
                InputEvent::Change => this.search_changed(search, cx),
                InputEvent::PressEnter { .. } => window.focus(&this.focus, cx),
                _ => {}
            },
        )
        .detach();

        let picture = cx.new(|_| Picture::new(false));
        let song_picture = cx.new(|_| Picture::new(true));
        for picture in [&picture, &song_picture] {
            cx.observe(picture, |_, _, cx| cx.notify()).detach();
        }

        let mut account = LibraryEvent::UpToDate;
        let (mut service, mut loader) = (None, None);
        if !options.demo {
            match start_service() {
                Ok(started) => service = Some(started),
                Err(reason) => account = LibraryEvent::Failed(reason),
            }
            loader = paths::cache_dir().and_then(|dir| CoverLoader::start(dir.join("covers")).ok());
            playback.update(cx, |playback, _| playback.cover_loader = loader.clone());
        }
        if let Some(service) = &service {
            let events = service.events();
            cx.spawn(async move |this, cx| {
                while let Ok(event) = events.recv().await {
                    if this.update(cx, |this, cx| this.receive(event, cx)).is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        Self {
            page: Page::Liked,
            history: Vec::new(),
            rows: if options.demo {
                let tracks = codetta_core::demo::library(options.tracks);
                tracks.into_iter().map(Row::Track).collect()
            } else {
                Vec::new()
            },
            local: Vec::new(),
            remote: Vec::new(),
            header: None,
            picture,
            tall: false,
            song_picture,
            bar: Rc::default(),
            more: false,
            loading: None,
            liked: HashSet::new(),
            search,
            undo: Vec::new(),
            notice: None,
            notice_timer: None,
            reading: None,
            asking: None,
            asked_outdated: false,
            play_when_loaded: false,
            incomplete: false,
            read: false,
            queue_version: 0,
            added_first: 0,
            database: library_file().filter(|_| !options.demo),
            playing_cover: (None, None),
            service,
            account,
            timing: options.timing,
            stats: options.stats,
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            focus,
            showing_keys: false,
            playback,
            covers: Covers::new(options.cover_mb * 1024 * 1024, loader),
            bench: options.bench.map(Bench::new),
        }
    }

    fn receive(&mut self, event: LibraryEvent, cx: &mut Context<Self>) {
        match event {
            LibraryEvent::Changed => return self.load(cx),
            LibraryEvent::Opened(remote, answer) => return self.answered(remote, answer, cx),
            LibraryEvent::Notice(notice) => return self.show_notice(notice, cx),
            LibraryEvent::Removed(undo) => {
                self.undo.push(undo);
                let notice = format!("Removed. {} puts it back", keys::name("⌘Z"));
                return self.show_notice(notice, cx);
            }
            // We are online, so covers that failed may work now.
            LibraryEvent::UpToDate => self.covers.retry_failed(),
            _ => {}
        }
        self.account = event;
        cx.notify();
    }

    /// Looks for the playing track's cover, unless we have it already.
    pub fn find_playing_cover(&mut self, cx: &App) {
        let playing = self.playback.read(cx).queue().current();
        if let Some(track) = playing.filter(|track| track.cover.is_some()) {
            self.playing_cover = (Some(track.uri.clone()), track.cover);
            return;
        }
        let uri = playing.map(|track| track.uri.as_str());
        let same = uri == self.playing_cover.0.as_deref();
        if same && self.playing_cover.1.is_some() {
            return;
        }
        let row = uri.and_then(|uri| self.rows.iter().find(|row| row.uri() == uri));
        self.playing_cover = (uri.map(str::to_owned), row.and_then(Row::cover));
    }

    pub fn cover_of_playing(&mut self) -> Option<Arc<RenderImage>> {
        self.covers.get(self.playing_cover.1?)
    }

    fn log_in(&mut self) {
        let wanted = matches!(
            self.account,
            LibraryEvent::LoggedOut | LibraryEvent::LoggingIn | LibraryEvent::Failed(_)
        );
        if let Some(service) = self.service.as_ref().filter(|_| wanted) {
            service.log_in();
        }
    }

    fn sync(&mut self) {
        let idle = matches!(
            self.account,
            LibraryEvent::UpToDate | LibraryEvent::Failed(_)
        );
        if let Some(service) = self.service.as_ref().filter(|_| idle) {
            service.sync();
        }
    }

    /// Selects a row, or the nearest one that can be selected.
    pub fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        let index = index.min(self.rows.len().saturating_sub(1));
        let after = (index..self.rows.len()).find(|&index| self.rows[index].selectable());
        let before = (0..index)
            .rev()
            .find(|&index| self.rows[index].selectable());
        // Keep going the same way, so headings don't stop the selection.
        let found = if index < self.selected {
            let here = self.rows[index].selectable().then_some(index);
            here.or(before).or(after)
        } else {
            after.or(before)
        };
        self.selected = found.unwrap_or(0);
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn page_rows(&self) -> usize {
        let height = f32::from(self.scroll.0.borrow().base_handle.bounds().size.height);
        ((height / ROW) as usize).saturating_sub(1).max(1)
    }

    /// An action handler that goes straight to playback.
    fn control<A: Action>(
        &self,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Playback, &A, &mut Context<Playback>) + 'static,
    ) -> impl Fn(&A, &mut Window, &mut App) + 'static {
        cx.listener(move |this, action: &A, _, cx| {
            this.playback
                .update(cx, |playback, cx| run(playback, action, cx));
        })
    }

    /// The same, for what the player bar may have no room to show.
    fn setting<A: Action>(
        &self,
        cx: &mut Context<Self>,
        setting: Setting,
        run: impl Fn(&mut Playback, &A, &mut Context<Playback>) + 'static,
    ) -> impl Fn(&A, &mut Window, &mut App) + 'static {
        cx.listener(move |this, action: &A, window, cx| {
            this.playback
                .update(cx, |playback, cx| run(playback, action, cx));
            this.tell(setting, window, cx);
        })
    }

    fn paste_key(&mut self, cx: &mut Context<Self>) {
        // Only when the panel asks for it, so a stray paste can't replace the key.
        let wanted = matches!(
            self.playback.read(cx).stage,
            Stage::NeedsKey | Stage::Failed(_)
        );
        let text = cx.read_from_clipboard().and_then(|item| item.text());
        if let (true, Some(key)) = (wanted, text) {
            self.playback
                .update(cx, |playback, cx| playback.use_key(key, cx));
        }
    }

    fn choose_soloist(&mut self, cx: &mut Context<Self>) {
        self.playback.update(cx, |playback, cx| {
            if playback.stage.offers_install() {
                playback.choose_binary(cx);
            }
        });
    }

    fn bench_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows.len();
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
        let near =
            visible.start.saturating_sub(MARGIN)..(visible.end + MARGIN).min(self.rows.len());
        let wanted: Vec<_> = self.rows[near]
            .iter()
            .filter_map(Row::cover)
            .chain(self.playing_cover.1)
            .collect();
        self.covers.want(&wanted, pixels, window, cx);
        let wide = window.viewport_size().width >= WIDE;
        visible.map(|index| self.row(index, wide, cx)).collect()
    }

    fn row(&mut self, index: usize, wide: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let row = &self.rows[index];
        let cover = row.cover().and_then(|id| self.covers.get(id));
        let line = div()
            .id(index)
            .h(px(ROW))
            .w_full()
            .px_3()
            .flex()
            .items_center()
            .gap_3();
        if !row.selectable() {
            let (name, depth) = match row {
                Row::Heading(name) => (name, 0),
                Row::Playlist(folder) => (&folder.name, folder.depth),
                _ => return line,
            };
            // Closer to what it is about than to what is above.
            return line
                .items_end()
                .pb_1()
                .pl(indent(depth))
                .text_xs()
                .text_color(rgb(theme::MUTED))
                .child(name.clone());
        }

        let queue = self.playback.read(cx).queue();
        let playing = queue.current();
        let playing = playing.is_some_and(|playing| playing.uri == row.uri());
        // Moved down into the list, so the heading doesn't say it.
        let added = self.page == Page::Queue
            && self
                .queue_index(index)
                .is_some_and(|index| index >= self.added_first && queue.is_added(index));
        let selected = self.selected == index;
        let muted = rgb(match selected {
            true => theme::MUTED_SELECTED,
            false => theme::MUTED,
        });
        // On the page of liked songs, only one that you just removed is marked.
        let liked = self.liked.contains(row.uri());
        let heart = match (liked, self.page == Page::Liked) {
            (true, false) => Some(("♥", rgb(theme::ACCENT))),
            (false, true) => Some(("♡", muted)),
            _ => None,
        };
        let line = line
            .map(|line| match selected {
                true => line.bg(rgb(theme::SELECTED)),
                false => line.hover(|line| line.bg(rgb(theme::HOVER))),
            })
            .on_click(cx.listener(move |library, event: &ClickEvent, window, cx| {
                window.focus(&library.focus, cx);
                library.select(index, cx);
                if event.click_count() == 2 {
                    library.activate(window, cx);
                }
            }));
        // An album's page has the cover and the name at the top.
        let on_album = matches!(self.page, Page::Album { .. });
        match row {
            Row::Track(track) => line
                .child(match on_album {
                    true => div()
                        .flex_none()
                        .w(px(COVER))
                        .text_right()
                        .text_xs()
                        .text_color(muted)
                        .child(self.number(index).to_string()),
                    false => cover_box(cover),
                })
                .child(two_lines(
                    track.title.clone(),
                    div().flex().child(self.artist_link(track, index, cx)).when(
                        !wide && !on_album && !track.album.is_empty(),
                        |detail| {
                            detail
                                .child(div().flex_none().child("\u{a0}·\u{a0}"))
                                .child(self.album_link(track, index, cx))
                        },
                    ),
                    playing,
                    muted,
                ))
                .when(wide && !on_album, |line| {
                    let album = div().flex_1().min_w_0().flex();
                    line.child(
                        album
                            .text_xs()
                            .text_color(muted)
                            .child(self.album_link(track, index, cx)),
                    )
                })
                .when(added, |line| {
                    let tag = div().text_xs().text_color(muted);
                    line.child(tag.child("added by you"))
                })
                .children(
                    heart.map(|(heart, color)| div().text_xs().text_color(color).child(heart)),
                )
                .child(
                    // Wide enough for 59:59, so the hearts line up.
                    div()
                        .min_w(px(36.0))
                        .text_right()
                        .text_xs()
                        .text_color(muted)
                        .child(clock(track.duration_ms.into())),
                ),
            Row::Album(album) => line.child(cover_box(cover)).child(two_lines(
                album.title.clone(),
                div().truncate().child(album.detail.clone()),
                false,
                muted,
            )),
            Row::Artist(artist) => line.child(round_cover(cover)).child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(artist.name.clone()),
            ),
            Row::Playlist(playlist) => line
                .pl(indent(playlist.depth))
                .child(div().truncate().child(playlist.name.clone())),
            Row::Heading(_) => line,
        }
    }

    /// The place of a track on its disc: discs have headings between them.
    fn number(&self, row: usize) -> usize {
        let above = self.rows[..row].iter().rev();
        1 + above.take_while(|row| matches!(row, Row::Track(_))).count()
    }

    fn artist_link(&self, track: &Track, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let page = (!track.artist_uri.is_empty()).then(|| Page::Artist(track.artist_uri.clone()));
        self.link_or_text("artist", &track.artist, page, row, cx)
    }

    fn album_link(&self, track: &Track, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let page = (!track.album_uri.is_empty()).then(|| Page::Album {
            uri: track.album_uri.clone(),
            name: track.album.clone(),
        });
        self.link_or_text("album", &track.album, page, row, cx)
    }

    fn link_or_text(
        &self,
        id: &'static str,
        text: &str,
        page: Option<Page>,
        row: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match page.filter(|page| *page != self.page) {
            Some(page) => self
                .link(id, text.to_owned(), page, Some(row), cx)
                .into_any_element(),
            None => div()
                .min_w_0()
                .truncate()
                .child(text.to_owned())
                .into_any_element(),
        }
    }

    /// The same places the keys go to, for the mouse. Always one row.
    fn navigation(&self, width: Pixels) -> Div {
        let page = &self.page;
        let tab = |button: Stateful<Div>, here: bool| {
            let here = here && !self.showing_keys;
            button
                .aria_selected(here)
                .when(!here, |button| button.bg(rgb(theme::BACKGROUND)))
        };
        // The keys go first: `?` lists them too.
        let key = |key: &'static str| if width < NARROW { "" } else { key };
        div()
            .flex_none()
            .px_3()
            .py_1()
            .flex()
            .gap(px(if width < NARROW { 2.0 } else { 8.0 }))
            .overflow_hidden()
            .border_b_1()
            .border_color(rgb(theme::LINE))
            .children([
                tab(
                    button("liked", "Liked", key("H"), ShowLiked),
                    page == &Page::Liked,
                ),
                tab(
                    button("playlists", "Playlists", key("P"), ShowPlaylists),
                    matches!(page, Page::Playlists | Page::Playlist(_)),
                ),
                tab(
                    button("queue", "Queue", key("Q"), ShowQueue),
                    page == &Page::Queue,
                ),
                tab(
                    button("history", "History", key("Y"), ShowHistory),
                    page == &Page::History,
                ),
                tab(
                    button("search", "Search", key("/"), Search),
                    matches!(page, Page::Search(_)),
                ),
            ])
    }

    fn search_bar(&self) -> Div {
        div()
            .key_context("Search")
            .flex_none()
            .h(px(36.0))
            .px_3()
            .flex()
            .items_center()
            .bg(rgb(theme::RAISED))
            .border_b_1()
            .border_color(rgb(theme::LINE))
            .child(div().w_full().child(Input::new(&self.search)))
    }

    fn status(&self, width: Pixels, cx: &App) -> Div {
        let name = match self.playback.read(cx).demo {
            _ if self.showing_keys => "Keys".into(),
            true => "Demo library".into(),
            false => self.page.title(),
        };
        let count = self.rows.iter().filter(|row| row.selectable()).count();
        let state = match (&self.loading, &self.account) {
            (Some(_), _) => "loading",
            (None, LibraryEvent::Syncing) => "syncing",
            _ => "",
        };
        let left = match &self.notice {
            Some(notice) => div().text_color(rgb(theme::ACCENT)).child(notice.clone()),
            None => div()
                .flex()
                .gap_2()
                .items_baseline()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .text_color(rgb(theme::TEXT))
                        .child(name),
                )
                .when(
                    !self.showing_keys && self.header.is_none() && count > 0,
                    |left| left.child(div().flex_none().child(count.to_string())),
                )
                .child(div().flex_none().child(state)),
        };
        div()
            .flex_none()
            .h(px(36.0))
            .px_3()
            .flex()
            .items_center()
            .text_xs()
            .text_color(rgb(theme::MUTED))
            .border_b_1()
            .border_color(rgb(theme::LINE))
            .gap_3()
            .when(!self.history.is_empty(), |bar| {
                bar.child(button("back", "Back", "Esc", Back).flex_none())
            })
            .child(left.flex_1().min_w_0().truncate())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_3()
                    .when(self.stats && width >= NARROW, |right| {
                        let memory = memory::used().map_or(0.0, mb);
                        right.child(format!(
                            "app {memory:.0} MB · {} covers, {:.1} MB",
                            self.covers.len(),
                            mb(self.covers.bytes() as u64)
                        ))
                    })
                    .child(button("keys", "Keys", "?", ToggleKeys)),
            )
    }
}

fn start_service() -> Result<LibraryService, String> {
    let database = library_file().ok_or("There is no home folder")?;
    if let Some(folder) = database.parent() {
        fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    }
    LibraryService::start(database).map_err(|error| error.to_string())
}

/// Room for the folders a playlist is in.
fn indent(depth: u8) -> Pixels {
    px(12.0 + 16.0 * depth as f32)
}

fn two_lines(title: String, detail: Div, accent: bool, muted: Rgba) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .truncate()
                .when(accent, |title| title.text_color(rgb(theme::ACCENT)))
                .child(title),
        )
        .child(detail.text_xs().text_color(muted))
}

pub fn cover_box(image: Option<Arc<RenderImage>>) -> Div {
    div()
        .flex_none()
        .size(px(COVER))
        .bg(rgb(theme::LINE))
        .children(image.map(|image| img(image).size_full()))
}

/// People are round, records are square.
fn round_cover(image: Option<Arc<RenderImage>>) -> Div {
    div()
        .flex_none()
        .size(px(COVER))
        .rounded_full()
        .bg(rgb(theme::LINE))
        .children(image.map(|image| img(image).size_full().rounded_full()))
}

impl Render for Library {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cover = self.header.as_ref().and_then(|header| header.cover);
        let loader = self.playback.read(cx).cover_loader.clone();
        self.picture.update(cx, |picture, cx| {
            picture.show(cover, loader.clone(), window, cx);
        });
        let tall = self.is_tall(cx);
        let cover = self.playing_track(cx).filter(|_| tall);
        let cover = cover.and_then(|track| track.cover);
        self.song_picture.update(cx, |picture, cx| {
            picture.show(cover, loader, window, cx);
        });
        let width = window.viewport_size().width;
        div()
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
                this.select(this.selected.saturating_sub(this.page_rows()), cx);
            }))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| {
                this.select(this.selected + this.page_rows(), cx);
            }))
            .on_action(cx.listener(|this, _: &Top, _, cx| this.select(0, cx)))
            .on_action(cx.listener(|this, _: &Bottom, _, cx| {
                this.select(this.rows.len(), cx);
            }))
            .on_action(cx.listener(|this, _: &Play, window, cx| this.activate(window, cx)))
            .on_action(self.control(cx, |playback, _: &TogglePause, cx| playback.toggle(cx)))
            .on_action(self.control(cx, |playback, _: &SeekBack, cx| {
                playback.seek_by(-SEEK_STEP, cx);
            }))
            .on_action(self.control(cx, |playback, _: &SeekForward, cx| {
                playback.seek_by(SEEK_STEP, cx);
            }))
            .on_action(
                self.setting(cx, Setting::Volume, |playback, _: &VolumeDown, cx| {
                    playback.change_volume(-VOLUME_STEP, cx);
                }),
            )
            .on_action(
                self.setting(cx, Setting::Volume, |playback, _: &VolumeUp, cx| {
                    playback.change_volume(VOLUME_STEP, cx);
                }),
            )
            .on_action(self.control(cx, |playback, _: &Retry, cx| {
                if matches!(playback.stage, Stage::Failed(_)) {
                    playback.start(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ChooseSoloist, _, cx| this.choose_soloist(cx)))
            .on_action(cx.listener(|this, _: &PasteKey, _, cx| this.paste_key(cx)))
            .on_action(self.control(cx, |playback, _: &Install, cx| {
                if playback.stage.offers_install() {
                    playback.install(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Download, _, cx| {
                if this.playback.read(cx).stage.offers_install() {
                    cx.open_url(soloist::DOWNLOAD_URL);
                }
            }))
            .on_action(cx.listener(|this, _: &Terms, _, cx| {
                if this.playback.read(cx).stage == Stage::NeedsBinary {
                    cx.open_url(soloist::TERMS_URL);
                }
            }))
            .on_action(cx.listener(|this, _: &GetKey, _, cx| {
                if this.playback.read(cx).stage == Stage::NeedsKey {
                    cx.open_url(soloist::API_KEY_URL);
                }
            }))
            .on_action(cx.listener(|this, _: &LogIn, _, _| this.log_in()))
            .on_action(cx.listener(|this, _: &Sync, _, _| this.sync()))
            .on_action(cx.listener(|this, _: &PlayAll, _, cx| this.play_all(cx)))
            .on_action(cx.listener(|this, _: &Back, window, cx| this.go_back(window, cx)))
            .on_action(cx.listener(|this, _: &Search, window, cx| this.show_search(window, cx)))
            .on_action(cx.listener(|this, _: &FocusList, window, cx| {
                window.focus(&this.focus, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowLiked, window, cx| this.go_home(window, cx)))
            .on_action(cx.listener(|this, _: &ShowPlaylists, window, cx| {
                this.show_playlists(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenAlbum, _, cx| this.open_album(cx)))
            .on_action(cx.listener(|this, _: &OpenArtist, _, cx| this.open_artist(cx)))
            .on_action(cx.listener(|this, _: &ToggleLiked, _, cx| this.toggle_liked(cx)))
            .on_action(cx.listener(|this, _: &AddTo, _, cx| this.add_to(cx)))
            .on_action(cx.listener(|this, _: &Remove, _, cx| this.remove(cx)))
            .on_action(cx.listener(|this, _: &RemoveFromPlaylist, _, cx| {
                this.remove_from_playlist(cx);
            }))
            .on_action(cx.listener(|this, _: &Undo, _, cx| this.undo(cx)))
            .on_action(self.control(cx, |playback, _: &Next, cx| playback.next(cx)))
            .on_action(self.control(cx, |playback, _: &Previous, cx| playback.previous(cx)))
            .on_action(
                self.setting(cx, Setting::Shuffle, |playback, _: &ToggleShuffle, cx| {
                    playback.toggle_shuffle(cx);
                }),
            )
            .on_action(
                self.setting(cx, Setting::Repeat, |playback, _: &ChangeRepeat, cx| {
                    playback.change_repeat(cx);
                }),
            )
            .on_action(cx.listener(|this, _: &ShowHistory, window, cx| {
                window.focus(&this.focus, cx);
                this.open_page(Page::History, cx);
            }))
            .on_action(cx.listener(|this, _: &FindPlaying, _, cx| this.find_playing(cx)))
            .on_action(cx.listener(|this, _: &TogglePlayer, _, cx| this.toggle_player(cx)))
            .on_action(cx.listener(|this, _: &PlayPage, _, cx| this.play_page(cx)))
            .on_action(cx.listener(|this, _: &ToggleAbout, _, cx| {
                this.more = !this.more;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleKeys, window, cx| {
                this.toggle_keys(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowQueue, window, cx| this.show_queue(window, cx)))
            .on_action(cx.listener(|this, _: &AddToQueue, _, cx| this.enqueue(false, cx)))
            .on_action(cx.listener(|this, _: &PlayNext, _, cx| this.enqueue(true, cx)))
            .on_action(cx.listener(|this, _: &MoveUp, _, cx| this.move_in_queue(true, cx)))
            .on_action(cx.listener(|this, _: &MoveDown, _, cx| this.move_in_queue(false, cx)))
            .child(self.status(width, cx))
            .when(self.database.is_some(), |page| {
                page.child(self.navigation(width))
            })
            .when(matches!(self.page, Page::Search(_)), |page| {
                page.child(self.search_bar())
            })
            .when(!self.showing_keys, |page| {
                page.children(self.header(window, cx))
            })
            .children(
                self.page
                    .hint()
                    .filter(|_| !self.showing_keys && !self.rows.is_empty())
                    .map(|hint| {
                        div()
                            .flex_none()
                            .px_3()
                            .pt_2()
                            .truncate()
                            .text_xs()
                            .text_color(rgb(theme::MUTED))
                            .child(keys::name(hint))
                    }),
            )
            .child(
                // Only here, so its single-letter keys don't reach the search field.
                div()
                    .key_context(if self.showing_keys { "Keys" } else { "Library" })
                    .track_focus(&self.focus)
                    .flex_1()
                    .min_h_0()
                    .child(if self.showing_keys {
                        self.key_list().into_any_element()
                    } else if let Some((title, text)) = self.empty_text(cx) {
                        div()
                            .size_full()
                            .px_3()
                            .pt_6()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(title)
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(theme::MUTED))
                                    .child(keys::name(text)),
                            )
                            .into_any_element()
                    } else {
                        uniform_list("rows", self.rows.len(), cx.processor(Self::rows))
                            .track_scroll(&self.scroll)
                            .size_full()
                            .into_any_element()
                    }),
            )
            .children(self.panel(cx))
            .child(match tall {
                true => self.tall_player(window, cx),
                false => self.player_bar(width, cx),
            })
    }
}

#[cfg(test)]
mod tests {
    use codetta_player::Status;
    use gpui_kit::{AppContext as _, TestAppContext};

    use super::{Library, SEEK_STEP, bind_keys};
    use crate::{Options, playback::Playback};

    #[gpui_kit::test]
    fn keys_reach_the_player(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::base::init(cx);
            bind_keys(cx);
        });
        let options = Options {
            demo: true,
            tracks: 100,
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
        cx.simulate_keystrokes("j j enter right space - - - =");
        library.read_with(cx, |library, cx| {
            let playback = library.playback.read(cx);
            let track = playback.track.as_ref().unwrap();
            assert_eq!(track.uri, library.rows[2].uri());
            assert_eq!(playback.status, Status::Paused);
            assert!(playback.position() >= SEEK_STEP as u64);
            assert_eq!(playback.volume, 90);
        });

        // The list of keys takes over: songs can't be changed behind it.
        cx.simulate_keystrokes("? j enter space");
        library.read_with(cx, |library, cx| {
            assert!(library.showing_keys);
            assert_eq!(library.selected, 2);
            assert_eq!(library.playback.read(cx).status, Status::Playing);
        });
        cx.simulate_keystrokes("space escape j");
        library.read_with(cx, |library, _| {
            assert!(!library.showing_keys);
            assert_eq!(library.selected, 3);
        });

        // Without the window, all of it goes except for the player.
        let gone = library.downgrade();
        drop(library);
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
        gone.assert_released();
        playback.update(cx, |playback, cx| {
            playback.toggle(cx);
            assert_eq!(playback.status, Status::Playing);
            playback.toggle(cx);
        });
    }
}
