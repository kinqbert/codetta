//! Control Center and the media keys on macOS.

use std::ptr::NonNull;

use async_channel::Sender;
use block2::RcBlock;
use gpui_kit::Context;
use objc2::{AnyThread, rc::Retained, runtime::AnyObject};
use objc2_app_kit::NSImage;
use objc2_core_foundation::CGSize;
use objc2_foundation::{NSData, NSMutableDictionary, NSNumber, NSString};
use objc2_media_player::{
    MPChangePlaybackPositionCommandEvent, MPMediaItemArtwork, MPMediaItemPropertyAlbumTitle,
    MPMediaItemPropertyArtist, MPMediaItemPropertyArtwork, MPMediaItemPropertyPlaybackDuration,
    MPMediaItemPropertyTitle, MPNowPlayingInfoCenter, MPNowPlayingInfoPropertyElapsedPlaybackTime,
    MPNowPlayingInfoPropertyPlaybackRate, MPNowPlayingPlaybackState, MPRemoteCommand,
    MPRemoteCommandCenter, MPRemoteCommandEvent, MPRemoteCommandHandlerStatus,
};

use super::{MediaKey, Shown};
use crate::playback::Playback;

pub struct Controls {
    /// What we last told the system. It has no way to change one value.
    info: Retained<NSMutableDictionary<NSString, AnyObject>>,
    artwork: Option<Retained<MPMediaItemArtwork>>,
}

impl Controls {
    /// Create this once: the handlers stay until the app quits.
    pub fn new(keys: Sender<MediaKey>, _: &mut Context<Playback>) -> Self {
        // SAFETY: plain getters for objects that live as long as the app.
        unsafe {
            let center = MPRemoteCommandCenter::sharedCommandCenter();
            for (command, key) in [
                (center.playCommand(), MediaKey::Play),
                (center.pauseCommand(), MediaKey::Pause),
                (center.togglePlayPauseCommand(), MediaKey::Toggle),
                (center.nextTrackCommand(), MediaKey::Next),
                (center.previousTrackCommand(), MediaKey::Previous),
            ] {
                handle(&command, keys.clone(), move |_| Some(key));
            }
            handle(&center.changePlaybackPositionCommand(), keys, |event| {
                let event = event.downcast_ref::<MPChangePlaybackPositionCommandEvent>()?;
                Some(MediaKey::SeekTo((event.positionTime() * 1000.0) as u64))
            });
        }
        Self::silent()
    }

    fn silent() -> Self {
        Self {
            info: NSMutableDictionary::new(),
            artwork: None,
        }
    }

    pub fn show(&mut self, shown: Option<&Shown>, position: u64, _jumped: bool) {
        self.info = NSMutableDictionary::new();
        let state = match shown {
            None => MPNowPlayingPlaybackState::Stopped,
            Some(shown) if shown.playing => MPNowPlayingPlaybackState::Playing,
            Some(_) => MPNowPlayingPlaybackState::Paused,
        };
        // SAFETY: the keys are constants of the framework, and every value has
        // the type that the framework documents for its key.
        unsafe {
            if let Some(shown) = shown {
                let seconds = |ms: u64| NSNumber::new_f64(ms as f64 / 1000.0);
                let rate = if shown.playing { 1.0 } else { 0.0 };
                self.set(MPMediaItemPropertyTitle, &NSString::from_str(&shown.title));
                self.set(
                    MPMediaItemPropertyArtist,
                    &NSString::from_str(&shown.artist),
                );
                self.set(
                    MPMediaItemPropertyAlbumTitle,
                    &NSString::from_str(&shown.album),
                );
                self.set(
                    MPMediaItemPropertyPlaybackDuration,
                    &seconds(shown.duration_ms),
                );
                self.set(
                    MPNowPlayingInfoPropertyElapsedPlaybackTime,
                    &seconds(position),
                );
                self.set(
                    MPNowPlayingInfoPropertyPlaybackRate,
                    &NSNumber::new_f64(rate),
                );
                if let Some(artwork) = &self.artwork {
                    self.set(MPMediaItemPropertyArtwork, artwork);
                }
            }
            self.publish();
            MPNowPlayingInfoCenter::defaultCenter().setPlaybackState(state);
        }
    }

