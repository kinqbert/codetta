//! Made-up tracks and covers, so the UI can be built without an account.

use crate::{CoverId, Track};

const ADJECTIVES: [&str; 12] = [
    "Paper", "Slow", "Electric", "Hollow", "Golden", "Distant", "Velvet", "Broken", "Quiet",
    "Neon", "Winter", "Second",
];
const NOUNS: [&str; 12] = [
    "Harbor", "Signal", "Garden", "Motel", "Orbit", "Static", "Lantern", "Avenue", "Tide",
    "Mirror", "Engine", "Season",
];
const BANDS: [&str; 10] = [
    "Night Ferry",
    "Oda Lisk",
    "The Low Tides",
    "Marrow & Pine",
    "Kilo Fox",
    "Saint Static",
    "Glass Index",
    "Юна Хвиля",
    "Polar Desk",
    "Tin Atlas",
];

const URI: &str = "codetta:demo:";

/// Deterministic scramble (splitmix64), so every run shows the same library.
fn mix(n: u64) -> u64 {
    let mut z = n.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn pick<'a>(words: &[&'a str], n: u64) -> &'a str {
    words[(n % words.len() as u64) as usize]
}

/// Every track gets its own cover. That is worse than a real library, on
/// purpose: it makes the image cache work as hard as it ever will.
pub fn track(index: u32) -> Track {
    let r = mix(index as u64);
    Track {
        uri: format!("{URI}{index}"),
        title: format!("{} {}", pick(&ADJECTIVES, r), pick(&NOUNS, r >> 8)),
        artist: pick(&BANDS, r >> 16).to_owned(),
        album: format!("{} {}", pick(&NOUNS, r >> 24), 1 + (r >> 32) % 9),
        duration_ms: (110 + ((r >> 40) % 260) as u32) * 1000,
        cover: Some(CoverId::Demo(index)),
        album_uri: String::new(),
        artist_uri: String::new(),
    }
}

/// The demo track behind a URI made by [`track`].
pub fn find(uri: &str) -> Option<Track> {
    Some(track(uri.strip_prefix(URI)?.parse().ok()?))
}

pub fn library(count: u32) -> Vec<Track> {
    (0..count).map(track).collect()
}

/// A square cover as tightly packed BGRA, which is what GPUI expects.
pub fn cover_bgra(id: u32, size: u32) -> Vec<u8> {
    let r = mix(id as u64 ^ 0xC0DE);
    let byte = |shift: u32| ((r >> shift) & 0xFF) as f32;
    let from = [byte(0), byte(8), byte(16)];
    let to = [byte(24), byte(32), byte(40)];
    let (cx, cy) = (0.2 + byte(48) / 425.0, 0.2 + byte(56) / 425.0);

    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let (u, v) = (x as f32 / size as f32, y as f32 / size as f32);
            let inside = (u - cx).hypot(v - cy) < 0.26;
            let t = (u + v) / 2.0;
            let t = if inside { 1.0 - t } else { t };
            for channel in 0..3 {
                pixels.push((from[channel] + (to[channel] - from[channel]) * t) as u8);
            }
            pixels.push(255);
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_is_deterministic() {
        assert_eq!(library(50), library(50));
        assert_ne!(track(1), track(2));
        assert_eq!(find(&track(7).uri), Some(track(7)));
        assert_eq!(find("spotify:track:7"), None);
    }

    #[test]
    fn cover_is_opaque_and_full_size() {
        let cover = cover_bgra(7, 72);
        assert_eq!(cover.len(), 72 * 72 * 4);
        assert!(cover.iter().skip(3).step_by(4).all(|alpha| *alpha == 255));
    }
}
