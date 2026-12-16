//! The play queue: what is playing, what comes next, and why.
//!
//! The queue is one list, in the order the queue panel shows it: what played (or was jumped
//! over) since playback began from the current context, the current item, then what comes
//! next. Playing moves a position along the list, and so do "Next", "Previous" and jumping to
//! a row (double-click): they never reorder the list or take anything out of it. Only explicit
//! edits change it: "Play next" / "Add to queue", drag and drop, remove and clear, and shuffle
//! on/off (which reorders what is still to come).
//!
//! * a **context**: the list playback started from (album, playlist, search results, radio…),
//!   also kept in its original order (for "shuffle off", and autoplay leaves it out)
//! * **queued** items, added with "Play next" / "Add to queue": they go right after the current
//!   item ("Next in queue" is the run of them there) and then keep their place
//! * an album played from its middle has its first tracks before the visible start of the
//!   list: "Previous" reaches back into them, and repeat-all plays them in the next pass
//! * repeat off/all/one (repeat-all plays the list again from its top)
//! * an optional context to carry on with when the list runs out (autoplay radio)
//! * a log of everything that played in the session (the History view)
//!
//! An item is never upcoming twice: adding one that is already upcoming moves it.
//!
//! Pure logic, no I/O, so it is fully unit-tested.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueItem {
    /// Library track id.
    pub track_id: i64,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

/// A place in the upcoming part of the queue, as the queue panel shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Slot {
    /// Position in "Next in queue" (the queued items right after the current one).
    UpNext(usize),
    /// Position among the rest of what comes next (0 = the first one after "Next in queue").
    Context(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    item: QueueItem,
    /// Added by the user ("Play next", "Add to queue", or dropped into "Next in queue").
    queued: bool,
    /// Its index in the context (None: it came from elsewhere).
    ctx: Option<usize>,
    /// It has been the current item (a radio refreshes only the ones it never got to).
    seen: bool,
}

