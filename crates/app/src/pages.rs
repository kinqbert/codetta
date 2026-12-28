//! What the list shows, and moving between pages.

use std::{collections::HashSet, time::Duration};

use codetta_core::{Header, Playlist, Row, Track, queue::Queue, store::Store};
use codetta_spotify::{Answer, Change, LibraryEvent, Remote};
use gpui_kit::{base::input::InputState, *};

use crate::{keys, library::Library};

/// Wait for a pause in typing before asking Spotify. Local results don't wait.
const SEARCH_DELAY: Duration = Duration::from_millis(300);
const NOTICE_TIME: Duration = Duration::from_secs(4);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Page {
    Liked,
    Playlists,
    /// The list of playlists again, to pick one for this track.
    AddTo(Track),
    Playlist(Playlist),
    Album {
        uri: String,
        name: String,
    },
    /// Its name comes with the answer: tracks only have all artists in one text.
    Artist(String),
    Search(String),
    Queue,
    /// What played, by day.
    History,
}

impl Page {
    pub fn title(&self) -> String {
        match self {
            Page::Liked => "Liked Songs".into(),
            Page::Playlists => "Playlists".into(),
            Page::AddTo(track) => format!("Add \u{201c}{}\u{201d} to…", track.title),
            Page::Playlist(playlist) => playlist.name.clone(),
            Page::Album { .. } => "Album".into(),
            Page::Artist(_) => "Artist".into(),
            Page::Search(_) => "Search".into(),
            Page::Queue => "Queue".into(),
            Page::History => "History".into(),
        }
    }

    /// What we can say about it before Spotify answers.
    fn header(&self) -> Option<Header> {
        let title = match self {
            Page::Album { name, .. } => name.clone(),
            Page::Artist(_) => String::new(),
            _ => return None,
        };
        Some(Header {
            title,
            ..Default::default()
        })
    }

    /// What to do here, for keys that only matter on this page.
    pub fn hint(&self) -> Option<&'static str> {
        match self {
            Page::Queue => Some("Enter plays now  ·  ⇧J ⇧K move  ·  X removes"),
            Page::AddTo(_) => Some("Enter adds the song  ·  Esc goes back"),
            _ => None,
        }
    }

    /// What Spotify has to answer before the page is complete.
    fn remote(&self) -> Option<Remote> {
        match self {
            Page::Album { uri, .. } => Some(Remote::Album(uri.clone())),
            Page::Artist(uri) => Some(Remote::Artist(uri.clone())),
            Page::Search(query) if !query.trim().is_empty() => Some(Remote::Search(query.clone())),
            _ => None,
        }
    }
}

/// What the database knows about a page.
pub struct Local {
    rows: Vec<Row>,
    liked: HashSet<String>,
    /// A playlist whose tracks were not saved yet, or changed since.
    outdated: bool,
    /// Some of its tracks can't be shown yet.
    incomplete: bool,
}

fn read(store: &Store, page: &Page) -> Option<Local> {
    let tracks = |tracks: Vec<Track>| tracks.into_iter().map(Row::Track).collect();
    let rows = match page {
        Page::Liked => tracks(store.liked_tracks().ok()?),
        Page::Playlists | Page::AddTo(_) => {
            let picking = matches!(page, Page::AddTo(_));
            let mut playlists = store.playlists().ok()?;
            playlists.retain(|playlist| !picking || playlist.editable);
            playlists.into_iter().map(Row::Playlist).collect()
        }
        Page::Playlist(playlist) => tracks(store.playlist_tracks(&playlist.uri).ok()?),
        Page::Search(query) => tracks(store.search(query).ok()?),
        Page::History => {
            let mut rows = Vec::new();
            let mut last = String::new();
            for (day, track) in store.recent_plays().ok()? {
                if day != last {
                    rows.push(Row::Heading(day.clone()));
                    last = day;
                }
                rows.push(Row::Track(track));
            }
            rows
        }
        Page::Album { .. } | Page::Artist(_) | Page::Queue => Vec::new(),
    };
    let outdated = match page {
        Page::Playlist(playlist) => store.outdated_playlists().ok()?.contains(&playlist.uri),
        _ => false,
    };
    let incomplete = matches!(page, Page::Playlist(_)) && !store.without_details().ok()?.is_empty();
    Some(Local {
        rows,
        incomplete: incomplete || outdated,
        liked: store.liked_uris().ok()?,
        outdated,
    })
}

impl Library {
    pub fn open_page(&mut self, page: Page, cx: &mut Context<Self>) {
        self.showing_keys = false;
        // The demo only has the one page.
        if page == self.page || self.database.is_none() {
            return;
        }
        let left = std::mem::replace(&mut self.page, page);
        self.history.push((left, self.selected));
        self.enter_page(0, cx);
    }

