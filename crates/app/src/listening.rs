//! What outlives a run: the history of what played, and the queue.

use std::{
    path::PathBuf,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use codetta_core::{Track, store::Store};
use codetta_player::{Position, Status};
use gpui_kit::{Context, Task};

use crate::playback::Playback;

/// Anything shorter is someone skipping through. The rest is kept with its
/// length, so what counts as played can be decided later.
const WORTH_KEEPING: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 5 });
/// Changes come in groups, so wait for the last one before saving.
const SAVE_AFTER: Duration = Duration::from_secs(1);

#[derive(Default)]
pub struct Listening {
    /// `None` in demo mode.
    pub database: Option<PathBuf>,
    heard: Option<Heard>,
    /// The version of the queue that is saved, and whether it played then.
    saved: Option<(u64, bool)>,
    saving: Option<Task<()>>,
}

struct Heard {
    track: Track,
    /// Unix time.
    at: i64,
    listened: Duration,
    /// Since when it plays, if it does.
    since: Option<Instant>,
}

impl Heard {
    fn pause(&mut self) {
        self.listened += self.since.take().map_or(Duration::ZERO, |at| at.elapsed());
    }
}

impl Playback {
    /// Brings back the queue of the last run, paused.
    pub fn restore_session(&mut self, cx: &mut Context<Self>) {
        let Some(database) = self.listening.database.clone() else {
            return;
        };
        let read = cx
            .background_executor()
            .spawn(async move { Store::open_existing(&database).ok()?.session().ok()? });
        cx.spawn(async move |this, cx| {
            let Some(session) = read.await else { return };
            this.update(cx, |this, cx| this.show_session(session, cx))
                .ok();
        })
        .detach();
    }

    /// Keeps count, and saves what changed. Runs after every change here.
    pub fn note_listening(&mut self, cx: &mut Context<Self>) {
        if self.listening.database.is_none() {
            return;
        }
        let playing = self.status == Status::Playing;
        let current = self.queue().current();
        let heard = self.listening.heard.as_ref();
        if heard.is_some_and(|heard| Some(&heard.track.uri) != current.map(|now| &now.uri)) {
            self.finish_track(cx);
        }
        match &mut self.listening.heard {
            Some(heard) if playing => {
                heard.since.get_or_insert_with(Instant::now);
            }
            Some(heard) => heard.pause(),
            None if playing => {
                let now = SystemTime::now().duration_since(UNIX_EPOCH);
                self.listening.heard = self.queue().current().cloned().map(|track| Heard {
                    track,
                    at: now.map_or(0, |time| time.as_secs() as i64),
                    listened: Duration::ZERO,
                    since: Some(Instant::now()),
                });
            }
            None => {}
        }

        let state = (self.queue().version(), self.advancing());
        if self.listening.saved.replace(state) != Some(state) {
            self.listening.saving = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SAVE_AFTER).await;
                let work = this.update(cx, |this, _| this.save_session());
                if let Ok(Some(work)) = work {
                    cx.background_executor().spawn(async move { work() }).await;
                }
            }));
        }
    }

    /// The current track ended, or starts again.
    pub fn finish_track(&mut self, cx: &mut Context<Self>) {
        if let Some(work) = self.save_play() {
            cx.background_executor()
                .spawn(async move { work() })
                .detach();
        }
    }

    /// Saves everything before the app goes away.
    pub fn save_now(&mut self) {
        if let Some(work) = self.save_play() {
            work();
        }
        if let Some(work) = self.save_session() {
            work();
        }
    }

    fn save_play(&mut self) -> Option<impl FnOnce() + Send + use<>> {
        let mut heard = self.listening.heard.take()?;
        heard.pause();
        let database = self.listening.database.clone()?;
        (heard.listened >= WORTH_KEEPING).then_some(move || {
            let listened = heard.listened.as_millis() as u64;
            let saved = Store::open_existing(&database)
                .and_then(|mut store| store.add_play(&heard.track, heard.at, listened));
            if let Err(error) = saved {
                eprintln!("could not save the history: {error}");
            }
        })
    }

    fn save_session(&self) -> Option<impl FnOnce() + Send + use<>> {
        let database = self.listening.database.clone()?;
        // Nothing yet: the old session may still be loading.
        if self.queue().version() == 0 {
            return None;
        }
        let session = self.queue().save(self.position());
        Some(move || {
            let saved =
                Store::open_existing(&database).and_then(|mut store| store.save_session(&session));
            if let Err(error) = saved {
                eprintln!("could not save the queue: {error}");
            }
        })
    }
}

/// A position that doesn't move.
pub fn paused_at(ms: u64) -> Position {
    Position::now(ms, 0.0)
}
