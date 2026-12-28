//! Decoded covers: made off the UI thread, capped in bytes, and dropped from
//! the GPU as soon as they leave the cache.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use codetta_core::{CoverId, demo, lru::ByteLru};
use codetta_spotify::CoverLoader;
use gpui_kit::{Context, RenderImage, Task, Window};
use image::{Frame, RgbaImage, imageops};
use smallvec::smallvec;

use crate::{library::Library, picture::square};

pub struct Covers {
    ready: ByteLru<CoverId, Arc<RenderImage>>,
    /// Dropping a task cancels it.
    loading: HashMap<CoverId, Task<()>>,
    /// Not tried again until [`Covers::retry_failed`].
    failed: HashSet<CoverId>,
    loader: Option<CoverLoader>,
}

impl Covers {
    pub fn new(capacity: usize, loader: Option<CoverLoader>) -> Self {
        Self {
            ready: ByteLru::new(capacity),
            loading: HashMap::new(),
            failed: HashSet::new(),
            loader,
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

    pub fn retry_failed(&mut self) {
        self.failed.clear();
    }

    /// Loads these covers and cancels all others.
    pub fn want(
        &mut self,
        wanted: &[CoverId],
        size: u32,
        window: &Window,
        cx: &mut Context<Library>,
    ) {
        self.loading.retain(|id, _| wanted.contains(id));
        for &id in wanted {
            if self.loading.contains_key(&id)
                || self.failed.contains(&id)
                || self.ready.get(id).is_some()
            {
                continue;
            }
            let file = match (id, &self.loader) {
                (CoverId::Spotify(id), Some(loader)) => Some(loader.get(id)),
                (CoverId::Spotify(_), None) => continue,
                (CoverId::Demo(_), _) => None,
            };
            let task = cx.spawn_in(window, async move |library, cx| {
                let file = match file {
                    Some(file) => file.recv().await.ok(),
                    None => None,
                };
                let image = cx
                    .background_executor()
                    .spawn(async move { decode(id, file, size) })
                    .await;
                library
                    .update_in(cx, |library, window, cx| {
                        let covers = &mut library.covers;
                        covers.loading.remove(&id);
                        let Some(image) = image else {
                            covers.failed.insert(id);
                            return;
                        };
                        let bytes = (size * size * 4) as usize;
                        for old in covers.ready.insert(id, image, bytes) {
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

/// Decodes to exactly the size on screen, in the BGRA order GPUI expects.
fn decode(id: CoverId, file: Option<Vec<u8>>, size: u32) -> Option<Arc<RenderImage>> {
    let pixels = match id {
        CoverId::Demo(id) => RgbaImage::from_raw(size, size, demo::cover_bgra(id, size))?,
        CoverId::Spotify(_) => {
            let image = square(image::load_from_memory(&file?).ok()?).into_rgba8();
            let mut image = if image.dimensions() == (size, size) {
                image
            } else {
                imageops::resize(&image, size, size, imageops::FilterType::Triangle)
            };
            image.pixels_mut().for_each(|pixel| pixel.0.swap(0, 2));
            image
        }
    };
    Some(Arc::new(RenderImage::new(smallvec![Frame::new(pixels)])))
}
