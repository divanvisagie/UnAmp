//! What's playing and what plays next: one ordered list, moved through with
//! shuffle and repeat. It's separate from the playlist being edited, which
//! playing never changes (see ADR-0036).

use std::ops::Range;
use std::path::Path;

use crate::config::Repeat;
use crate::finder::Found;
use crate::library::{self, Track};
use crate::metadata::TrackInfo;

/// Everything needed to restore the queue after a restart.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Saved {
    pub tracks: Vec<Track>,
    pub current: Option<usize>,
    pub up_next: usize,
}

/// Fields are private so every change goes through a method that bumps
/// `revision`, which is how the app knows to save.
#[derive(Default)]
pub struct Queue {
    tracks: Vec<Track>,
    /// The track playing, or that would resume.
    current: Option<usize>,
    /// How many tracks after the current one were asked for with Play next.
    /// They play in order, even with shuffle on.
    up_next: usize,
    /// Positions played so far, so Previous retraces shuffle.
    history: Vec<usize>,
    rng: Rng,
    revision: u64,
}

impl Queue {
    /// Rebuilds a saved queue. History starts empty.
    pub fn restore(saved: Saved) -> Self {
        let current = saved.current.filter(|&c| c < saved.tracks.len());
        let after = saved.tracks.len() - current.map_or(0, |c| c + 1);
        Self { up_next: saved.up_next.min(after), tracks: saved.tracks, current, ..Default::default() }
    }

    pub fn saved(&self) -> Saved {
        Saved { tracks: self.tracks.clone(), current: self.current, up_next: self.up_next }
    }

