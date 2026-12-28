//! Decoded covers: made off the UI thread, capped in bytes, and dropped from
//! the GPU as soon as they leave the cache.

use std::{collections::HashMap, ops::Range, sync::Arc};

use codetta_core::{CoverId, Track, demo, lru::ByteLru};
use gpui_kit::{Context, RenderImage, Task, Window};
use image::{Frame, RgbaImage};
use smallvec::smallvec;

use crate::library::Library;

/// Rows above and below the viewport whose covers load early.
const MARGIN: usize = 12;

pub struct Covers {
    ready: ByteLru<CoverId, Arc<RenderImage>>,
    /// Dropping a task cancels it.
    loading: HashMap<CoverId, Task<()>>,
}

impl Covers {
    pub fn new(capacity: usize) -> Self {
        Self {
            ready: ByteLru::new(capacity),
            loading: HashMap::new(),
        }
    }

    pub fn get(&mut self, id: CoverId) -> Option<Arc<RenderImage>> {
        self.ready.get(id).cloned()
    }

    pub fn bytes(&self) -> usize {
        self.ready.bytes()
    }

    pub fn len(&self) -> usize {
        self.ready.len()
    }

    /// Loads covers around the visible rows and cancels the ones that left.
    pub fn want(
        &mut self,
        visible: Range<usize>,
        tracks: &[Track],
        size: u32,
        window: &Window,
        cx: &mut Context<Library>,
    ) {
        let start = visible.start.saturating_sub(MARGIN);
        let end = (visible.end + MARGIN).min(tracks.len());
        let wanted = &tracks[start..end];

        self.loading
            .retain(|id, _| wanted.iter().any(|track| track.cover == *id));

        for id in wanted.iter().map(|track| track.cover) {
            if self.loading.contains_key(&id) || self.ready.get(id).is_some() {
                continue;
            }
            let task = cx.spawn_in(window, async move |library, cx| {
                let image = cx
                    .background_executor()
                    .spawn(async move { decode(id, size) })
                    .await;
                library
                    .update_in(cx, |library, window, cx| {
                        let bytes = (size * size * 4) as usize;
                        library.covers.loading.remove(&id);
                        for old in library.covers.ready.insert(id, image, bytes) {
                            cx.drop_image(old, Some(window));
                        }
                        cx.notify();
                    })
                    .ok();
            });
            self.loading.insert(id, task);
        }
    }
}

/// M2 replaces this with a disk cache and a real decoder.
fn decode(id: CoverId, size: u32) -> Arc<RenderImage> {
    let pixels = RgbaImage::from_raw(size, size, demo::cover_bgra(id, size))
        .expect("cover_bgra returns size * size * 4 bytes");
    Arc::new(RenderImage::new(smallvec![Frame::new(pixels)]))
}
