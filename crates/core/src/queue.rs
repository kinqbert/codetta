//! What plays next. The queue is ours, and the player gets one track at a time,
//! shortly before it is needed. It can't give a track back, so if the queue
//! changes after that, we skip the track when it starts.

use std::collections::VecDeque;

use crate::Track;

#[derive(Debug, Default)]
pub struct Queue {
    past: Vec<Track>,
    current: Option<Track>,
    next: VecDeque<Entry>,
    /// Tracks the player holds and has not started yet.
    handed: Vec<Track>,
    /// The track the player last said it plays.
    reported: Option<String>,
    /// Goes up with every change to `next`.
    version: u64,
}

#[derive(Debug)]
struct Entry {
    track: Track,
    /// Added by hand, so it stays when something else starts.
    added: bool,
}

/// What the player has to do now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Play(String),
    /// Go to the next track the player holds.
    Skip,
}

impl Queue {
    pub fn current(&self) -> Option<&Track> {
        self.current.as_ref()
    }

    pub fn next(&self) -> impl Iterator<Item = &Track> {
        self.next.iter().map(|entry| &entry.track)
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    /// Plays a list from the given track on.
    pub fn start(&mut self, mut tracks: Vec<Track>, index: usize) -> Option<Step> {
        if index >= tracks.len() {
            return None;
        }
        let rest = tracks.split_off(index + 1);
        self.current = tracks.pop();
        self.past = tracks;
        self.next.retain(|entry| entry.added);
        self.next.extend(rest.into_iter().map(|track| Entry {
            track,
            added: false,
        }));
        self.version += 1;
        self.play_current()
    }

    /// Goes after the tracks added before it, and ahead of the rest of the list.
    pub fn add(&mut self, track: Track) {
        let added = self.next.iter().rposition(|entry| entry.added);
        self.insert(added.map_or(0, |last| last + 1), track);
    }

    pub fn play_next(&mut self, track: Track) {
        self.insert(0, track);
    }

    fn insert(&mut self, index: usize, track: Track) {
        self.next.insert(index, Entry { track, added: true });
        self.version += 1;
    }

    pub fn remove(&mut self, index: usize) {
        self.next.remove(index);
        self.version += 1;
    }

    /// Swaps two upcoming tracks. Returns false if one of them doesn't exist.
    pub fn swap(&mut self, a: usize, b: usize) -> bool {
        let valid = a.max(b) < self.next.len();
        if valid {
            self.next.swap(a, b);
            self.version += 1;
        }
        valid
    }

    /// Plays the upcoming track at `index`, passing over those before it.
    pub fn jump(&mut self, index: usize) -> Option<Step> {
        if index >= self.next.len() {
            return None;
        }
        let passed = self.next.drain(..index).map(|entry| entry.track);
        self.past.extend(self.current.take());
        self.past.extend(passed);
        self.version += 1;
        self.skip()
    }

    /// Goes to the next track. `None` if there is none.
    pub fn skip(&mut self) -> Option<Step> {
        let head = &self.next.front()?.track;
        if self.holds(head) {
            // We move on when the player says it did.
            return Some(Step::Skip);
        }
        self.advance();
        self.play_current()
    }

    /// Goes to the previous track. `None` if there is none.
    pub fn back(&mut self) -> Option<Step> {
        let track = self.past.pop()?;
        if let Some(track) = self.current.replace(track) {
            self.next.push_front(Entry {
                track,
                added: false,
            });
        }
        self.version += 1;
        self.play_current()
    }

    /// The track to give the player now, unless it has it already.
    pub fn hand_over(&mut self) -> Option<String> {
        let head = &self.next.front()?.track;
        // The same track twice in a row would look like it never ended.
        let repeats = self.current.as_ref().is_some_and(|now| now.uri == head.uri);
        if repeats || self.holds(head) {
            return None;
        }
        self.handed.push(head.clone());
        Some(head.uri.clone())
    }

    /// The player says this track plays now.
    pub fn started(&mut self, track: Track) -> Option<Step> {
        // It repeats itself, and may do so just before it follows a command.
        if self.reported.as_ref() == Some(&track.uri) {
            return None;
        }
        self.reported = Some(track.uri.clone());
        let is_current = |same: fn(&Track, &Track) -> bool| {
            let current = self.current.as_ref();
            current.is_some_and(|current| same(current, &track))
        };
        let find = |same: fn(&Track, &Track) -> bool| {
            self.handed.iter().position(|handed| same(handed, &track))
        };
        // Spotify may play the same song under another URI. The title tells.
        let same_uri = |a: &Track, b: &Track| a.uri == b.uri;
        let same_title = |a: &Track, b: &Track| a.title == b.title;
        if is_current(same_uri) {
            return None;
        }
        let mut held = find(same_uri);
        if held.is_none() {
            if is_current(same_title) {
                return None;
            }
            held = find(same_title);
        }

        if let Some(index) = held {
            let handed = self.handed.drain(..=index).next_back()?;
            match self.next.front() {
                Some(head) if head.track.uri == handed.uri => {
                    self.advance();
                    return None;
                }
                // The queue changed after we gave this one away.
                Some(_) => return self.skip(),
                None => {}
            }
        } else {
            // Started from another device, or by Spotify.
            self.handed.clear();
        }
        self.past.extend(self.current.replace(track));
        None
    }

    /// The player restarted, and holds nothing.
    pub fn player_lost(&mut self) {
        self.handed.clear();
        self.reported = None;
    }

    fn holds(&self, track: &Track) -> bool {
        self.handed.iter().any(|handed| handed.uri == track.uri)
    }

    fn advance(&mut self) {
        if let Some(entry) = self.next.pop_front() {
            self.past.extend(self.current.replace(entry.track));
            self.version += 1;
        }
    }

    fn play_current(&self) -> Option<Step> {
        Some(Step::Play(self.current.as_ref()?.uri.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;

    fn song(name: &str) -> Track {
        Track {
            uri: name.into(),
            title: name.into(),
            ..demo::track(0)
        }
    }

    /// Plays `a` of a list, one letter per track.
    fn playing(names: &str) -> Queue {
        let mut queue = Queue::default();
        let tracks = names.chars().map(|name| song(&name.to_string()));
        assert_eq!(queue.start(tracks.collect(), 0), play("a"));
        assert_eq!(queue.started(song("a")), None);
        queue
    }

    fn play(name: &str) -> Option<Step> {
        Some(Step::Play(name.into()))
    }

    /// The current track, then what follows.
    fn order(queue: &Queue) -> String {
        let current = queue.current().into_iter();
        let tracks = current.chain(queue.next());
        tracks.map(|track| track.uri.as_str()).collect()
    }

    #[test]
    fn hands_over_one_track_at_a_time() {
        let mut queue = playing("abc");
        assert_eq!(queue.hand_over().as_deref(), Some("b"));
        assert_eq!(queue.hand_over(), None);
        assert_eq!(queue.started(song("a")), None);
        assert_eq!(order(&queue), "abc");
        assert_eq!(queue.started(song("b")), None);
        assert_eq!(order(&queue), "bc");
        assert_eq!(queue.hand_over().as_deref(), Some("c"));
    }

    #[test]
    fn added_tracks_come_first_and_survive_a_new_list() {
        let mut queue = playing("abc");
        queue.add(song("x"));
        queue.add(song("y"));
        queue.play_next(song("z"));
        assert_eq!(order(&queue), "azxybc");
        queue.start(vec![song("k"), song("l"), song("m")], 1);
        assert_eq!(order(&queue), "lzxym");
        // Back goes to the track before it in the list.
        assert_eq!(queue.back(), play("k"));
        assert_eq!(order(&queue), "klzxym");
    }

    #[test]
    fn skips_a_track_removed_too_late() {
        let mut queue = playing("abc");
        queue.hand_over();
        queue.remove(0);
        assert_eq!(queue.hand_over().as_deref(), Some("c"));
        assert_eq!(queue.started(song("b")), Some(Step::Skip));
        assert_eq!(queue.started(song("c")), None);
        assert_eq!(order(&queue), "c");
    }

    #[test]
    fn plays_the_right_track_if_there_was_no_time_to_hand_it_over() {
        let mut queue = playing("abc");
        queue.hand_over();
        assert!(queue.swap(0, 1));
        assert!(!queue.swap(1, 2));
        assert_eq!(queue.started(song("b")), play("c"));
        assert_eq!(queue.started(song("c")), None);
        assert_eq!(order(&queue), "cb");
        // It is gone from the player, so it has to be handed over again.
        assert_eq!(queue.hand_over().as_deref(), Some("b"));
    }

    #[test]
    fn a_new_list_outlives_a_track_handed_over_before() {
        let mut queue = playing("abc");
        queue.hand_over();
        queue.start(vec![song("x"), song("y")], 0);
        // The old track is reported once more before the new one starts.
        assert_eq!(queue.started(song("a")), None);
        assert_eq!(queue.started(song("x")), None);
        assert_eq!(queue.hand_over().as_deref(), Some("y"));
        assert_eq!(queue.started(song("b")), Some(Step::Skip));
        assert_eq!(queue.started(song("y")), None);
        assert_eq!(order(&queue), "y");
    }

    #[test]
    fn skips_and_jumps() {
        let mut queue = playing("abcde");
        assert_eq!(queue.skip(), play("b"));
        queue.started(song("b"));
        queue.hand_over();
        assert_eq!(queue.skip(), Some(Step::Skip));
        queue.started(song("c"));
        assert_eq!(queue.jump(1), play("e"));
        assert_eq!(order(&queue), "e");
        assert_eq!(queue.skip(), None);
        assert_eq!(queue.back(), play("d"));
    }

    #[test]
    fn survives_other_devices_and_relinked_songs() {
        let mut queue = playing("abc");
        queue.hand_over();
        let relinked = Track {
            uri: "other".into(),
            ..song("b")
        };
        assert_eq!(queue.started(relinked), None);
        assert_eq!(order(&queue), "bc");
        assert_eq!(queue.started(song("phone")), None);
        assert_eq!(order(&queue), "phonec");
        assert_eq!(queue.hand_over().as_deref(), Some("c"));
    }
}