impl Entry {
    fn context(i: usize, item: QueueItem) -> Self {
        Entry { item, queued: false, ctx: Some(i), seen: false }
    }
    fn queued(item: QueueItem) -> Self {
        Entry { item, queued: true, ctx: None, seen: false }
    }
    fn added(item: QueueItem) -> Self {
        Entry { item, queued: false, ctx: None, seen: false }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Queue {
    /// Description of the context, e.g. "album:42" or "playlist:7" (opaque to the queue).
    pub context_id: Option<String>,
    /// The context in its original order.
    context: Vec<QueueItem>,
    /// The queue as shown: what came before, the current item, what comes next.
    list: Vec<Entry>,
    /// Entries before this one are not shown: the start of an album played from its middle.
    begin: usize,
    /// The current entry; with `active` false, the one the queue stopped at (None: the start).
    pos: Option<usize>,
    active: bool,
    shuffle: bool,
    repeat: Repeat,
    /// Everything that played in the session, oldest first.
    history: Vec<QueueItem>,
    seed: u64,
    /// Played after the list runs out (with repeat off): its context id and items.
    then: Option<(String, Vec<QueueItem>)>,
}

const HISTORY_MAX: usize = 500;
const SEED_STEP: u64 = 0x9E37_79B9_7F4A_7C15;

impl Queue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the context and start at `start` (index into `items`). What the user queued and
    /// hasn't played yet stays queued, right after the start item.
    pub fn set_context(&mut self, context_id: Option<String>, items: Vec<QueueItem>, start: usize, shuffle: bool) {
        self.push_history();
        let next = self.next_index().min(self.list.len());
        let queued: Vec<QueueItem> = self.list[next..].iter().filter(|e| e.queued).map(|e| e.item.clone()).collect();
        self.then = None;
        self.context_id = context_id;
        self.context = items;
        self.shuffle = shuffle;
        self.seed = self.seed.wrapping_add(SEED_STEP);
        self.begin = 0;
        self.pos = None;
        self.active = false;
        if self.context.is_empty() {
            self.list = queued.into_iter().map(Entry::queued).collect();
            return;
        }
        let start = start.min(self.context.len() - 1);
        let order: Vec<usize> = if shuffle {
            let mut rest: Vec<usize> = (0..self.context.len()).filter(|&i| i != start).collect();
            shuffle_in_place(&mut rest, self.seed);
            std::iter::once(start).chain(rest).collect()
        } else {
            (0..self.context.len()).collect()
        };
        self.list = order.into_iter().map(|i| Entry::context(i, self.context[i].clone())).collect();
        // Shuffled, the start item comes first; in order, what comes before it is out of sight.
        let p = if shuffle { 0 } else { start };
        self.pos = Some(p);
        self.begin = p;
        self.active = true;
        self.list[p].seen = true;
        let current = self.list[p].item.clone();
        let queued: Vec<QueueItem> = queued.into_iter().filter(|i| *i != current).collect();
        if !queued.is_empty() {
            // Not twice: the queued ones leave the context's part.
            let mut k = p + 1;
            while k < self.list.len() {
                if queued.contains(&self.list[k].item) {
                    self.list.remove(k);
                } else {
                    k += 1;
                }
            }
            self.list.splice(p + 1..p + 1, queued.into_iter().map(Entry::queued));
        }
    }

    /// Back to the top of the list (after it ran out).
    pub fn restart(&mut self) {
        self.push_history();
        self.pos = None;
        self.active = false;
        self.begin = 0;
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn current(&self) -> Option<&QueueItem> {
        match self.pos {
            Some(p) if self.active => self.list.get(p).map(|e| &e.item),
            _ => None,
        }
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

    /// Toggle shuffle without interrupting the current item. On: what is still to come from
    /// the context is shuffled (with the album's tracks before the start, if it was played from
    /// its middle). Off: it goes back to the context's order, carrying on from the current
    /// item. "Next in queue" and what came before stay as they are.
    pub fn set_shuffle(&mut self, on: bool) {
        if on == self.shuffle {
            return;
        }
        self.shuffle = on;
        if on {
            let hidden: Vec<Entry> = self.list.drain(..self.begin).collect();
            if let Some(p) = &mut self.pos {
                *p -= hidden.len();
            }
            self.begin = 0;
            let start = self.block_end();
            let mut rest: Vec<Entry> = self.list.drain(start..).collect();
            rest.extend(hidden);
            self.seed = self.seed.wrapping_add(SEED_STEP);
            shuffle_in_place(&mut rest, self.seed);
            self.list.extend(rest);
        } else {
            // Where the current item is in the context (or the last context item before it).
            let anchor = self.pos.and_then(|p| self.list[..=p.min(self.list.len().saturating_sub(1))].iter().rev().find_map(|e| e.ctx));
            let start = self.block_end();
            let rest: Vec<Entry> = self.list.drain(start..).collect();
            let (mut later, mut before): (Vec<Entry>, Vec<Entry>) = rest.into_iter().partition(|e| match (e.ctx, anchor) {
                (Some(c), Some(a)) => c > a,
                _ => true,
            });
            // Items from elsewhere keep their order, after the context's.
            later.sort_by_key(|e| e.ctx.unwrap_or(usize::MAX));
            self.list.extend(later);
            if !before.is_empty() {
                // The context's items before the current one go back out of sight, before
                // the start of the list ("Previous" still reaches them).
                let moved = before.len();
                let mut hidden: Vec<Entry> = self.list.drain(..self.begin).collect();
                hidden.append(&mut before);
                hidden.sort_by_key(|e| e.ctx);
                self.begin = hidden.len();
                self.list.splice(0..0, hidden);
                if let Some(p) = &mut self.pos {
                    *p += moved;
                }
            }
        }
    }

    /// Insert items to play right after the current one (moved there if already upcoming).
    pub fn play_next(&mut self, items: Vec<QueueItem>) {
        let items = self.take_out_upcoming(items);
        let at = self.next_index().min(self.list.len());
        self.list.splice(at..at, items.into_iter().map(Entry::queued));
    }

    /// Append items to "Next in queue" (moved there if already upcoming).
    pub fn add_to_queue(&mut self, items: Vec<QueueItem>) {
        let items = self.take_out_upcoming(items);
        let at = self.block_end();
        self.list.splice(at..at, items.into_iter().map(Entry::queued));
    }

    /// Drop repeats among `items`, and take every upcoming occurrence of them out of the list.
    fn take_out_upcoming(&mut self, items: Vec<QueueItem>) -> Vec<QueueItem> {
        let mut unique: Vec<QueueItem> = Vec::with_capacity(items.len());
        for it in items {
            if !unique.contains(&it) {
                unique.push(it);
            }
        }
        let mut k = self.next_index();
        while k < self.list.len() {
            if unique.contains(&self.list[k].item) {
                self.list.remove(k);
            } else {
                k += 1;
            }
        }
        unique
    }

    /// Index of the entry after the current one (or where the queue stopped).
    fn next_index(&self) -> usize {
        self.pos.map_or(0, |p| p + 1)
    }

    /// End of "Next in queue": the run of queued entries right after the current one.
    fn block_end(&self) -> usize {
        let mut k = self.next_index().min(self.list.len());
        while k < self.list.len() && self.list[k].queued {
            k += 1;
        }
        k
    }

    fn slot_index(&self, slot: Slot) -> usize {
        match slot {
            Slot::UpNext(i) => self.next_index() + i,
            Slot::Context(n) => self.block_end() + n,
        }
    }

    /// "Next in queue": the queued items right after the current one.
    pub fn up_next(&self) -> impl Iterator<Item = &QueueItem> {
        let a = self.next_index().min(self.list.len());
        self.list[a..self.block_end()].iter().map(|e| &e.item)
    }

    /// Make entry `i` the current one. Nothing moves: what is in between stays where it is.
    fn jump(&mut self, i: usize) -> Option<QueueItem> {
        if i >= self.list.len() {
            return None;
        }
        self.push_history();
        self.pos = Some(i);
        self.active = true;
        self.begin = self.begin.min(i);
        self.list[i].seen = true;
        Some(self.list[i].item.clone())
    }

    /// Play "Next in queue" item `index` now.
    pub fn jump_up_next(&mut self, index: usize) -> Option<QueueItem> {
        let i = self.next_index() + index;
        if i >= self.block_end() {
            return None;
        }
        self.jump(i)
    }

    /// Play item `n` of [`Queue::context_upcoming`] now.
    pub fn jump_context(&mut self, n: usize) -> Option<QueueItem> {
        self.jump(self.block_end() + n)
    }

    /// Go back `n` items in what is shown before the current one (as "Previous" `n` times).
    pub fn back(&mut self, n: usize) -> Option<QueueItem> {
        let p = self.pos.filter(|_| self.active)?;
        let target = p.saturating_sub(n).max(self.begin.min(p));
        if target == p {
            return None;
        }
        self.jump(target)
    }

    /// The whole context in its original order.
    pub fn context_items(&self) -> &[QueueItem] {
        &self.context
    }

    /// What is shown before the current item: what played (or was jumped over) since playback
    /// began from this context, in the list's order.
    pub fn earlier(&self) -> Vec<&QueueItem> {
        let end = match self.pos {
            Some(p) if self.active => p,
            Some(p) => p + 1,
            None => 0,
        }
        .min(self.list.len());
        self.list[self.begin.min(end)..end].iter().map(|e| &e.item).collect()
    }

    /// Take an upcoming item out of the list.
    pub fn remove_upcoming(&mut self, slot: Slot) -> Option<QueueItem> {
        let i = self.slot_index(slot);
        let ok = match slot {
            Slot::UpNext(_) => i < self.block_end(),
            Slot::Context(_) => i < self.list.len(),
        };
        ok.then(|| self.list.remove(i).item)
    }

    /// Move an upcoming item to the insertion point `to` (counted before `from` is taken out),
    /// within its section or into the other one (dropped into "Next in queue", it is queued).
    pub fn move_upcoming(&mut self, from: Slot, to: Slot) {
        let (f, t) = (self.slot_index(from), self.slot_index(to));
        let valid = match from {
            Slot::UpNext(_) => f < self.block_end(),
            Slot::Context(_) => f < self.list.len(),
        };
        if !valid {
            return;
        }
        let mut e = self.list.remove(f);
        let t = if f < t { t - 1 } else { t };
        let t = t.clamp(self.next_index().min(self.list.len()), self.list.len());
        e.queued = matches!(to, Slot::UpNext(_));
        self.list.insert(t, e);
    }

    pub fn clear_up_next(&mut self) {
        let a = self.next_index().min(self.list.len());
        let b = self.block_end();
        self.list.drain(a..b);
    }

    /// Drop everything after "Next in queue" (what is playing keeps playing).
    pub fn clear_context_upcoming(&mut self) {
        let b = self.block_end();
        self.list.truncate(b);
    }

    /// Replace what a radio suggests next with `items`: the upcoming entries it never got to
    /// (what the user queued, and what played before a jump back, stay).
    pub fn set_context_upcoming(&mut self, items: Vec<QueueItem>) {
        let mut k = self.next_index().min(self.list.len());
        while k < self.list.len() {
            if !self.list[k].queued && !self.list[k].seen {
                self.list.remove(k);
            } else {
                k += 1;
            }
        }
        self.extend_context(items);
    }

    /// Append items at the end of the list (a radio topping up what comes next); those already
    /// in the shown list (playing, played or to come) are left out. A radio's list grows as it
    /// plays, so only the last [`HISTORY_MAX`] entries before the current one are kept.
    pub fn extend_context(&mut self, items: Vec<QueueItem>) {
        let from = self.begin.min(self.list.len());
        for it in items {
            if !self.list[from..].iter().any(|e| e.item == it) {
                self.list.push(Entry::added(it));
            }
        }
        if let Some(p) = self.pos
            && p > HISTORY_MAX
        {
            let excess = p - HISTORY_MAX;
            self.list.drain(..excess);
            self.pos = Some(p - excess);
            self.begin = self.begin.saturating_sub(excess);
        }
    }

    /// The next `n` items after "Next in queue", in play order.
    pub fn context_upcoming(&self, n: usize) -> Vec<&QueueItem> {
        self.list[self.block_end()..].iter().take(n).map(|e| &e.item).collect()
    }

    /// How many items come after "Next in queue".
    pub fn context_upcoming_len(&self) -> usize {
        self.list.len() - self.block_end()
    }

    /// How many items are still to come (queued or not).
    pub fn upcoming_len(&self) -> usize {
        self.list.len().saturating_sub(self.next_index())
    }

    /// Everything that played in the session, oldest first.
    pub fn history(&self) -> &[QueueItem] {
        &self.history
    }

    /// Carry on with `then` (context id, items) when the list runs out with repeat off.
    pub fn set_then(&mut self, then: Option<(String, Vec<QueueItem>)>) {
        self.then = then.filter(|(_, items)| !items.is_empty());
    }

    /// A file was replaced by a new version: items for any of `ids` (the track, and the id
    /// the new file had of its own) become `to`. Nothing moves.
    pub fn remap(&mut self, ids: &[i64], to: &QueueItem) {
        let fix = |i: &mut QueueItem| {
            if ids.contains(&i.track_id) {
                *i = to.clone();
            }
        };
        self.context.iter_mut().for_each(fix);
        self.list.iter_mut().for_each(|e| fix(&mut e.item));
        self.history.iter_mut().for_each(fix);
        if let Some((_, items)) = &mut self.then {
            items.iter_mut().for_each(fix);
        }
    }

    /// What plays after the list runs out, if anything.
    pub fn then(&self) -> Option<(&str, &[QueueItem])> {
        self.then.as_ref().map(|(c, i)| (c.as_str(), i.as_slice()))
    }

    /// Start the `then` context now, at its item `n`.
    pub fn play_then(&mut self, n: usize) -> Option<QueueItem> {
        let (ctx, items) = self.then.take()?;
        if n >= items.len() {
            self.then = Some((ctx, items));
            return None;
        }
        self.set_context(Some(ctx), items, n, false);
        self.current().cloned()
    }

    /// What will play when the current item ends by itself (gapless prefetch).
    pub fn peek_auto(&self) -> Option<QueueItem> {
        if self.repeat == Repeat::One {
            return self.current().cloned();
        }
        self.peek_next()
    }

    /// What "Next" (or a natural end with repeat ≠ one) will play.
    pub fn peek_next(&self) -> Option<QueueItem> {
        if let Some(e) = self.list.get(self.next_index()) {
            return Some(e.item.clone());
        }
        if self.repeat == Repeat::All
            && let Some(e) = self.list.first()
        {
            return Some(e.item.clone());
        }
        self.then.as_ref().and_then(|(_, items)| items.first().cloned())
    }

    /// The context the item of [`Queue::peek_auto`] plays in: the `then` context when that is
    /// where it comes from.
    pub fn peek_auto_context(&self) -> Option<String> {
        let from_then = self.repeat == Repeat::Off && self.next_index() >= self.list.len() && self.then.is_some();
        if from_then { self.then.as_ref().map(|t| t.0.clone()) } else { self.context_id.clone() }
    }

    /// The current item ended by itself.
    pub fn advance_auto(&mut self) -> Option<QueueItem> {
        if self.repeat == Repeat::One {
            return self.current().cloned();
        }
        self.advance()
    }

    /// The user pressed "Next" (repeat-one does not trap the user on the same item).
    pub fn advance(&mut self) -> Option<QueueItem> {
        let next = self.next_index();
        if next < self.list.len() {
            return self.jump(next);
        }
        if self.repeat == Repeat::All && !self.list.is_empty() {
            // The list again, from its top.
            return self.jump(0);
        }
        if let Some((ctx, items)) = self.then.take() {
            // The list ran out: carry on with what follows it.
            self.set_context(Some(ctx), items, 0, false);
            return self.current().cloned();
        }
        self.push_history();
        self.active = false;
        None
    }

    /// "Previous": the entry before the current one (the player restarts the current item
    /// instead when it has played for more than a few seconds, or when there is none).
    pub fn previous(&mut self) -> Option<QueueItem> {
        let p = self.pos?;
        if !self.active {
            return self.jump(p);
        }
        if p == 0 {
            return None;
        }
        self.jump(p - 1)
    }

    fn push_history(&mut self) {
        let Some(cur) = self.current().cloned() else { return };
        if self.history.last() != Some(&cur) {
            self.history.push(cur);
            if self.history.len() > HISTORY_MAX {
                self.history.remove(0);
            }
        }
    }
}

fn shuffle_in_place<T>(v: &mut [T], seed: u64) {
    let mut rng = SplitMix(seed ^ (v.len() as u64).wrapping_mul(0xA24B_AED4_963E_E407));
    for i in (1..v.len()).rev() {
        let j = (rng.next() % (i as u64 + 1)) as usize;
        v.swap(i, j);
    }
}

/// Tiny deterministic PRNG (enough for shuffling; avoids a dependency).
struct SplitMix(u64);
impl SplitMix {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(SEED_STEP);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

// ---------------------------------------------------------------- saving

/// How a queue is saved (playback.json): entries from the context store only their index.
#[derive(Serialize)]
struct SavedOut<'a> {
    context_id: &'a Option<String>,
    context: &'a [QueueItem],
    list: Vec<EntryOut<'a>>,
    begin: usize,
    pos: Option<usize>,
    active: bool,
    shuffle: bool,
    repeat: Repeat,
    history: &'a [QueueItem],
    seed: u64,
    then: &'a Option<(String, Vec<QueueItem>)>,
}

#[derive(Serialize)]
struct EntryOut<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    ctx: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    item: Option<&'a QueueItem>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    queued: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    seen: bool,
}

impl Serialize for Queue {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let list = self
            .list
            .iter()
            .map(|e| {
                let from_context = e.ctx.and_then(|c| self.context.get(c)) == Some(&e.item);
                EntryOut { ctx: e.ctx.filter(|_| from_context), item: (!from_context).then_some(&e.item), queued: e.queued, seen: e.seen }
            })
            .collect();
        SavedOut {
            context_id: &self.context_id,
            context: &self.context,
            list,
            begin: self.begin,
            pos: self.pos,
            active: self.active,
            shuffle: self.shuffle,
            repeat: self.repeat,
            history: &self.history,
            seed: self.seed,
            then: &self.then,
        }
        .serialize(s)
    }
}

/// A saved queue, in this format or the one before (with a separate "Next in queue" and the
/// context's play order, until 2026-12-05).
#[derive(Deserialize, Default)]
#[serde(default)]
struct SavedIn {
    context_id: Option<String>,
    context: Vec<QueueItem>,
    list: Option<Vec<EntryIn>>,
    begin: usize,
    pos: Option<usize>,
    active: bool,
    shuffle: bool,
    repeat: Repeat,
    history: Vec<QueueItem>,
    seed: u64,
    then: Option<(String, Vec<QueueItem>)>,
    // The format before:
    order: Vec<usize>,
    up_next: Vec<QueueItem>,
    current: Option<(QueueItem, OldSource)>,
    cursor: Option<usize>,
    context_start: usize,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct EntryIn {
    ctx: Option<usize>,
    item: Option<QueueItem>,
    queued: bool,
    seen: bool,
}

#[derive(Deserialize)]
enum OldSource {
    Context(usize),
    UpNext,
}

impl<'de> Deserialize<'de> for Queue {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Queue::from(SavedIn::deserialize(d)?))
    }
}