    /// Changes whenever the tracks or position may have changed.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn touch(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    pub fn current(&self) -> Option<usize> {
        self.current
    }

    /// The track playing, or that would resume.
    pub fn now_playing(&self) -> Option<&Track> {
        self.tracks.get(self.current?)
    }

    /// Where the tracks asked for with Play next are.
    fn up_next(&self) -> Range<usize> {
        let start = self.current.map_or(0, |c| c + 1);
        start..start + self.up_next
    }

    /// 1-based place of `index` among those, for Winamp-style `[n]` markers.
    pub fn up_next_position(&self, index: usize) -> Option<usize> {
        let range = self.up_next();
        range.contains(&index).then(|| index - range.start + 1)
    }

    /// Fills the queue with `tracks`, playing from `start`.
    pub fn replace(&mut self, tracks: Vec<Track>, start: usize) {
        self.touch();
        self.current = (start < tracks.len()).then_some(start);
        self.tracks = tracks;
        self.up_next = 0;
        self.history.clear();
    }

    pub fn clear(&mut self) {
        self.replace(Vec::new(), 0);
    }

    /// Adds tracks at the end.
    pub fn append(&mut self, tracks: impl IntoIterator<Item = Track>) {
        self.touch();
        self.tracks.extend(tracks);
    }

    /// Puts tracks in before track `at`.
    pub fn insert(&mut self, at: usize, tracks: Vec<Track>) {
        self.touch();
        let at = at.min(self.tracks.len());
        let count = tracks.len();
        // Between ones to play next, they're some of them.
        if self.up_next().contains(&at) {
            self.up_next += count;
        }
        self.tracks.splice(at..at, tracks);
        for i in self.history.iter_mut().chain(&mut self.current).filter(|i| **i >= at) {
            *i += count;
        }
    }

    /// Puts `track` right after the current one.
    pub fn play_next(&mut self, track: Track) {
        let (at, count) = (self.up_next().start, self.up_next);
        self.insert(at, vec![track]);
        self.up_next = count + 1;
    }

    /// Moves a track already in the queue to right after the current one.
    pub fn move_to_next(&mut self, index: usize) {
        if index >= self.tracks.len() || self.current == Some(index) {
            return;
        }
        self.touch();
        let up_next = self.up_next();
        // Taking out an earlier track shifts the current one down.
        let to = if index < up_next.start { up_next.start - 1 } else { up_next.start };
        self.reposition(index, to);
        if !up_next.contains(&index) {
            self.up_next += 1;
        }
    }

    pub fn remove(&mut self, index: usize) {
        if index >= self.tracks.len() {
            return;
        }
        self.touch();
        if self.up_next().contains(&index) {
            self.up_next -= 1;
        }
        self.tracks.remove(index);
        self.history.retain(|h| *h != index);
        for h in self.history.iter_mut().filter(|h| **h > index) {
            *h -= 1;
        }
        self.current = match self.current {
            Some(c) if c == index => {
                self.up_next = 0;
                None
            }
            Some(c) if c > index => Some(c - 1),
            other => other,
        };
    }

    /// Moves track `from` so it ends up at index `to`. The current position
    /// and Previous history keep pointing at the same tracks.
    pub fn move_track(&mut self, from: usize, to: usize) {
        if from >= self.tracks.len() || to >= self.tracks.len() || from == to {
            return;
        }
        self.touch();
        let left = self.up_next - usize::from(self.up_next().contains(&from));
        let moved_current = self.current == Some(from);
        self.reposition(from, to);
        self.up_next = if moved_current { 0 } else { left };
        // Dropped among the ones to play next, it's one of them.
        if !moved_current && self.up_next().contains(&to) {
            self.up_next += 1;
        }
    }

    fn reposition(&mut self, from: usize, to: usize) {
        let track = self.tracks.remove(from);
        self.tracks.insert(to, track);
        self.current = self.current.map(|c| moved_index(c, from, to));
        for h in &mut self.history {
            *h = moved_index(*h, from, to);
        }
    }

    fn go_to(&mut self, index: usize) -> Option<&Track> {
        if let Some(c) = self.current.filter(|&c| c != index) {
            self.history.push(c);
        }
        self.current = Some(index);
        self.tracks.get(index)
    }

    /// Plays track `index` now.
    pub fn jump(&mut self, index: usize) -> Option<&Track> {
        if index >= self.tracks.len() {
            return None;
        }
        self.touch();
        self.up_next = 0;
        self.go_to(index)
    }

    /// Moves to what plays after the current track. `auto` is true when it
    /// ended by itself (Repeat One only applies then).
    pub fn advance(&mut self, shuffle: bool, repeat: Repeat, auto: bool) -> Option<&Track> {
        self.touch();
        if auto && repeat == Repeat::One && self.current.is_some() {
            return self.now_playing();
        }
        let len = self.tracks.len();
        if len == 0 {
            return None;
        }
        if self.up_next > 0 {
            let next = self.up_next().start;
            self.up_next -= 1;
            return self.go_to(next);
        }
        let next = match self.current {
            Some(c) if shuffle && len > 1 => Some(self.rng.pick_other(len, c)),
            Some(_) if shuffle => (repeat != Repeat::Off).then_some(0),
            Some(c) if c + 1 < len => Some(c + 1),
            Some(_) => (repeat != Repeat::Off).then_some(0),
            None if shuffle => Some(self.rng.below(len)),
            None => Some(0),
        };
        self.go_to(next?)
    }

    /// The previously played track (retracing shuffle), else the one above.
    pub fn back(&mut self) -> Option<&Track> {
        self.touch();
        let previous = self.history.pop().or_else(|| self.current?.checked_sub(1))?;
        self.up_next = 0;
        self.current = Some(previous);
        self.tracks.get(previous)
    }

    /// Points tracks at where they were found, and marks those that weren't.
    pub fn apply_found(&mut self, found: &Found) {
        if !found.moves.is_empty() {
            self.touch();
        }
        found.apply(&mut self.tracks);
    }

    /// Fresh tags for the file at `path`, which is therefore there.
    pub fn set_info(&mut self, path: &Path, info: &TrackInfo) {
        if library::set_info(&mut self.tracks, path, info) {
            self.touch();
        }
    }
}

