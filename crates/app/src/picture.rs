//! One large image, for a page's header or the song view.

use std::sync::Arc;

use codetta_core::{CoverId, demo};
use codetta_spotify::{CoverLoader, larger_cover, largest_cover};
use gpui_kit::{Context, RenderImage, Task, Window};
use image::{DynamicImage, Frame, RgbaImage, imageops};
use smallvec::smallvec;

/// Nothing we ask for is larger, but don't count on it.
const MAX: u32 = 1280;
const DEMO: u32 = 640;
/// How much of the cover's light is left behind text.
const DIMMED: f32 = 0.32;

pub struct Picture {
    /// Also make a blurred, dark version to put behind everything.
    with_backdrop: bool,
    wanted: Option<CoverId>,
    shown: Option<Shown>,
    loading: Option<Task<()>>,
}

struct Shown {
    image: Arc<RenderImage>,
    backdrop: Option<Arc<RenderImage>>,
}

impl Picture {
    pub fn new(with_backdrop: bool) -> Self {
        Self {
            with_backdrop,
            wanted: None,
            shown: None,
            loading: None,
        }
    }

    pub fn image(&self) -> Option<Arc<RenderImage>> {
        Some(self.shown.as_ref()?.image.clone())
    }

    pub fn backdrop(&self) -> Option<Arc<RenderImage>> {
        self.shown.as_ref()?.backdrop.clone()
    }

    /// Shows this cover in the largest size there is. The old one stays until
    /// it is here. Does nothing if it is the same one.
    pub fn show(
        &mut self,
        cover: Option<CoverId>,
        loader: Option<CoverLoader>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.wanted == cover {
            return;
        }
        self.wanted = cover;
        // Dropping the old task cancels it.
        self.loading = None;
        let Some(cover) = cover else {
            return self.replace(None, window, cx);
        };
        let with_backdrop = self.with_backdrop;
        self.loading = Some(cx.spawn_in(window, async move |this, cx| {
            let file = match (cover, loader) {
                (CoverId::Spotify(id), Some(loader)) => load(id, &loader).await,
                _ => None,
            };
            let shown = cx
                .background_executor()
                .spawn(async move { decode(cover, file, with_backdrop) })
                .await;
            this.update_in(cx, |this, window, cx| this.replace(shown, window, cx))
                .ok();
        }));
    }

    fn replace(&mut self, shown: Option<Shown>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(old) = std::mem::replace(&mut self.shown, shown) {
            for image in [Some(old.image), old.backdrop].into_iter().flatten() {
                cx.drop_image(image, Some(window));
            }
        }
        cx.notify();
    }
}

/// The larger sizes are a guess, so fall back to what we know is there.
async fn load(id: [u8; 20], loader: &CoverLoader) -> Option<Vec<u8>> {
    let mut sizes = vec![largest_cover(id), larger_cover(id), id];
    sizes.dedup();
    for id in sizes {
        if let Ok(file) = loader.get(id).recv().await {
            return Some(file);
        }
    }
    None
}

/// In the BGRA order GPUI expects.
fn decode(cover: CoverId, file: Option<Vec<u8>>, with_backdrop: bool) -> Option<Shown> {
    let pixels = match cover {
        CoverId::Demo(id) => RgbaImage::from_raw(DEMO, DEMO, demo::cover_bgra(id, DEMO))?,
        CoverId::Spotify(_) => {
            let mut image = image::load_from_memory(&file?).ok()?;
            if image.width().max(image.height()) > MAX {
                image = image.thumbnail(MAX, MAX);
            }
            let mut image = square(image).into_rgba8();
            image.pixels_mut().for_each(|pixel| pixel.0.swap(0, 2));
            image
        }
    };
    let render = |pixels| Arc::new(RenderImage::new(smallvec![Frame::new(pixels)]));
    let backdrop = with_backdrop.then(|| render(blurred(&pixels)));
    Some(Shown {
        image: render(pixels),
        backdrop,
    })
}

/// The middle of an image. Photos of artists come in any shape.
pub fn square(image: DynamicImage) -> DynamicImage {
    let (width, height) = (image.width(), image.height());
    let side = width.min(height);
    match width == height {
        true => image,
        false => image.crop_imm((width - side) / 2, (height - side) / 2, side, side),
    }
}

/// Tiny, blurred and enlarged again: cheap, and nothing sharp is left.
fn blurred(cover: &RgbaImage) -> RgbaImage {
    let small = imageops::resize(cover, 32, 32, imageops::FilterType::Triangle);
    let mut small = imageops::blur(&small, 5.0);
    for pixel in small.pixels_mut() {
        for color in &mut pixel.0[..3] {
            *color = (f32::from(*color) * DIMMED) as u8;
        }
    }
    imageops::resize(&small, 256, 256, imageops::FilterType::CatmullRom)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use codetta_core::CoverId;
    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};

    use super::{blurred, decode};

    #[test]
    fn a_tall_photo_becomes_its_middle() {
        // Red, with a green square in the middle.
        let photo = RgbaImage::from_fn(40, 60, |_, y| match y {
            10..50 => Rgba([0, 255, 0, 255]),
            _ => Rgba([255, 0, 0, 255]),
        });
        let mut file = Cursor::new(Vec::new());
        let photo = DynamicImage::from(photo);
        photo.write_to(&mut file, ImageFormat::Png).unwrap();
        let shown = decode(CoverId::Spotify([0; 20]), Some(file.into_inner()), false);
        let image = shown.unwrap().image;
        let size = image.size(0);
        assert_eq!((size.width.0, size.height.0), (40, 40));
        let pixels = image.as_bytes(0).unwrap();
        assert!(pixels.chunks(4).all(|pixel| pixel == [0, 255, 0, 255]));
    }

    #[test]
    fn text_stays_readable_on_a_white_cover() {
        let white = RgbaImage::from_pixel(64, 64, Rgba([255; 4]));
        let backdrop = blurred(&white);
        assert!(
            backdrop
                .pixels()
                .all(|pixel| pixel.0[..3].iter().all(|color| *color <= 82))
        );
        assert!(backdrop.pixels().all(|pixel| pixel.0[3] == 255));
    }
}