impl From<SavedIn> for Queue {
    fn from(s: SavedIn) -> Self {
        let context = s.context;
        let mut list: Vec<Entry> = Vec::new();
        let (mut pos, mut active, mut begin) = (None, false, 0);
        if let Some(saved) = s.list {
            for e in saved {
                let ctx = e.ctx.filter(|&c| c < context.len());
                let Some(item) = e.item.or_else(|| ctx.map(|c| context[c].clone())) else { continue };
                list.push(Entry { item, queued: e.queued, ctx, seen: e.seen });
            }
            pos = s.pos.filter(|&p| p < list.len());
            active = s.active && pos.is_some();
            begin = s.begin.min(pos.unwrap_or(0));
        } else {
            // The context's play order, with the current item and "Next in queue" placed at
            // the cursor; what played since the context started is shown before it.
            let order: Vec<usize> = s.order.into_iter().filter(|&i| i < context.len()).collect();
            let entry = |i: usize| Entry { item: context[i].clone(), queued: false, ctx: Some(i), seen: false };
            let played = s.history.len().saturating_sub(s.context_start);
            match s.current {
                Some((item, OldSource::Context(p))) if p < order.len() => {
                    list.extend(order[..p].iter().map(|&i| Entry { seen: true, ..entry(i) }));
                    list.push(Entry { item, queued: false, ctx: Some(order[p]), seen: true });
                    pos = Some(p);
                    list.extend(s.up_next.into_iter().map(Entry::queued));
                    list.extend(order[p + 1..].iter().map(|&i| entry(i)));
                }
                Some((item, _)) => {
                    let upto = s.cursor.map_or(0, |c| (c + 1).min(order.len()));
                    list.extend(order[..upto].iter().map(|&i| Entry { seen: true, ..entry(i) }));
                    list.push(Entry { item, queued: true, ctx: None, seen: true });
                    pos = Some(upto);
                    list.extend(s.up_next.into_iter().map(Entry::queued));
                    list.extend(order[upto..].iter().map(|&i| entry(i)));
                }
                None => {
                    list.extend(s.up_next.into_iter().map(Entry::queued));
                    list.extend(order.iter().map(|&i| entry(i)));
                }
            }
            if let Some(p) = pos {
                active = true;
                begin = p - played.min(p);
            }
        }
        Queue {
            context_id: s.context_id,
            context,
            list,
            begin,
            pos,
            active,
            shuffle: s.shuffle,
            repeat: s.repeat,
            history: s.history,
            seed: s.seed,
            then: s.then,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(n: i64) -> Vec<QueueItem> {
        (0..n).map(|i| QueueItem { track_id: i, path: format!("{i}.flac").into() }).collect()
    }
    fn id(q: &Option<QueueItem>) -> Option<i64> {
        q.as_ref().map(|i| i.track_id)
    }
    fn ids<'a>(v: impl IntoIterator<Item = &'a QueueItem>) -> Vec<i64> {
        v.into_iter().map(|i| i.track_id).collect()
    }
    fn one(i: i64) -> Vec<QueueItem> {
        vec![QueueItem { track_id: i, path: format!("{i}.flac").into() }]
    }
    /// The whole visible list: earlier, current, then what comes next.
    fn shown(q: &Queue) -> Vec<i64> {
        ids(q.earlier().into_iter().chain(q.current()).chain(q.up_next()).chain(q.context_upcoming(usize::MAX)))
    }

    #[test]
    fn a_replaced_file_keeps_its_places() {
        let mut q = Queue::new();
        q.set_context(Some("album:1".into()), items(5), 1, false);
        q.add_to_queue(one(9));
        let to = QueueItem { track_id: 3, path: "3 (new).flac".into() };
        // 3 played from a file now gone; 9 was the new file's own id.
        q.remap(&[3, 9], &to);
        assert_eq!(shown(&q), vec![1, 3, 2, 3, 4]);
        assert!(q.context_upcoming(usize::MAX).into_iter().chain(q.up_next()).filter(|i| i.track_id == 3).all(|i| *i == to));
        assert_eq!(q.context[3], to);
    }

    #[test]
    fn jumps_move_the_position_and_keep_the_order() {
        let mut q = Queue::new();
        q.set_context(Some("album:1".into()), items(6), 0, false);
        q.add_to_queue(one(40));
        assert_eq!(shown(&q), vec![0, 40, 1, 2, 3, 4, 5]);
        // Jump ahead over the queued item and two context items: they stay in place.
        assert_eq!(id(&q.jump_context(2)), Some(3));
        assert_eq!(shown(&q), vec![0, 40, 1, 2, 3, 4, 5]);
        assert_eq!(ids(q.earlier()), vec![0, 40, 1, 2]);
        // Back to the first one: the queued item is next again, in its place.
        assert_eq!(id(&q.back(4)), Some(0));
        assert_eq!(ids(q.up_next()), vec![40]);
        assert_eq!(shown(&q), vec![0, 40, 1, 2, 3, 4, 5]);
        // "Next in queue" jumps keep it too.
        assert_eq!(id(&q.jump_up_next(0)), Some(40));
        assert_eq!(id(&q.advance()), Some(1));
        assert_eq!(id(&q.previous()), Some(40));
        assert_eq!(id(&q.previous()), Some(0));
        assert_eq!(id(&q.previous()), None);
        assert_eq!(shown(&q), vec![0, 40, 1, 2, 3, 4, 5]);
        // Added while further on, a queued item goes right after the current one and stays.
        q.jump_context(2); // 3
        q.play_next(one(41));
        assert_eq!(shown(&q), vec![0, 40, 1, 2, 3, 41, 4, 5]);
        q.back(2); // 1
        assert_eq!(shown(&q), vec![0, 40, 1, 2, 3, 41, 4, 5]);
        let rest: Vec<i64> = std::iter::from_fn(|| q.advance().map(|i| i.track_id)).collect();
        assert_eq!(rest, vec![2, 3, 41, 4, 5]);
    }

    #[test]
    fn an_album_played_from_its_middle() {
        let mut q = Queue::new();
        q.set_context(Some("album:1".into()), items(6), 3, false);
        // Shown from where playback began…
        assert!(q.earlier().is_empty());
        assert_eq!(shown(&q), vec![3, 4, 5]);
        // …but "Previous" reaches the tracks before it, which then show.
        assert_eq!(id(&q.previous()), Some(2));
        assert_eq!(shown(&q), vec![2, 3, 4, 5]);
        // Repeat all plays the whole album in the next pass.
        q.set_repeat(Repeat::All);
        q.jump_context(2); // 5
        assert_eq!(id(&q.peek_next()), Some(0));
        assert_eq!(id(&q.advance()), Some(0));
        assert_eq!(shown(&q), vec![0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn shuffle_on_and_off_reorders_only_what_is_to_come() {
        let mut q = Queue::new();
        q.set_context(Some("album:1".into()), items(10), 4, false);
        q.advance(); // 5
        q.add_to_queue(one(40));
        q.set_shuffle(true);
        // What came before and "Next in queue" stay; the rest (with 0–3) is shuffled.
        assert_eq!(ids(q.earlier()), vec![4]);
        assert_eq!(ids(q.up_next()), vec![40]);
        let mut rest = ids(q.context_upcoming(99));
        rest.sort();
        assert_eq!(rest, vec![0, 1, 2, 3, 6, 7, 8, 9]);
        q.advance(); // 40
        q.advance();
        let played = q.current().unwrap().track_id;
        // Off: the album's order again, from the current track.
        q.set_shuffle(false);
        assert_eq!(q.current().unwrap().track_id, played);
        let expect: Vec<i64> = ((played + 1)..10).collect();
        assert_eq!(ids(q.context_upcoming(99)), expect);
        assert_eq!(ids(q.earlier()), vec![4, 5, 40]);
        // The ones before it are out of sight, and "Previous" goes there from the start.
        q.back(3);
        let before = q.previous().unwrap().track_id;
        assert!(before < played && before <= 3, "{before}");
    }

    #[test]
    fn context_upcoming_can_be_replaced() {
        let mut q = Queue::new();
        q.set_context(Some("radio:track:0".into()), items(3), 0, false);
        q.advance();
        assert_eq!(id(&q.current().cloned()), Some(1));
        let fresh: Vec<QueueItem> = (10..15).map(|i| QueueItem { track_id: i, path: format!("{i}.flac").into() }).collect();
        q.set_context_upcoming(fresh);
        assert_eq!(ids(q.context_upcoming(10)), vec![10, 11, 12, 13, 14]);
        assert_eq!(ids(q.earlier()), vec![0]);
        assert_eq!(id(&q.current().cloned()), Some(1));
        assert_eq!(id(&q.advance()), Some(10));
        // Replaced again: the earlier suggestions are gone, the list stays small.
        q.set_context_upcoming(one(20));
        assert_eq!(shown(&q), vec![0, 1, 10, 20]);
        // After a jump back, what already played stays; only what it never got to changes.
        assert_eq!(id(&q.previous()), Some(1));
        q.add_to_queue(one(30));
        q.set_context_upcoming([one(30), one(31)].concat());
        assert_eq!(id(&q.peek_next()), Some(30));
        assert_eq!(shown(&q), vec![0, 1, 30, 10, 31]);
        // Topping up appends, leaving out what is already there (to come, playing or played).
        q.extend_context([one(31), one(1), one(0), one(32)].concat());
        assert_eq!(shown(&q), vec![0, 1, 30, 10, 31, 32]);
    }

    #[test]
    fn then_follows_when_the_context_runs_out() {
        let radio: Vec<QueueItem> = (10..13).map(|i| QueueItem { track_id: i, path: format!("{i}.flac").into() }).collect();
        let mut q = Queue::new();
        q.set_context(Some("album:1".into()), items(2), 0, false);
        q.set_then(Some(("radio:album:1".into(), radio.clone())));
        assert_eq!(q.peek_auto_context().as_deref(), Some("album:1"));
        assert_eq!(id(&q.advance_auto()), Some(1));
        // Prefetched like any next item, in its own context.
        assert_eq!(id(&q.peek_auto()), Some(10));
        assert_eq!(q.peek_auto_context().as_deref(), Some("radio:album:1"));
        assert_eq!(id(&q.advance_auto()), Some(10));
        assert_eq!(q.context_id.as_deref(), Some("radio:album:1"));
        assert_eq!(ids(q.context_upcoming(5)), vec![11, 12]);
        assert!(q.then().is_none() && q.earlier().is_empty());
        // Repeat all plays the context again instead.
        q.set_context(Some("album:1".into()), items(1), 0, false);
        q.set_then(Some(("radio:album:1".into(), radio.clone())));
        q.set_repeat(Repeat::All);
        assert_eq!(id(&q.advance_auto()), Some(0));
        // A new context drops it; "Next in queue" still plays first.
        q.set_repeat(Repeat::Off);
        q.add_to_queue(one(40));
        assert_eq!(id(&q.advance()), Some(40));
        assert_eq!(id(&q.advance()), Some(10));
        q.set_context(Some("album:2".into()), items(1), 0, false);
        q.set_then(Some(("radio:album:2".into(), radio.clone())));
        assert_eq!(id(&q.play_then(2)), Some(12));
        q.set_context(Some("album:3".into()), items(1), 0, false);
        assert!(q.then().is_none());
        assert_eq!(id(&q.advance()), None);
    }

    #[test]
    fn plays_context_in_order_from_start_index() {
        let mut q = Queue::new();
        q.set_context(None, items(5), 2, false);
        assert_eq!(q.current().unwrap().track_id, 2);
        assert_eq!(id(&q.advance_auto()), Some(3));
        assert_eq!(id(&q.advance_auto()), Some(4));
        assert_eq!(id(&q.advance_auto()), None);
    }

    #[test]
    fn up_next_plays_before_context_and_context_resumes() {
        let mut q = Queue::new();
        q.set_context(None, items(4), 0, false);
        q.add_to_queue(one(100));
        q.play_next(one(99));
        assert_eq!(id(&q.peek_auto()), Some(99));
        assert_eq!(id(&q.advance_auto()), Some(99));
        assert_eq!(id(&q.advance_auto()), Some(100));
        assert_eq!(id(&q.advance_auto()), Some(1));
        assert_eq!(ids(q.context_upcoming(5)), vec![2, 3]);
    }

    #[test]
    fn repeat_modes() {
        let mut q = Queue::new();
        q.set_context(None, items(2), 0, false);
        q.set_repeat(Repeat::One);
        assert_eq!(id(&q.advance_auto()), Some(0)); // natural end repeats
        assert_eq!(id(&q.advance()), Some(1)); // "Next" moves on
        q.set_repeat(Repeat::All);
        assert_eq!(id(&q.advance_auto()), Some(0)); // wraps
        q.set_repeat(Repeat::Off);
        assert_eq!(id(&q.advance_auto()), Some(1));
        assert_eq!(id(&q.advance_auto()), None);
    }

    #[test]
    fn shuffle_starts_with_chosen_item_and_covers_everything_once() {
        let mut q = Queue::new();
        q.set_context(None, items(50), 17, true);
        assert_eq!(q.current().unwrap().track_id, 17);
        let mut seen = vec![17];
        while let Some(it) = q.advance_auto() {
            seen.push(it.track_id);
        }
        seen.sort();
        assert_eq!(seen, (0..50).collect::<Vec<_>>());
    }

    #[test]
    fn unshuffle_continues_in_original_order_from_current() {
        let mut q = Queue::new();
        q.set_context(None, items(20), 0, true);
        for _ in 0..3 {
            q.advance_auto();
        }
        let cur = q.current().unwrap().track_id;
        let before = ids(q.earlier());
        q.set_shuffle(false);
        assert_eq!(q.current().unwrap().track_id, cur);
        let expect: Vec<i64> = ((cur + 1)..20).filter(|t| !before.contains(t)).collect();
        let got: Vec<i64> = std::iter::from_fn(|| q.advance_auto().map(|i| i.track_id)).collect();
        assert_eq!(got, expect);
    }

    #[test]
    fn previous_walks_back_and_next_returns() {
        let mut q = Queue::new();
        q.set_context(None, items(5), 0, false);
        q.advance();
        q.advance();
        assert_eq!(q.current().unwrap().track_id, 2);
        assert_eq!(id(&q.previous()), Some(1));
        assert_eq!(id(&q.advance()), Some(2));
        assert_eq!(id(&q.advance()), Some(3));
        assert_eq!(ids(q.history()), vec![0, 1, 2, 1, 2]);
    }

    #[test]
    fn jumping_from_the_queue_panel() {
        let mut q = Queue::new();
        q.set_context(None, items(6), 0, false);
        q.add_to_queue([one(50), one(51)].concat());
        assert_eq!(q.jump_up_next(1).unwrap().track_id, 51);
        // 50 was jumped over: it stays where it was, now behind.
        assert_eq!(ids(q.up_next()), Vec::<i64>::new());
        assert_eq!(ids(q.earlier()), vec![0, 50]);
        // Context jump: upcoming is [1..6]; n = 2 → track 3; afterwards 4, 5.
        assert_eq!(q.jump_context(2).unwrap().track_id, 3);
        assert_eq!(ids(q.context_upcoming(9)), vec![4, 5]);
        assert_eq!(q.history().last().unwrap().track_id, 51);
        // Going back past the start of the list stops there.
        q.set_context(Some("album:3".into()), items(2), 0, false);
        assert_eq!(id(&q.back(5)), None);
        assert!(q.earlier().is_empty());
    }

    #[test]
    fn adding_an_upcoming_item_moves_it_instead_of_doubling_it() {
        let mut q = Queue::new();
        q.set_context(None, items(5), 0, false);
        // Track 1 is next from the context; "Add to queue" moves it into "Next in queue".
        q.add_to_queue(one(1));
        assert_eq!(ids(q.up_next()), vec![1]);
        assert_eq!(ids(q.context_upcoming(9)), vec![2, 3, 4]);
        // Adding it again (or "Play next") never doubles it.
        q.add_to_queue(one(1));
        q.add_to_queue(one(3));
        q.play_next(one(3));
        assert_eq!(ids(q.up_next()), vec![3, 1]);
        assert_eq!(ids(q.context_upcoming(9)), vec![2, 4]);
        // Repeats inside one request collapse too.
        q.add_to_queue([one(4), one(4)].concat());
        assert_eq!(ids(q.up_next()), vec![3, 1, 4]);
        // Play order: up next, then the rest of the context.
        let got: Vec<i64> = std::iter::from_fn(|| q.advance_auto().map(|i| i.track_id)).collect();
        assert_eq!(got, vec![3, 1, 4, 2]);
    }

    #[test]
    fn both_sections_reorder_and_items_cross_between_them() {
        let mut q = Queue::new();
        q.set_context(None, items(6), 0, false); // upcoming context: 1 2 3 4 5
        q.add_to_queue([one(50), one(51)].concat());
        // Reorder inside the context: 4 goes before 2.
        q.move_upcoming(Slot::Context(3), Slot::Context(1));
        assert_eq!(ids(q.context_upcoming(9)), vec![1, 4, 2, 3, 5]);
        // Down within a section (insertion point counted before removal).
        q.move_upcoming(Slot::Context(0), Slot::Context(3));
        assert_eq!(ids(q.context_upcoming(9)), vec![4, 2, 1, 3, 5]);
        // Context item into "Next in queue", between 50 and 51.
        q.move_upcoming(Slot::Context(4), Slot::UpNext(1));
        assert_eq!(ids(q.up_next()), vec![50, 5, 51]);
        assert_eq!(ids(q.context_upcoming(9)), vec![4, 2, 1, 3]);
        // And back.
        q.move_upcoming(Slot::UpNext(1), Slot::Context(0));
        assert_eq!(ids(q.context_upcoming(9)), vec![5, 4, 2, 1, 3]);
        assert_eq!(q.context_items().len(), 6);
        // A queued item dropped among the rest becomes part of it.
        q.move_upcoming(Slot::UpNext(0), Slot::Context(5));
        assert_eq!(ids(q.context_upcoming(9)), vec![5, 4, 2, 1, 3, 50]);
        assert_eq!(ids(q.up_next()), vec![51]);
        // Remove from either section.
        assert_eq!(q.remove_upcoming(Slot::Context(1)).unwrap().track_id, 4);
        assert_eq!(q.remove_upcoming(Slot::UpNext(0)).unwrap().track_id, 51);
        assert_eq!(ids(q.context_upcoming(9)), vec![5, 2, 1, 3, 50]);
        // Jumping into the reordered list follows the shown order.
        assert_eq!(q.jump_context(1).unwrap().track_id, 2);
        assert_eq!(ids(q.context_upcoming(9)), vec![1, 3, 50]);
        assert_eq!(ids(q.earlier()), vec![0, 5]);
    }

    #[test]
    fn a_new_pass_plays_the_list_again_and_peek_matches_it() {
        for shuffle in [false, true] {
            let mut q = Queue::new();
            q.set_context(None, items(8), 0, shuffle);
            q.set_repeat(Repeat::All);
            q.advance();
            q.remove_upcoming(Slot::Context(0));
            let list = shown(&q);
            // Prefetch must announce exactly what the next pass starts with.
            while q.upcoming_len() > 0 {
                q.advance_auto();
            }
            let peeked = q.peek_auto().unwrap();
            let got = q.advance_auto().unwrap();
            assert_eq!(peeked, got);
            // What was removed stays removed.
            assert_eq!(shown(&q), list);
            assert_eq!(q.upcoming_len(), 6);
        }
    }

    #[test]
    fn clearing_sections() {
        let mut q = Queue::new();
        q.set_context(None, items(4), 1, false);
        q.add_to_queue(one(9));
        q.clear_context_upcoming();
        assert_eq!(ids(q.up_next()), vec![9]);
        assert_eq!(id(&q.advance_auto()), Some(9));
        assert_eq!(id(&q.advance_auto()), None);
    }

    #[test]
    fn starting_a_context_keeps_the_queue_without_doubles() {
        let mut q = Queue::new();
        q.add_to_queue(one(3));
        q.set_context(None, items(5), 0, false);
        assert_eq!(ids(q.up_next()), vec![3]);
        assert_eq!(ids(q.context_upcoming(9)), vec![1, 2, 4]);
        // Starting at the queued item itself plays it once.
        q.set_context(None, items(5), 3, false);
        assert!(q.up_next().next().is_none());
    }

    #[test]
    fn snapshot_roundtrip() {
        let mut q = Queue::new();
        q.set_context(Some("album:1".into()), items(5), 1, true);
        q.play_next(one(9));
        q.advance();
        q.advance();
        let json = serde_json::to_string(&q).unwrap();
        let back: Queue = serde_json::from_str(&json).unwrap();
        assert_eq!(back.current(), q.current());
        assert_eq!(back.peek_next(), q.peek_next());
        assert_eq!(shown(&back), shown(&q));
        assert_eq!(back.list, q.list);
        // Context entries are saved by index.
        assert_eq!(json.matches("\"item\"").count(), 1, "{json}");
    }

    #[test]
    fn loads_a_queue_saved_in_the_format_before() {
        // Playing context item 3 (order position 2) of a 5-item album started at 1, with 40
        // in "Next in queue"; 1 and 2 played since the context started.
        let it = |i: i64| format!("{{\"track_id\":{i},\"path\":\"{i}.flac\"}}");
        let json = format!(
            "{{\"context_id\":\"album:1\",\"context\":[{},{},{},{},{}],\"order\":[0,1,2,3,4],\"up_next\":[{}],\"current\":[{},{{\"Context\":3}}],\"cursor\":3,\"shuffle\":false,\"repeat\":\"Off\",\"history\":[{},{},{}],\"seed\":5,\"context_start\":1}}",
            it(0), it(1), it(2), it(3), it(4), it(40), it(3), it(9), it(1), it(2)
        );
        let q: Queue = serde_json::from_str(&json).unwrap();
        assert_eq!(id(&q.current().cloned()), Some(3));
        assert_eq!(ids(q.earlier()), vec![1, 2]);
        assert_eq!(ids(q.up_next()), vec![40]);
        assert_eq!(ids(q.context_upcoming(9)), vec![4]);
        assert_eq!(q.context_id.as_deref(), Some("album:1"));
        let mut q = q;
        q.back(2);
        assert_eq!(id(&q.previous()), Some(0));
    }
}