    /// Liked Songs is home: nothing is behind it.
    pub fn go_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.history.truncate(1);
        self.go_back(window, cx);
    }

    /// Always one step from home, however we got here.
    pub fn show_playlists(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.showing_keys = false;
        if self.page == Page::Playlists || self.database.is_none() {
            return;
        }
        // The search field may have the focus, and it is about to go away.
        window.focus(&self.focus, cx);
        if self.history.is_empty() {
            self.history.push((Page::Liked, self.selected));
        }
        self.history.truncate(1);
        self.page = Page::Playlists;
        self.enter_page(0, cx);
    }

    pub fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.showing_keys = false;
        cx.notify();
        let Some((page, selected)) = self.history.pop() else {
            return;
        };
        window.focus(&self.focus, cx);
        if let Page::Search(query) = &page {
            let query = query.clone();
            self.search
                .update(cx, |search, cx| search.set_value(query, window, cx));
        }
        self.page = page;
        self.enter_page(selected, cx);
    }

    fn enter_page(&mut self, selected: usize, cx: &mut Context<Self>) {
        self.selected = selected;
        self.local = Vec::new();
        self.remote = Vec::new();
        self.rows = Vec::new();
        self.header = self.page.header();
        self.more = false;
        self.asked_outdated = false;
        self.play_when_loaded = false;
        self.incomplete = false;
        self.read = false;
        self.ask_spotify(Duration::ZERO, cx);
        self.load(cx);
    }

    fn ask_spotify(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.loading = self.page.remote().filter(|_| self.service.is_some());
        let Some(remote) = self.loading.clone() else {
            self.asking = None;
            return;
        };
        // Replacing the task drops a question that is no longer interesting.
        self.asking = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, |this, _| {
                if let Some(service) = &this.service {
                    service.open(remote);
                }
            })
            .ok();
        }));
    }

    pub fn answered(
        &mut self,
        remote: Remote,
        answer: Result<Answer, String>,
        cx: &mut Context<Self>,
    ) {
        if self.loading.as_ref() != Some(&remote) {
            return;
        }
        if !matches!(&answer, Ok(answer) if answer.partial) {
            self.loading = None;
        }
        match answer {
            Ok(answer) => {
                self.header = answer.header.or(self.header.take());
                self.remote = answer.rows;
            }
            // Whatever came before this stays.
            Err(reason) => self.show_notice(format!("Spotify didn't answer: {reason}"), cx),
        }
        self.combine(cx);
        cx.notify();
    }

    pub fn show_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.database.is_none() {
            return;
        }
        if !matches!(self.page, Page::Search(_)) {
            self.search
                .update(cx, |search, cx| search.set_value("", window, cx));
            self.open_page(Page::Search(String::new()), cx);
        }
        let focus = self.search.focus_handle(cx);
        window.focus(&focus, cx);
    }

    pub fn search_changed(&mut self, search: &Entity<InputState>, cx: &mut Context<Self>) {
        let text = search.read(cx).value().to_string();
        let Page::Search(query) = &mut self.page else {
            return;
        };
        if *query == text {
            return;
        }
        *query = text;
        self.selected = 0;
        self.remote = Vec::new();
        self.load(cx);
        self.ask_spotify(SEARCH_DELAY, cx);
    }

    /// Reads the current page from the database, off the UI thread.
    pub fn load(&mut self, cx: &mut Context<Self>) {
        let Some(database) = self.database.clone() else {
            return;
        };
        let page = self.page.clone();
        let read = cx.background_executor().spawn({
            let page = page.clone();
            async move { read(&Store::open_existing(&database).ok()?, &page) }
        });
        self.reading = Some(cx.spawn(async move |this, cx| {
            if let Some(local) = read.await {
                this.update(cx, |this, cx| {
                    if this.page == page {
                        this.show(local, cx);
                    }
                })
                .ok();
            }
        }));
    }

    fn show(&mut self, local: Local, cx: &mut Context<Self>) {
        self.local = match self.page {
            Page::Queue => self.queued(cx),
            _ => local.rows,
        };
        self.incomplete = local.incomplete;
        self.read = true;
        self.liked = local.liked;
        if let (true, false, Page::Playlist(playlist), Some(service)) = (
            local.outdated,
            self.asked_outdated,
            &self.page,
            &self.service,
        ) {
            self.asked_outdated = true;
            service.sync_playlist(playlist.uri.clone());
        }
        self.combine(cx);
        if !self.rows.is_empty()
            && let Some(started) = self.timing.take()
        {
            let count = self.rows.len();
            println!("{count} tracks after {} ms", started.elapsed().as_millis());
        }
        cx.notify();
    }

    /// Puts local and remote rows together, and keeps the same row selected.
    fn combine(&mut self, cx: &mut Context<Self>) {
        let mut rows = self.local.clone();
        if !self.remote.is_empty() {
            let known: HashSet<_> = self.local.iter().map(Row::uri).collect();
            let mut remote = self.remote.clone();
            remote.retain(|row| matches!(row, Row::Heading(_)) || !known.contains(row.uri()));
            if matches!(self.page, Page::Search(_)) && !remote.is_empty() {
                if !rows.is_empty() {
                    rows.insert(0, Row::Heading("In your library".into()));
                }
                rows.push(Row::Heading("On Spotify".into()));
            }
            rows.append(&mut remote);
        }
        // At the top, stay at the top, so new songs come into view.
        let first = rows.iter().position(Row::selectable).unwrap_or(0);
        let old = self.rows.get(self.selected).filter(|_| self.selected > 0);
        self.selected = match old {
            // The same place first: a playlist can have a track twice.
            Some(old) if rows.get(self.selected).map(Row::uri) == Some(old.uri()) => self.selected,
            Some(old) => rows
                .iter()
                .position(|row| row.selectable() && row.uri() == old.uri())
                .unwrap_or(first),
            // Just opened, and `selected` is where we were last time. Wait for
            // the rest of the page before giving up on it.
            None if self.loading.is_some() => self.selected.max(first),
            None => self.selected.min(rows.len().saturating_sub(1)).max(first),
        };
        // Also when the row to go back to only came with this answer.
        if self.selected >= self.rows.len() && self.selected < rows.len() {
            self.scroll
                .scroll_to_item(self.selected, ScrollStrategy::Center);
        }
        self.rows = rows;
        self.find_playing_cover(cx);
        // The first part of an album or artist has all the songs.
        let loaded = self.loading.is_none() || !self.remote.is_empty();
        if self.play_when_loaded && !self.incomplete && loaded {
            self.play_when_loaded = false;
            self.play_page(cx);
        }
    }

    /// What to say instead of an empty list, and what to do about it.
    pub fn empty_text(&self, cx: &App) -> Option<(String, &'static str)> {
        if !self.rows.is_empty() || !self.read {
            return None;
        }
        let syncing = self.account == LibraryEvent::Syncing;
        let (title, text) = match &self.page {
            Page::Search(query) if query.trim().is_empty() => (
                "Find a song, album or artist",
                "Your own songs come first, then the rest of Spotify.",
            ),
            _ if self.loading.is_some() => ("Asking Spotify…", ""),
            Page::Search(query) => {
                let title = format!("Nothing found for \u{201c}{}\u{201d}", query.trim());
                return Some((title, "Check the spelling, or try fewer words."));
            }
            Page::Liked if self.panel(cx).is_some() => (
                "Your Liked Songs will be here",
                "First finish the step below.",
            ),
            Page::Liked | Page::Playlists if syncing => ("Loading your library…", ""),
            Page::Liked => ("No Liked Songs yet", "Press ⇧F on any song to like it."),
            Page::Playlists => (
                "No playlists yet",
                "Playlists that you make or follow in Spotify show up here.",
            ),
            Page::AddTo(_) => (
                "None of your playlists can be changed",
                "Make a playlist in Spotify, then sync with ⌘R.",
            ),
            Page::Playlist(_) if self.incomplete => ("Loading this playlist…", ""),
            Page::Playlist(_) => (
                "This playlist is empty",
                "Press A on a song to add it to a playlist.",
            ),
            Page::Album { .. } | Page::Artist(_) => (
                "Spotify sent nothing for this page",
                "Press Esc to go back, then try again.",
            ),
            Page::Queue => (
                "Nothing is next",
                "Press E on a song to add it, or Enter to play a list from there.",
            ),
            Page::History => (
                "Nothing played yet",
                "Songs show up here once you have heard 30 seconds of them.",
            ),
        };
        Some((title.into(), text))
    }

    /// Enter, or a double click.
    pub fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(self.selected).cloned() else {
            return;
        };
        match (row, &self.page) {
            (Row::Playlist(playlist), Page::AddTo(track)) => {
                let change = Change::Add {
                    playlist: playlist.uri,
                    track: track.uri.clone(),
                    position: None,
                };
                self.change(change);
                self.go_back(window, cx);
            }
            (Row::Playlist(playlist), _) if !playlist.folder => {
                self.open_page(Page::Playlist(playlist), cx);
            }
            (Row::Album(album), _) => {
                let (uri, name) = (album.uri, album.title);
                self.open_page(Page::Album { uri, name }, cx);
            }
            (Row::Artist(artist), _) => self.open_page(Page::Artist(artist.uri), cx),
            (Row::Track(_), Page::Queue) => {
                if let Some(index) = self.queue_index(self.selected) {
                    self.playback
                        .update(cx, |playback, cx| playback.jump(index, cx));
                }
            }
            // The other results are not a list anyone wants to hear.
            (Row::Track(track), Page::Search(_) | Page::History) => {
                self.playback
                    .update(cx, |playback, cx| playback.play(vec![track], 0, cx));
            }
            (Row::Track(_), _) => self.play_from(self.selected, cx),
            _ => {}
        }
    }

    /// Plays the tracks on this page, from the given row on.
    fn play_from(&mut self, row: usize, cx: &mut Context<Self>) {
        let mut tracks = Vec::new();
        let mut index = 0;
        for (at, row_here) in self.rows.iter().enumerate() {
            if at == row {
                index = tracks.len();
            }
            if let Row::Track(track) = row_here {
                tracks.push(track.clone());
            }
        }
        self.playback
            .update(cx, |playback, cx| playback.play(tracks, index, cx));
    }

    pub fn has_tracks(&self) -> bool {
        self.rows.iter().any(|row| matches!(row, Row::Track(_)))
    }

    /// Plays all of this page, from a random track if shuffled.
    pub fn play_page(&mut self, cx: &mut Context<Self>) {
        let tracks = self.rows.iter().filter_map(|row| match row {
            Row::Track(track) => Some(track.clone()),
            _ => None,
        });
        let tracks = tracks.collect();
        self.playback
            .update(cx, |playback, cx| playback.play_all(tracks, cx));
    }

    /// Plays the selected playlist or album, or else the page we are on.
    pub fn play_all(&mut self, cx: &mut Context<Self>) {
        let page = match (self.rows.get(self.selected).cloned(), &self.page) {
            (_, Page::AddTo(_)) => return,
            (Some(Row::Playlist(playlist)), _) if !playlist.folder => Page::Playlist(playlist),
            (Some(Row::Album(album)), _) => Page::Album {
                uri: album.uri,
                name: album.title,
            },
            (Some(Row::Artist(artist)), _) => Page::Artist(artist.uri),
            (_, Page::Queue | Page::Search(_) | Page::Playlists | Page::History) => return,
            _ => return self.play_page(cx),
        };
        self.open_page(page, cx);
        self.play_when_loaded = true;
    }

    // The queue

    pub fn show_queue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.open_page(Page::Queue, cx);
    }

    fn queued(&mut self, cx: &App) -> Vec<Row> {
        let queue = self.playback.read(cx).queue();
        self.queue_version = queue.version();
        self.added_first = queue.added_first();
        let mut rows: Vec<_> = queue.next().cloned().map(Row::Track).collect();
        if self.added_first < rows.len() {
            rows.insert(self.added_first, Row::Heading("Next in the list".into()));
        }
        if self.added_first > 0 {
            rows.insert(0, Row::Heading("Added by you".into()));
        }
        rows
    }

    /// The place in the queue of a row on its page. Headings don't have one.
    pub fn queue_index(&self, row: usize) -> Option<usize> {
        let added = self.added_first;
        match added {
            0 => row.checked_sub(1),
            _ if row <= added => row.checked_sub(1),
            // The second heading comes after the tracks added by hand.
            _ => row.checked_sub(2).filter(|index| *index >= added),
        }
    }

    fn queue_row(&self, index: usize) -> usize {
        let second = self.added_first > 0 && index >= self.added_first;
        index + 1 + usize::from(second)
    }

    /// Keeps the queue page current. Cheap when nothing changed, because this
    /// runs whenever the player does anything.
    pub fn queue_changed(&mut self, cx: &mut Context<Self>) {
        let version = self.playback.read(cx).queue().version();
        if self.page == Page::Queue && self.queue_version != version {
            self.local = self.queued(cx);
            self.combine(cx);
        }
    }

    pub fn enqueue(&mut self, next: bool, cx: &mut Context<Self>) {
        let Some(track) = self.selected_track().cloned() else {
            return;
        };
        let notice = match next {
            true => format!("Next: {}", track.title),
            false => format!("Added to queue: {}", track.title),
        };
        self.playback.update(cx, |playback, cx| {
            let add = |queue: &mut Queue| match next {
                true => queue.play_next(track),
                false => queue.add(track),
            };
            playback.edit_queue(add, cx);
        });
        self.show_notice(notice, cx);
    }

    pub fn move_in_queue(&mut self, up: bool, cx: &mut Context<Self>) {
        if self.page != Page::Queue || self.rows.is_empty() {
            return;
        }
        let from = self.queue_index(self.selected);
        let to = from.and_then(|from| match up {
            true => from.checked_sub(1),
            false => Some(from + 1),
        });
        if let (Some(from), Some(to)) = (from, to) {
            self.edit_queue(cx, |queue| if queue.swap(from, to) { to } else { from });
        }
    }

    pub fn remove(&mut self, cx: &mut Context<Self>) {
        match self.page {
            // This changes the real playlist, so one stray key is not enough.
            Page::Playlist(_) => {
                let notice = format!("{} removes it from the playlist", keys::name("⇧X"));
                self.show_notice(notice, cx);
            }
            Page::Queue if !self.rows.is_empty() => {
                if let Some(index) = self.queue_index(self.selected) {
                    self.edit_queue(cx, |queue| {
                        queue.remove(index);
                        index
                    });
                }
            }
            _ => {}
        }
    }

    /// Changes the queue while it is on screen. `edit` returns which of its
    /// tracks to select.
    fn edit_queue(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Queue) -> usize) {
        let mut selected = 0;
        self.playback.update(cx, |playback, cx| {
            playback.edit_queue(|queue| selected = edit(queue), cx);
        });
        // Before `queue_changed` runs, which would look for the old selection.
        self.local = self.queued(cx);
        self.rows = self.local.clone();
        self.select(self.queue_row(selected), cx);
    }

    /// Selects the song that plays, if it is on this page.
    pub fn find_playing(&mut self, cx: &mut Context<Self>) {
        self.showing_keys = false;
        let playing = self.playback.read(cx).queue().current();
        let row = playing.and_then(|playing| {
            let mut rows = self.rows.iter();
            rows.position(|row| row.selectable() && row.uri() == playing.uri)
        });
        match row {
            Some(row) => {
                self.select(row, cx);
                self.scroll.scroll_to_item(row, ScrollStrategy::Center);
            }
            None => self.show_notice("The song that plays isn't on this page".into(), cx),
        }
    }

    pub fn open_album(&mut self, cx: &mut Context<Self>) {
        if let Some(track) = self
            .selected_track()
            .filter(|track| !track.album_uri.is_empty())
        {
            let (uri, name) = (track.album_uri.clone(), track.album.clone());
            self.open_page(Page::Album { uri, name }, cx);
        }
    }

    pub fn open_artist(&mut self, cx: &mut Context<Self>) {
        if let Some(track) = self
            .selected_track()
            .filter(|track| !track.artist_uri.is_empty())
        {
            self.open_page(Page::Artist(track.artist_uri.clone()), cx);
        }
    }

    pub fn toggle_liked(&mut self, cx: &mut Context<Self>) {
        let Some(track) = self.selected_track().cloned() else {
            return;
        };
        if self.service.is_none() {
            return;
        }
        // Shown at once. If Spotify refuses, the next read puts it back.
        let change = if self.liked.remove(&track.uri) {
            Change::Unlike(track)
        } else {
            self.liked.insert(track.uri.clone());
            Change::Like(track)
        };
        self.change(change);
        cx.notify();
    }

    pub fn add_to(&mut self, cx: &mut Context<Self>) {
        if let Some(track) = self.selected_track().cloned() {
            self.open_page(Page::AddTo(track), cx);
        }
    }

    pub fn remove_from_playlist(&mut self, cx: &mut Context<Self>) {
        let (Page::Playlist(playlist), Some(track)) = (&self.page, self.selected_track()) else {
            return;
        };
        if !playlist.editable || self.service.is_none() {
            return self.show_notice("You can't change this playlist".into(), cx);
        }
        let change = Change::Remove {
            playlist: playlist.uri.clone(),
            track: track.uri.clone(),
            position: self.selected,
        };
        self.change(change);
        self.rows.remove(self.selected);
        self.select(self.selected, cx);
    }

    /// Puts back the last track removed from a playlist.
    pub fn undo(&mut self, cx: &mut Context<Self>) {
        let notice = match self.undo.pop() {
            Some(change) => {
                self.change(change);
                "Putting it back…"
            }
            None => "Nothing to undo",
        };
        self.show_notice(notice.into(), cx);
    }

    fn change(&self, change: Change) {
        if let Some(service) = &self.service {
            service.change(change);
        }
    }

    fn selected_track(&self) -> Option<&Track> {
        match self.rows.get(self.selected)? {
            Row::Track(track) => Some(track),
            _ => None,
        }
    }

    pub fn show_notice(&mut self, notice: String, cx: &mut Context<Self>) {
        self.notice = Some(notice);
        self.notice_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NOTICE_TIME).await;
            this.update(cx, |this, cx| {
                this.notice = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use std::{env, fs, process};

    use codetta_core::{
        Artist, Header, Playlist, Row, Track, demo, store::Store, sync::ListedPlaylist,
    };
    use codetta_spotify::{Answer, Change, Remote};
    use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext, base};

    use super::Page;
    use crate::{
        Options,
        library::{Library, bind_keys},
        playback::Playback,
    };

    fn song(index: u32, title: &str) -> Track {
        Track {
            title: title.into(),
            album_uri: format!("spotify:album:{index}"),
            artist_uri: format!("spotify:artist:{index}"),
            cover: None,
            ..demo::track(index)
        }
    }

    /// Two liked songs, and a playlist of three in a folder.
    fn open<'a>(
        name: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Library>, &'a mut VisualTestContext) {
        let folder = env::temp_dir().join(format!("codetta-{name}-{}", process::id()));
        fs::create_dir_all(&folder).unwrap();
        let database = folder.join("library.db");
        let mut store = Store::open(&database).unwrap();
        let songs = [song(1, "Harbour"), song(2, "Hollow"), song(3, "Meadow")];
        store.save_tracks(&songs).unwrap();
        store.set_liked(&songs[0], Some(2)).unwrap();
        store.set_liked(&songs[1], Some(1)).unwrap();
        let entry = |uri: &str, folder, depth, editable| ListedPlaylist {
            playlist: Playlist {
                uri: uri.into(),
                name: uri.into(),
                folder,
                depth,
                editable,
            },
            revision: "1".into(),
        };
        store
            .replace_playlists(&[
                entry("folder", true, 0, false),
                entry("mine", false, 1, true),
                entry("theirs", false, 0, false),
            ])
            .unwrap();
        let uris = songs.map(|song| song.uri);
        store.replace_playlist_tracks("mine", &uris).unwrap();

        cx.update(|cx| {
            base::init(cx);
            bind_keys(cx);
        });
        let options = Options {
            demo: true,
            tracks: 0,
            cover_mb: 1,
            bench: None,
            empty: false,
            stats: false,
            timing: None,
        };
        let playback = cx.new(|cx| Playback::new(true, cx));
        let (library, cx) =
            cx.add_window_view(|window, cx| Library::new(&options, playback, window, cx));
        library.update(cx, |library, cx| {
            library.database = Some(database);
            library.load(cx);
        });
        cx.run_until_parked();
        (library, cx)
    }

    fn answer_with(rows: Vec<Row>) -> Answer {
        Answer {
            rows,
            ..Default::default()
        }
    }

    fn titles(library: &Entity<Library>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.run_until_parked();
        library.read_with(cx, |library, _| {
            let title = |row: &Row| match row {
                Row::Track(track) => track.title.clone(),
                Row::Playlist(playlist) => playlist.name.clone(),
                Row::Album(album) => album.title.clone(),
                Row::Artist(artist) => artist.name.clone(),
                Row::Heading(name) => format!("# {name}"),
            };
            library.rows.iter().map(title).collect()
        })
    }

    #[gpui_kit::test]
    fn goes_into_a_playlist_and_back(cx: &mut TestAppContext) {
        let (library, cx) = open("playlists", cx);
        assert_eq!(titles(&library, cx), ["Harbour", "Hollow"]);
        cx.simulate_keystrokes("j p");
        assert_eq!(titles(&library, cx), ["folder", "mine", "theirs"]);
        // The folder is not selectable, so this opens the first playlist.
        cx.simulate_keystrokes("enter");
        assert_eq!(titles(&library, cx), ["Harbour", "Hollow", "Meadow"]);
        cx.simulate_keystrokes("escape escape");
        assert_eq!(titles(&library, cx), ["Harbour", "Hollow"]);
        library.read_with(cx, |library, _| assert_eq!(library.selected, 1));
    }

    #[gpui_kit::test]
    fn liked_songs_is_home(cx: &mut TestAppContext) {
        let (library, cx) = open("home", cx);
        cx.simulate_keystrokes("j p h p h p");
        assert_eq!(titles(&library, cx), ["folder", "mine", "theirs"]);
        cx.simulate_keystrokes("escape");
        library.read_with(cx, |library, _| {
            assert_eq!(library.page, Page::Liked);
            assert_eq!(library.selected, 1);
            assert!(library.history.is_empty());
        });
        // Leaving the search field with the mouse gives the keys back.
        for leave in [Library::go_home, Library::show_playlists] {
            cx.simulate_keystrokes("/");
            library.update_in(cx, leave);
            cx.run_until_parked();
            cx.simulate_keystrokes("p");
            library.read_with(cx, |library, _| {
                assert_eq!(library.page, Page::Playlists);
                assert_eq!(library.history.len(), 1);
            });
        }
    }

    #[gpui_kit::test]
    fn searches_while_typing(cx: &mut TestAppContext) {
        let (library, cx) = open("search", cx);
        cx.simulate_keystrokes("/");
        cx.run_until_parked();
        // These letters are all shortcuts in the list.
        cx.simulate_input("h");
        assert_eq!(titles(&library, cx), ["Harbour", "Hollow"]);
        cx.simulate_input("o");
        assert_eq!(titles(&library, cx), ["Hollow"]);

        // Spotify answers with one we have and one we don't.
        library.update(cx, |library, cx| {
            let answer = |text: &str| Remote::Search(text.into());
            library.loading = Some(answer("ho"));
            library.answered(
                answer("h"),
                Ok(answer_with(vec![Row::Heading("late".into())])),
                cx,
            );
            let rows = vec![
                Row::Track(song(2, "Hollow")),
                Row::Track(song(9, "Horizon")),
            ];
            library.answered(answer("ho"), Ok(answer_with(rows)), cx);
        });
        let expected = ["# In your library", "Hollow", "# On Spotify", "Horizon"];
        assert_eq!(titles(&library, cx), expected);

        // Into the results, over the heading, to that album and back.
        cx.simulate_keystrokes("down j b");
        cx.run_until_parked();
        library.read_with(cx, |library, _| {
            let uri = "spotify:album:9".to_owned();
            assert!(matches!(&library.page, Page::Album { uri: album, .. } if *album == uri));
        });
        cx.simulate_keystrokes("escape");
        assert_eq!(titles(&library, cx), ["Hollow"]);
        cx.simulate_keystrokes("/ escape");
        assert_eq!(titles(&library, cx), ["Harbour", "Hollow"]);
    }

    #[gpui_kit::test]
    fn returns_to_the_same_place_on_a_remote_page(cx: &mut TestAppContext) {
        let (library, cx) = open("remote", cx);
        cx.simulate_keystrokes("i");
        cx.run_until_parked();
        let answer = |library: &mut Library, cx: &mut gpui_kit::Context<Library>| {
            let remote = Remote::Artist("spotify:artist:1".into());
            library.loading = Some(remote.clone());
            // The database answers first, with nothing.
            library.load(cx);
            let mut rows = vec![Row::Heading("Popular".into())];
            rows.extend((10..15).map(|index| Row::Track(song(index, "Song"))));
            library.answered(remote, Ok(answer_with(rows)), cx);
        };
        library.update(cx, answer);
        cx.simulate_keystrokes("j j j b");
        cx.run_until_parked();
        library.update_in(cx, |library, window, cx| {
            library.go_back(window, cx);
            answer(library, cx);
        });
        cx.run_until_parked();
        library.read_with(cx, |library, _| assert_eq!(library.selected, 4));
    }

    #[gpui_kit::test]
    fn plays_an_album_before_all_of_its_page_is_there(cx: &mut TestAppContext) {
        let (library, cx) = open("album", cx);
        cx.simulate_keystrokes("b");
        cx.run_until_parked();
        let title = |library: &Library| library.header.as_ref().unwrap().title.clone();
        let name = song(1, "").album;
        library.read_with(cx, |library, _| assert_eq!(title(library), name));

        let remote = Remote::Album("spotify:album:1".into());
        let songs = vec![Row::Track(song(10, "One")), Row::Track(song(11, "Two"))];
        let more = Row::Artist(Artist {
            uri: "spotify:artist:7".into(),
            name: "Someone".into(),
            cover: None,
        });
        library.update(cx, |library, cx| {
            library.loading = Some(remote.clone());
            library.play_when_loaded = true;
            let first = Answer {
                header: Some(Header {
                    title: "Album".into(),
                    ..Default::default()
                }),
                rows: songs.clone(),
                partial: true,
            };
            library.answered(remote.clone(), Ok(first), cx);
            assert!(library.loading.is_some());
            let playing = library.playback.read(cx).queue().current();
            assert_eq!(playing.unwrap().title, "One");

            let rows = [songs, vec![Row::Heading("More".into()), more]].concat();
            library.answered(remote, Ok(answer_with(rows)), cx);
            assert!(library.loading.is_none());
            assert_eq!(title(library), "Album");
        });
        assert_eq!(titles(&library, cx), ["One", "Two", "# More", "Someone"]);
        // On to the artist.
        cx.simulate_keystrokes("end enter");
        library.read_with(cx, |library, _| {
            assert_eq!(library.page, Page::Artist("spotify:artist:7".into()));
        });
        library.update(cx, |library, cx| {
            library
                .playback
                .update(cx, |playback, cx| playback.toggle(cx));
        });
    }

    #[gpui_kit::test]
    fn plays_a_list_and_edits_the_queue(cx: &mut TestAppContext) {
        let (library, cx) = open("queue", cx);
        let current = |cx: &mut VisualTestContext| {
            library.read_with(cx, |library, cx| {
                let current = library.playback.read(cx).queue().current();
                current.unwrap().title.clone()
            })
        };
        // The whole playlist, from outside it.
        cx.simulate_keystrokes("p");
        cx.run_until_parked();
        cx.simulate_keystrokes("shift-enter");
        cx.run_until_parked();
        assert_eq!(current(cx), "Harbour");
        cx.simulate_keystrokes("q");
        const LIST: &str = "# Next in the list";
        const ADDED: &str = "# Added by you";
        assert_eq!(titles(&library, cx), [LIST, "Hollow", "Meadow"]);

        cx.simulate_keystrokes("shift-j");
        assert_eq!(titles(&library, cx), [LIST, "Meadow", "Hollow"]);
        library.read_with(cx, |library, _| assert_eq!(library.selected, 2));
        cx.simulate_keystrokes("shift-j shift-e");
        let all = [ADDED, "Hollow", LIST, "Meadow", "Hollow"];
        assert_eq!(titles(&library, cx), all);
        // Into the list and back, over the heading.
        cx.simulate_keystrokes("home shift-j");
        assert_eq!(titles(&library, cx), [LIST, "Meadow", "Hollow", "Hollow"]);
        library.read_with(cx, |library, _| assert_eq!(library.selected, 2));
        cx.simulate_keystrokes("shift-k");
        assert_eq!(titles(&library, cx), all);
        library.read_with(cx, |library, _| assert_eq!(library.selected, 1));
        cx.simulate_keystrokes("x");
        assert_eq!(titles(&library, cx), [LIST, "Meadow", "Hollow"]);
        cx.simulate_keystrokes("end enter");
        assert_eq!(titles(&library, cx), [""; 0]);
        library.read_with(cx, |library, cx| {
            assert_eq!(library.empty_text(cx).unwrap().0, "Nothing is next");
        });
        assert_eq!(current(cx), "Hollow");
        cx.simulate_keystrokes("shift-n");
        cx.run_until_parked();
        assert_eq!(current(cx), "Meadow");
        cx.simulate_keystrokes("n");
        cx.run_until_parked();
        assert_eq!(current(cx), "Hollow");
        cx.simulate_keystrokes("h");
        cx.run_until_parked();
        cx.simulate_keystrokes("home c");
        library.read_with(cx, |library, _| assert_eq!(library.selected, 1));
        library.update(cx, |library, cx| {
            library
                .playback
                .update(cx, |playback, cx| playback.toggle(cx));
        });
    }

    #[gpui_kit::test]
    fn one_stray_key_does_not_change_a_playlist(cx: &mut TestAppContext) {
        let (library, cx) = open("removing", cx);
        let notice = |cx: &mut VisualTestContext| {
            library.read_with(cx, |library, _| library.notice.clone().unwrap())
        };
        cx.simulate_keystrokes("p");
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        assert_eq!(titles(&library, cx).len(), 3);
        cx.simulate_keystrokes("x");
        assert_eq!(titles(&library, cx).len(), 3);
        assert!(notice(cx).ends_with("removes it from the playlist"));

        library.update(cx, |library, _| {
            library.undo.push(Change::Add {
                playlist: "mine".into(),
                track: "gone".into(),
                position: Some(1),
            });
        });
        cx.simulate_keystrokes("cmd-z");
        assert_eq!(notice(cx), "Putting it back…");
        cx.simulate_keystrokes("cmd-z");
        assert_eq!(notice(cx), "Nothing to undo");
    }

    #[gpui_kit::test]
    fn offers_only_playlists_that_can_change(cx: &mut TestAppContext) {
        let (library, cx) = open("adding", cx);
        cx.simulate_keystrokes("a");
        assert_eq!(titles(&library, cx), ["mine"]);
        cx.simulate_keystrokes("enter");
        assert_eq!(titles(&library, cx), ["Harbour", "Hollow"]);
    }
}