    /// macOS counts for itself.
    pub fn set_position(&self, _: u64) {}

    /// Takes a JPEG file.
    pub fn set_cover(&mut self, file: Option<&[u8]>) {
        self.artwork = file.and_then(artwork);
        // SAFETY: as in `show`.
        unsafe {
            match &self.artwork {
                Some(artwork) => self.set(MPMediaItemPropertyArtwork, artwork),
                None => self.info.removeObjectForKey(MPMediaItemPropertyArtwork),
            }
        }
        self.publish();
    }

    fn set(&self, key: &NSString, value: &AnyObject) {
        self.info.insert(key, value);
    }

    fn publish(&self) {
        // SAFETY: the values have the right types, see `show`. The center makes
        // its own copy.
        unsafe {
            let info = (!self.info.is_empty()).then_some(&**self.info);
            MPNowPlayingInfoCenter::defaultCenter().setNowPlayingInfo(info);
        }
    }
}

fn handle(
    command: &MPRemoteCommand,
    keys: Sender<MediaKey>,
    read: impl Fn(&MPRemoteCommandEvent) -> Option<MediaKey> + 'static,
) {
    let handler = RcBlock::new(move |event: NonNull<MPRemoteCommandEvent>| {
        // SAFETY: the system passes a valid event, and we don't keep it.
        match read(unsafe { event.as_ref() }) {
            Some(key) => {
                keys.try_send(key).ok();
                MPRemoteCommandHandlerStatus::Success
            }
            None => MPRemoteCommandHandlerStatus::CommandFailed,
        }
    });
    // SAFETY: the block only sends to a channel, so any thread may call it.
    unsafe {
        command.addTargetWithHandler(&handler);
        command.setEnabled(true);
    }
}

fn artwork(file: &[u8]) -> Option<Retained<MPMediaItemArtwork>> {
    let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(file))?;
    let size: CGSize = image.size();
    let get = RcBlock::new(move |_: CGSize| NonNull::from(&*image));
    // SAFETY: the block owns the image, so the pointer it returns stays valid.
    Some(unsafe {
        MPMediaItemArtwork::initWithBoundsSize_requestHandler(
            MPMediaItemArtwork::alloc(),
            size,
            &get,
        )
    })
}

#[cfg(test)]
mod tests {
    use image::{ExtendedColorType, codecs::jpeg::JpegEncoder};

    use super::{Controls, MPMediaItemPropertyArtwork, MPMediaItemPropertyTitle};
    use super::{MPNowPlayingInfoCenter, NSString, Shown};

    #[test]
    fn tells_the_system_what_plays() {
        let mut controls = Controls::silent();
        let shown = Shown {
            uri: "spotify:track:1".into(),
            title: "Пісня".into(),
            artist: "Band".into(),
            album: "Album".into(),
            duration_ms: 200_000,
            cover: None,
            playing: false,
        };
        let mut jpeg = Vec::new();
        JpegEncoder::new(&mut jpeg)
            .encode(&[90; 8 * 8 * 3], 8, 8, ExtendedColorType::Rgb8)
            .unwrap();

        controls.show(Some(&shown), 5_000, false);
        controls.set_cover(Some(&jpeg));
        // SAFETY: reads what we just wrote.
        let info = || unsafe { MPNowPlayingInfoCenter::defaultCenter().nowPlayingInfo() };
        let saved = info().unwrap();
        let title = unsafe { saved.objectForKey(MPMediaItemPropertyTitle) }.unwrap();
        assert_eq!(
            title.downcast_ref::<NSString>().unwrap().to_string(),
            "Пісня"
        );
        assert!(unsafe { saved.objectForKey(MPMediaItemPropertyArtwork) }.is_some());

        controls.set_cover(Some(b"not an image"));
        let saved = info().unwrap();
        assert!(unsafe { saved.objectForKey(MPMediaItemPropertyArtwork) }.is_none());
        controls.show(None, 0, false);
        assert!(info().is_none_or(|info| info.is_empty()));
    }
}
