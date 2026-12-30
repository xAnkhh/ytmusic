//! Play queue: pure logic, no I/O (unit-tested).
//!
//! Items are kept in play order (that is also the order the UI shows). Shuffle reorders the
//! items after the current one, like YouTube Music does, and remembers the original order so
//! turning shuffle off restores it. Every item gets a unique `uid`, so the same song can be in
//! the queue twice.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct QueueItem {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub duration_secs: Option<u32>,
    /// Album art URL (small thumbnail), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_id: Option<String>,
    /// Assigned by the queue; callers leave it 0.
    #[serde(default)]
    pub uid: u64,
}

impl QueueItem {
    /// A podcast episode (its "album" is the show's page).
    pub fn is_podcast(&self) -> bool {
        self.album_id.as_deref().is_some_and(|a| a.starts_with("MPSP"))
    }

    pub fn new(video_id: impl Into<String>) -> Self {
        let video_id = video_id.into();
        Self { title: video_id.clone(), video_id, ..Default::default() }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

impl Repeat {
    pub fn cycle(self) -> Self {
        match self {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Queue {
    items: Vec<QueueItem>,
    current: Option<usize>,
    shuffle: bool,
    repeat: Repeat,
    /// uids in the original (unshuffled) order; only maintained while shuffle is on.
    original: Vec<u64>,
    next_uid: u64,
    rng: u64,
}

impl Default for Queue {
    fn default() -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        Self::with_seed(seed)
    }
}

impl Queue {
    pub fn with_seed(seed: u64) -> Self {
        Self { items: vec![], current: None, shuffle: false, repeat: Repeat::Off, original: vec![], next_uid: 1, rng: seed | 1 }
    }

    pub fn items(&self) -> &[QueueItem] {
        &self.items
    }
    pub fn current(&self) -> Option<usize> {
        self.current
    }
    pub fn current_item(&self) -> Option<&QueueItem> {
        self.current.and_then(|i| self.items.get(i))
    }
    pub fn shuffle(&self) -> bool {
        self.shuffle
    }
    pub fn repeat(&self) -> Repeat {
        self.repeat
    }
    pub fn set_repeat(&mut self, r: Repeat) {
        self.repeat = r;
    }
    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    fn rand(&mut self) -> u64 {
        // xorshift64*
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn shuffle_range(&mut self, from: usize) {
        let n = self.items.len();
        for i in (from + 1..n).rev() {
            let j = from + (self.rand() % (i - from + 1) as u64) as usize;
            self.items.swap(i, j);
        }
    }

    fn stamp(&mut self, items: Vec<QueueItem>) -> Vec<QueueItem> {
        items
            .into_iter()
            .map(|mut it| {
                it.uid = self.next_uid;
                self.next_uid += 1;
                it
            })
            .collect()
    }

    /// Replace the queue and make `start` current. With shuffle on, `start` plays first and
    /// the rest is shuffled.
    pub fn set(&mut self, items: Vec<QueueItem>, start: usize) {
        self.items = self.stamp(items);
        self.original.clear();
        if self.items.is_empty() {
            self.current = None;
            return;
        }
        let start = start.min(self.items.len() - 1);
        self.current = Some(start);
        if self.shuffle {
            self.original = self.items.iter().map(|i| i.uid).collect();
            let first = self.items.remove(start);
            self.items.insert(0, first);
            self.current = Some(0);
            self.shuffle_range(1);
        }
    }

    /// Add to the end.
    pub fn append(&mut self, items: Vec<QueueItem>) {
        let items = self.stamp(items);
        if self.shuffle {
            self.original.extend(items.iter().map(|i| i.uid));
        }
        self.items.extend(items);
        if self.current.is_none() && !self.items.is_empty() {
            self.current = Some(0);
        }
    }

    /// Insert right after the current item ("Play next").
    pub fn play_next(&mut self, items: Vec<QueueItem>) {
        let items = self.stamp(items);
        let at = self.current.map(|c| c + 1).unwrap_or(0).min(self.items.len());
        if self.shuffle {
            let cur_uid = self.current_item().map(|i| i.uid);
            let pos = cur_uid.and_then(|u| self.original.iter().position(|&x| x == u)).map(|p| p + 1).unwrap_or(0);
            for (k, it) in items.iter().enumerate() {
                self.original.insert(pos + k, it.uid);
            }
        }
        for (k, it) in items.into_iter().enumerate() {
            self.items.insert(at + k, it);
        }
        if self.current.is_none() && !self.items.is_empty() {
            self.current = Some(0);
        }
    }

    /// Remove the item at `index`. Returns true if it was the current item; the current index
    /// then points at the item that followed it (or None if the queue ran out).
    pub fn remove(&mut self, index: usize) -> bool {
        if index >= self.items.len() {
            return false;
        }
        let it = self.items.remove(index);
        self.original.retain(|&u| u != it.uid);
        match self.current {
            Some(c) if index < c => {
                self.current = Some(c - 1);
                false
            }
            Some(c) if index == c => {
                self.current = if index < self.items.len() { Some(index) } else { None };
                true
            }
            _ => false,
        }
    }

    /// Move an item; the current item stays current.
    pub fn move_item(&mut self, from: usize, to: usize) {
        if from >= self.items.len() || to >= self.items.len() || from == to {
            return;
        }
        let cur_uid = self.current_item().map(|i| i.uid);
        let it = self.items.remove(from);
        self.items.insert(to, it);
        self.current = cur_uid.and_then(|u| self.items.iter().position(|i| i.uid == u));
    }

    pub fn jump(&mut self, index: usize) -> bool {
        if index < self.items.len() {
            self.current = Some(index);
            true
        } else {
            false
        }
    }

    pub fn set_shuffle(&mut self, on: bool) {
        if on == self.shuffle {
            return;
        }
        self.shuffle = on;
        if on {
            self.original = self.items.iter().map(|i| i.uid).collect();
            let from = self.current.map(|c| c + 1).unwrap_or(0);
            if from < self.items.len() {
                self.shuffle_range(from);
            }
        } else {
            let cur_uid = self.current_item().map(|i| i.uid);
            let order = std::mem::take(&mut self.original);
            let rank = |u: u64| order.iter().position(|&x| x == u).unwrap_or(usize::MAX);
            self.items.sort_by_key(|i| rank(i.uid));
            self.current = cur_uid.and_then(|u| self.items.iter().position(|i| i.uid == u));
        }
    }

    /// The index `advance(auto)` would move to, without moving.
    pub fn peek_next(&self, auto: bool) -> Option<usize> {
        let c = self.current?;
        if auto && self.repeat == Repeat::One {
            return Some(c);
        }
        if c + 1 < self.items.len() {
            Some(c + 1)
        } else if self.repeat != Repeat::Off && !self.items.is_empty() {
            Some(0)
        } else {
            None
        }
    }

    /// Move to the next item. `auto` = the track ended by itself (Repeat One then repeats it);
    /// a user "Next" always moves on. Returns None at the end of the queue (current is kept so
    /// "Play" can restart it).
    pub fn advance(&mut self, auto: bool) -> Option<usize> {
        let n = self.peek_next(auto)?;
        self.current = Some(n);
        Some(n)
    }

    /// Move to the previous item (wraps with Repeat All).
    pub fn back(&mut self) -> Option<usize> {
        let c = self.current?;
        let p = if c > 0 {
            c - 1
        } else if self.repeat == Repeat::All && !self.items.is_empty() {
            self.items.len() - 1
        } else {
            0
        };
        self.current = Some(p);
        Some(p)
    }

    /// Up to `n` items that will play after the current one (for prefetching).
    pub fn upcoming(&self, n: usize) -> Vec<&QueueItem> {
        let mut out = vec![];
        let Some(mut c) = self.current else { return out };
        for _ in 0..n {
            let next = if c + 1 < self.items.len() {
                c + 1
            } else if self.repeat == Repeat::All && !self.items.is_empty() {
                0
            } else {
                break;
            };
            if Some(next) == self.current {
                break;
            }
            out.push(&self.items[next]);
            c = next;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(ids: &[&str]) -> Queue {
        let mut q = Queue::with_seed(42);
        q.set(ids.iter().map(|i| QueueItem::new(*i)).collect(), 0);
        q
    }
    fn ids(q: &Queue) -> Vec<&str> {
        q.items().iter().map(|i| i.video_id.as_str()).collect()
    }
    fn cur(q: &Queue) -> &str {
        &q.current_item().unwrap().video_id
    }

    #[test]
    fn advance_and_repeat() {
        let mut q = q(&["a", "b", "c"]);
        assert_eq!(cur(&q), "a");
        q.advance(true);
        q.advance(true);
        assert_eq!(cur(&q), "c");
        assert_eq!(q.advance(true), None);
        assert_eq!(cur(&q), "c");
        q.set_repeat(Repeat::All);
        assert_eq!(q.advance(true), Some(0));
        q.set_repeat(Repeat::One);
        assert_eq!(q.advance(true), Some(0), "auto advance repeats the track");
        assert_eq!(q.advance(false), Some(1), "user Next moves on");
    }

    #[test]
    fn back_wraps_only_with_repeat_all() {
        let mut q = q(&["a", "b"]);
        assert_eq!(q.back(), Some(0));
        q.set_repeat(Repeat::All);
        assert_eq!(q.back(), Some(1));
    }

    #[test]
    fn remove_keeps_current_sensible() {
        let mut q = q(&["a", "b", "c", "d"]);
        q.jump(2); // c
        assert!(!q.remove(0));
        assert_eq!(cur(&q), "c");
        assert!(q.remove(1)); // removes c
        assert_eq!(cur(&q), "d");
        assert!(q.remove(1)); // removes d, the last item
        assert_eq!(q.current(), None);
        assert_eq!(ids(&q), vec!["b"]);
    }

    #[test]
    fn move_follows_current() {
        let mut q = q(&["a", "b", "c", "d"]);
        q.jump(1); // b
        q.move_item(3, 0);
        assert_eq!(ids(&q), vec!["d", "a", "b", "c"]);
        assert_eq!(cur(&q), "b");
        q.move_item(2, 3);
        assert_eq!(ids(&q), vec!["d", "a", "c", "b"]);
        assert_eq!(cur(&q), "b");
    }

    #[test]
    fn shuffle_keeps_played_part_and_restores_order() {
        let all: Vec<String> = (0..20).map(|i| format!("t{i}")).collect();
        let mut q = Queue::with_seed(7);
        q.set(all.iter().map(QueueItem::new).collect(), 0);
        q.jump(3);
        q.set_shuffle(true);
        let shuffled = ids(&q).into_iter().map(String::from).collect::<Vec<_>>();
        assert_eq!(&shuffled[..4], &all[..4], "items up to current stay put");
        assert_ne!(shuffled, all, "the rest is shuffled");
        let mut sorted = shuffled.clone();
        sorted.sort();
        let mut expect = all.clone();
        expect.sort();
        assert_eq!(sorted, expect, "same items");
        q.append(vec![QueueItem::new("new")]);
        q.play_next(vec![QueueItem::new("next")]);
        assert_eq!(q.items()[4].video_id, "next");
        q.advance(false);
        q.advance(false); // now on shuffled[4]
        let now = cur(&q).to_string();
        q.set_shuffle(false);
        let mut expect = all.clone();
        expect.insert(4, "next".into());
        expect.push("new".into());
        assert_eq!(ids(&q), expect.iter().map(|s| s.as_str()).collect::<Vec<_>>());
        assert_eq!(cur(&q), now, "current survives unshuffle");
    }

    #[test]
    fn shuffle_set_puts_start_first() {
        let mut q = Queue::with_seed(1);
        q.set_shuffle(true);
        q.set(["a", "b", "c", "d", "e"].iter().map(|i| QueueItem::new(*i)).collect(), 3);
        assert_eq!(q.current(), Some(0));
        assert_eq!(cur(&q), "d");
    }

    #[test]
    fn upcoming_stops_at_end_or_wraps() {
        let mut q = q(&["a", "b", "c"]);
        q.jump(1);
        assert_eq!(q.upcoming(2).iter().map(|i| i.video_id.as_str()).collect::<Vec<_>>(), vec!["c"]);
        q.set_repeat(Repeat::All);
        assert_eq!(q.upcoming(2).iter().map(|i| i.video_id.as_str()).collect::<Vec<_>>(), vec!["c", "a"]);
        let mut one = Queue::with_seed(1);
        one.set(vec![QueueItem::new("x")], 0);
        one.set_repeat(Repeat::All);
        assert!(one.upcoming(2).is_empty(), "never prefetch the current track again");
    }

    #[test]
    fn duplicates_get_distinct_uids() {
        let q = q(&["a", "a"]);
        assert_ne!(q.items()[0].uid, q.items()[1].uid);
    }
}