/// Where index `i` ends up after the item at `from` moves to `to`.
fn moved_index(i: usize, from: usize, to: usize) -> usize {
    if i == from {
        to
    } else if from < to && i > from && i <= to {
        i - 1
    } else if from > to && i >= to && i < from {
        i + 1
    } else {
        i
    }
}

/// Converts a drop position — the gap before row `gap`, from 0 to len — into
/// the final index of the row being dragged from `from`.
pub fn drop_index(from: usize, gap: usize) -> usize {
    if gap > from { gap - 1 } else { gap }
}

/// Tiny xorshift generator — shuffle doesn't need a crypto-grade dependency.
struct Rng(u64);

impl Default for Rng {
    fn default() -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x2545_F491_4F6C_DD1D);
        Rng(seed | 1)
    }
}

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// A random index in `0..n` other than `avoid` (requires `n > 1`).
    fn pick_other(&mut self, n: usize, avoid: usize) -> usize {
        let i = self.below(n - 1);
        if i >= avoid { i + 1 } else { i }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(name: &str) -> Track {
        Track::new(format!("{name}.mp3").into())
    }

    fn queue(n: usize) -> Queue {
        let mut q = Queue::default();
        q.replace((0..n).map(|i| track(&i.to_string())).collect(), 0);
        q
    }

    fn names(q: &Queue) -> Vec<&str> {
        q.tracks.iter().map(|t| t.name.as_str()).collect()
    }

    fn playing(q: &Queue) -> &str {
        q.now_playing().map_or("", |t| &t.name)
    }

    fn next(q: &mut Queue) -> String {
        q.advance(false, Repeat::Off, true).map(|t| t.name.clone()).unwrap_or_default()
    }

    #[test]
    fn advance_stops_at_end_without_repeat() {
        let mut q = queue(2);
        assert_eq!(next(&mut q), "1");
        assert_eq!(next(&mut q), "");
        assert_eq!(q.current, Some(1));
        q.advance(false, Repeat::All, true);
        assert_eq!(q.current, Some(0));
    }

    #[test]
    fn repeat_one_repeats_only_on_auto_advance() {
        let mut q = queue(3);
        q.advance(false, Repeat::One, true);
        assert_eq!(q.current, Some(0));
        q.advance(false, Repeat::One, false);
        assert_eq!(q.current, Some(1));
    }

    #[test]
    fn shuffle_never_repeats_current_and_back_retraces() {
        let mut q = queue(5);
        let mut order = vec![0];
        for _ in 0..20 {
            let before = q.current.unwrap();
            q.advance(true, Repeat::All, true);
            assert_ne!(q.current.unwrap(), before);
            order.push(q.current.unwrap());
        }
        for expected in order.iter().rev().skip(1).take(5) {
            q.back();
            assert_eq!(q.current, Some(*expected));
        }
    }

    #[test]
    fn play_next_comes_before_the_rest_even_shuffled_and_added_tracks_after() {
        let mut q = queue(3);
        q.append([track("last")]);
        q.play_next(track("b"));
        q.play_next(track("a"));
        assert_eq!(names(&q), ["0", "a", "b", "1", "2", "last"]);
        assert_eq!((0..6).map(|i| q.up_next_position(i)).collect::<Vec<_>>(), [None, Some(1), Some(2), None, None, None]);
        assert_eq!(q.advance(true, Repeat::Off, true).unwrap().name, "a");
        assert_eq!(q.advance(true, Repeat::Off, true).unwrap().name, "b");
        assert_eq!(q.up_next, 0);
        assert_eq!(next(&mut q), "1");
    }

    #[test]
    fn play_next_in_an_idle_queue_plays_first() {
        let mut q = Queue::default();
        q.append([track("later")]);
        q.play_next(track("first"));
        assert_eq!(next(&mut q), "first");
        assert_eq!(next(&mut q), "later");
    }

    #[test]
    fn a_queued_track_can_be_moved_to_next() {
        let mut q = queue(5);
        q.jump(2);
        q.move_to_next(4);
        assert_eq!(names(&q), ["0", "1", "2", "4", "3"]);
        q.move_to_next(0);
        assert_eq!(names(&q), ["1", "2", "0", "4", "3"]);
        assert_eq!((playing(&q), q.up_next), ("2", 2));
        q.move_to_next(3); // already one of them
        assert_eq!(names(&q), ["1", "2", "4", "0", "3"]);
        assert_eq!(q.up_next, 2);
        q.move_to_next(1); // the one playing
        assert_eq!(names(&q), ["1", "2", "4", "0", "3"]);
    }

    #[test]
    fn inserting_keeps_the_place() {
        let mut q = queue(3);
        q.jump(1); // history: 0
        q.insert(0, vec![track("a"), track("b")]); // a b 0 1 2
        assert_eq!((playing(&q), q.up_next), ("1", 0));
        q.play_next(track("n")); // a b 0 1 n 2
        q.insert(4, vec![track("m")]); // before n: also to play next
        assert_eq!(q.up_next, 2);
        q.insert(99, vec![track("z")]);
        assert_eq!(names(&q), ["a", "b", "0", "1", "m", "n", "2", "z"]);
        assert_eq!(q.up_next, 2);
        assert_eq!(q.back().unwrap().name, "0");
    }

    #[test]
    fn dragging_in_and_out_of_up_next_counts() {
        let mut q = queue(4);
        q.play_next(track("b"));
        q.play_next(track("a")); // 0 a b 1 2 3
        q.move_track(5, 2); // 0 a 3 b 1 2
        assert_eq!(q.up_next, 3);
        q.move_track(1, 5); // 0 3 b 1 2 a
        assert_eq!(q.up_next, 2);
        q.remove(1);
        assert_eq!(q.up_next, 1);
        assert_eq!(next(&mut q), "b");
    }

    #[test]
    fn moving_keeps_current_and_history_on_the_same_tracks() {
        let mut q = queue(5);
        q.jump(2);
        q.jump(3); // history: 0, 2
        q.move_track(0, 4); // 1 2 3 4 0
        assert_eq!(playing(&q), "3");
        q.move_track(2, 0); // 3 1 2 4 0: the current track itself moves
        assert_eq!((playing(&q), q.current), ("3", Some(0)));
        q.play_next(track("x"));
        assert_eq!(q.back().unwrap().name, "2");
        assert_eq!(q.back().unwrap().name, "0");
    }

    #[test]
    fn remove_keeps_current_pointing_at_same_track() {
        let mut q = queue(4);
        q.jump(2);
        q.remove(0);
        assert_eq!((playing(&q), q.current), ("2", Some(1)));
        q.remove(1);
        assert_eq!(q.current, None);
    }

    #[test]
    fn saving_round_trips_and_checks_positions() {
        let mut q = queue(3);
        let revision = q.revision();
        q.play_next(track("x"));
        assert_ne!(q.revision(), revision);
        assert_eq!(Queue::restore(q.saved()).saved(), q.saved());

        let q = Queue::restore(Saved { tracks: vec![track("a")], current: Some(5), up_next: 9 });
        assert_eq!((q.current, q.up_next), (None, 1));
    }

    #[test]
    fn drop_gaps_map_to_final_indices() {
        // Dragging row 1 of 4: dropping in gap 0 puts it first, gaps 1 and 2
        // leave it where it is, gap 4 (after the last row) puts it last.
        assert_eq!(drop_index(1, 0), 0);
        assert_eq!(drop_index(1, 1), 1);
        assert_eq!(drop_index(1, 2), 1);
        assert_eq!(drop_index(1, 4), 3);
    }
}
