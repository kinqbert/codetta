//! What plays next. The queue is ours, and the player gets one track at a time,
//! shortly before it is needed. It can't give a track back, so if the queue
//! changes after that, we skip the track when it starts.

use std::{
    collections::VecDeque,
    hash::{BuildHasher, Hasher, RandomState},
};

use crate::Track;

#[derive(Debug, Default)]
pub struct Queue {
    past: Vec<Entry>,
    current: Option<Entry>,
    next: VecDeque<Entry>,
    /// Tracks the player holds and has not started yet.
    handed: Vec<Track>,
    /// The track the player last said it plays.
    reported: Option<String>,
    shuffle: bool,
    repeat: Repeat,
    /// Goes up with every change to anything above that is worth saving.
    version: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    track: Track,
    /// Where it is in the list that plays, whatever the order now. `None` for
    /// tracks added by hand, which stay when another list starts.
    place: Option<usize>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

/// The queue as it is saved between runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Session {
    /// Past, current and upcoming tracks, each with its place in the list.
    pub tracks: Vec<(Track, Option<usize>)>,
    pub current: Option<usize>,
    pub position_ms: u64,
    pub shuffle: bool,
    pub repeat: Repeat,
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
        self.current.as_ref().map(|entry| &entry.track)
    }

    pub fn next(&self) -> impl Iterator<Item = &Track> {
        self.next.iter().map(|entry| &entry.track)
    }

    /// Whether an upcoming track was added by hand, and is not from the list.
    pub fn is_added(&self, index: usize) -> bool {
        let entry = self.next.get(index);
        entry.is_some_and(|entry| entry.place.is_none())
    }

    /// How many tracks added by hand come before the first one of the list.
    pub fn added_first(&self) -> usize {
        let from_list = self.next.iter().position(|entry| entry.place.is_some());
        from_list.unwrap_or(self.next.len())
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn shuffle(&self) -> bool {
        self.shuffle
    }

    pub fn repeat(&self) -> Repeat {
        self.repeat
    }

    /// Whether anything follows the current track.
    pub fn goes_on(&self) -> bool {
        !self.next.is_empty() || self.repeat != Repeat::Off
    }

    /// Plays a list from the given track on. If shuffled, all of the list
    /// follows, and otherwise what is after that track.
    pub fn start(&mut self, tracks: Vec<Track>, index: usize) -> Option<Step> {
        if index >= tracks.len() {
            return None;
        }
        let mut list: Vec<_> = tracks
            .into_iter()
            .enumerate()
            .map(|(place, track)| Entry {
                track,
                place: Some(place),
            })
            .collect();
        self.next.retain(|entry| entry.place.is_none());
        if self.shuffle {
            self.current = Some(list.swap_remove(index));
            self.past.clear();
            shuffle(&mut list);
            self.next.extend(list);
        } else {
            self.next.extend(list.split_off(index + 1));
            self.current = list.pop();
            self.past = list;
        }
        self.version += 1;
        self.play_current()
    }

    /// Plays a whole list, from a random track if shuffled.
    pub fn start_all(&mut self, tracks: Vec<Track>) -> Option<Step> {
        let first = match self.shuffle && !tracks.is_empty() {
            true => random(0) as usize % tracks.len(),
            false => 0,
        };
        self.start(tracks, first)
    }

    /// Turning it off brings back the order of the list, from the current track
    /// on. What was skipped over by then comes last.
    pub fn set_shuffle(&mut self, on: bool) {
        self.shuffle = on;
        self.version += 1;
        let (mut list, added): (Vec<_>, Vec<_>) =
            self.next.drain(..).partition(|entry| entry.place.is_some());
        if on {
            shuffle(&mut list);
        } else {
            let here = self.current.as_ref().and_then(|entry| entry.place);
            list.sort_by_key(|entry| (entry.place < here, entry.place));
        }
        self.next.extend(added);
        self.next.extend(list);
    }

    pub fn set_repeat(&mut self, repeat: Repeat) {
        self.repeat = repeat;
        self.version += 1;
    }

    /// Goes after the tracks added before it, and ahead of the rest of the list.
    pub fn add(&mut self, track: Track) {
        let added = self.next.iter().rposition(|entry| entry.place.is_none());
        self.insert(added.map_or(0, |last| last + 1), track);
    }

    pub fn play_next(&mut self, track: Track) {
        self.insert(0, track);
    }

    fn insert(&mut self, index: usize, track: Track) {
        self.next.insert(index, Entry { track, place: None });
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
        self.past.extend(self.current.take());
        self.past.extend(self.next.drain(..index));
        self.version += 1;
        self.skip()
    }

    /// Goes to the next track. `None` if there is none.
    pub fn skip(&mut self) -> Option<Step> {
        self.start_over();
        let head = &self.next.front()?.track;
        // While it repeats a track, the player may not leave it by itself.
        if self.holds(head) && self.repeat != Repeat::One {
            // We move on when the player says it did.
            return Some(Step::Skip);
        }
        self.advance();
        self.play_current()
    }

    /// Goes to the previous track. `None` if there is none.
    pub fn back(&mut self) -> Option<Step> {
        let entry = self.past.pop()?;
        if let Some(entry) = self.current.replace(entry) {
            self.next.push_front(entry);
        }
        self.version += 1;
        self.play_current()
    }

    /// Whether the player should play the current track again when it ends.
    pub fn repeats_current(&mut self) -> bool {
        self.start_over();
        self.repeat == Repeat::One || self.current.is_some() && self.head_is_current()
    }

    /// The track to give the player now, unless it has it already.
    pub fn hand_over(&mut self) -> Option<String> {
        if self.repeats_current() {
            return None;
        }
        let head = &self.next.front()?.track;
        if self.holds(head) {
            return None;
        }
        self.handed.push(head.clone());
        Some(head.uri.clone())
    }

    /// The player played the current track again, as we asked it to.
    pub fn replayed(&mut self) {
        if self.repeat != Repeat::One && self.head_is_current() {
            self.advance();
        }
    }

    /// The player says this track plays now.
    pub fn started(&mut self, track: Track) -> Option<Step> {
        // It repeats itself, and may do so just before it follows a command.
        if self.reported.as_ref() == Some(&track.uri) {
            return None;
        }
        self.reported = Some(track.uri.clone());
        let is_current = |same: fn(&Track, &Track) -> bool| {
            self.current().is_some_and(|current| same(current, &track))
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
        let foreign = Entry { track, place: None };
        self.past.extend(self.current.replace(foreign));
        self.version += 1;
        None
    }

    /// The player restarted, and holds nothing.
    pub fn player_lost(&mut self) {
        self.handed.clear();
        self.reported = None;
    }

    pub fn save(&self, position_ms: u64) -> Session {
        let entries = self.past.iter().chain(&self.current).chain(&self.next);
        Session {
            tracks: entries
                .map(|entry| (entry.track.clone(), entry.place))
                .collect(),
            current: self.current.as_ref().map(|_| self.past.len()),
            position_ms,
            shuffle: self.shuffle,
            repeat: self.repeat,
        }
    }

    pub fn restore(&mut self, session: Session) {
        let mut entries: Vec<_> = session
            .tracks
            .into_iter()
            .map(|(track, place)| Entry { track, place })
            .collect();
        let current = session.current.filter(|current| *current < entries.len());
        self.next = entries
            .split_off(current.map_or(0, |current| current + 1))
            .into();
        self.current = entries.pop();
        self.past = entries;
        self.shuffle = session.shuffle;
        self.repeat = session.repeat;
        self.version += 1;
    }

    /// At the end of a repeated list, puts all of it in the queue again.
    fn start_over(&mut self) {
        if self.repeat != Repeat::All || !self.next.is_empty() {
            return;
        }
        let (mut list, rest): (Vec<_>, Vec<_>) =
            self.past.drain(..).partition(|entry| entry.place.is_some());
        self.past = rest;
        let current = self.current.iter().filter(|entry| entry.place.is_some());
        list.extend(current.cloned());
        list.sort_by_key(|entry| entry.place);
        // From the last round, the current one may be in there twice.
        list.dedup_by_key(|entry| entry.place);
        if self.shuffle {
            shuffle(&mut list);
            let last = list.len().saturating_sub(1);
            if list.first() == self.current.as_ref() {
                list.swap(0, last);
            }
        }
        if !list.is_empty() {
            self.next = list.into();
            self.version += 1;
        }
    }

    fn head_is_current(&self) -> bool {
        self.next().next().map(|head| &head.uri) == self.current().map(|current| &current.uri)
    }

    fn holds(&self, track: &Track) -> bool {
        self.handed.iter().any(|handed| handed.uri == track.uri)
    }

    fn advance(&mut self) {
        if let Some(entry) = self.next.pop_front() {
            self.past.extend(self.current.replace(entry));
            self.version += 1;
        }
    }

    fn play_current(&self) -> Option<Step> {
        Some(Step::Play(self.current()?.uri.clone()))
    }
}

/// Fisher-Yates: every order is as likely as any other.
fn shuffle(entries: &mut [Entry]) {
    for last in (1..entries.len()).rev() {
        entries.swap(last, random(last as u64) as usize % (last + 1));
    }
}

/// Good enough for music. The standard library seeds each state randomly.
fn random(salt: u64) -> u64 {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(salt);
    hasher.finish()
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
    fn sorted(text: &str) -> String {
        let mut letters: Vec<_> = text.chars().collect();
        letters.sort();
        letters.into_iter().collect()
    }

    #[test]
    fn shuffles_and_returns_to_the_order_of_the_list() {
        let mut queue = playing("abcdefghijklmnop");
        queue.add(song("Z"));
        queue.set_shuffle(true);
        let shuffled = order(&queue);
        assert!(shuffled.starts_with("aZ"));
        assert_ne!(shuffled, "aZbcdefghijklmnop");
        assert_eq!(sorted(&shuffled), "Zabcdefghijklmnop");
        queue.jump(1);
        let current = queue.current().unwrap().uri.clone();
        queue.set_shuffle(false);
        // In order from here, and then what the shuffle had not played yet.
        let list = "bcdefghijklmnop".replace(&current, "/");
        let (before, after) = list.split_once('/').unwrap();
        assert_eq!(order(&queue), format!("{current}{after}{before}"));

        // A new list is shuffled as a whole, and starts with the chosen track.
        queue.set_shuffle(true);
        let list: Vec<_> = "abcdefgh".chars().map(|c| song(&c.to_string())).collect();
        assert_eq!(queue.start(list, 5), play("f"));
        assert_eq!(sorted(&order(&queue)), "abcdefgh");
    }

    #[test]
    fn repeats_a_list() {
        let mut queue = playing("abc");
        queue.play_next(song("x"));
        queue.set_repeat(Repeat::All);
        let mut heard = String::new();
        for _ in 0..9 {
            heard += &queue.current().unwrap().uri;
            let next = queue.hand_over().unwrap();
            assert_eq!(queue.started(song(&next)), None);
        }
        // The added one plays once.
        assert_eq!(heard, "axbcabcab");
        queue.set_repeat(Repeat::Off);
        assert_eq!(queue.skip(), None);
    }

    #[test]
    fn repeats_one_track_through_the_player() {
        let mut queue = playing("ab");
        assert!(!queue.repeats_current());
        queue.set_repeat(Repeat::One);
        assert!(queue.repeats_current());
        assert_eq!(queue.hand_over(), None);
        queue.replayed();
        assert_eq!(order(&queue), "ab");
        // The user can still leave it.
        assert_eq!(queue.skip(), play("b"));

        // The same goes for a track that is in the queue twice in a row.
        let mut queue = playing("ab");
        queue.play_next(song("a"));
        assert!(queue.repeats_current());
        queue.replayed();
        assert_eq!(order(&queue), "ab");
        assert!(!queue.repeats_current());
        // And for a repeated list of one.
        let mut queue = playing("a");
        queue.set_repeat(Repeat::All);
        for _ in 0..3 {
            assert!(queue.repeats_current());
            queue.replayed();
            assert_eq!(queue.current().unwrap().uri, "a");
        }
    }

    #[test]
    fn saves_and_restores() {
        let mut queue = playing("abcd");
        queue.add(song("x"));
        queue.jump(1);
        queue.set_repeat(Repeat::All);
        let session = queue.save(5_000);
        assert_eq!((session.current, session.position_ms), (Some(2), 5_000));
        let mut restored = Queue::default();
        restored.restore(session.clone());
        assert_eq!(restored.save(5_000), session);
        assert_eq!(order(&restored), order(&queue));
        restored.restore(Session::default());
        assert_eq!(order(&restored), "");
    }
}
