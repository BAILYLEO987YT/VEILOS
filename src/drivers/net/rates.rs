//! Which rate to send Wi-Fi data at, for a card whose firmware leaves that to
//! its driver (iwlwifi.rs). The fastest rate that gets through is the one to
//! use, and only trying tells: this counts what arrives, tries a faster rate
//! now and then, and goes to the one that moves the most data. Nothing here
//! touches a card.

use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// 802.11b, a and g: in 500 kb/s.
    Old(u8),
    /// 802.11n: 0 to 7 with one stream, 8 to 15 with two.
    Ht(u8),
    /// 802.11ac: 0 to 9, and the streams.
    Vht(u8, u8),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rate {
    pub kind: Kind,
    pub kbps: u32,
}

impl Rate {
    pub fn streams(&self) -> u8 {
        match self.kind {
            Kind::Old(_) => 1,
            Kind::Ht(m) => m / 8 + 1,
            Kind::Vht(_, n) => n,
        }
    }
}

/// One stream at 20 MHz, 802.11n's 0 to 7 and 802.11ac's 8 and 9.
const STREAM_KBPS: [u32; 10] = [6_500, 13_000, 19_500, 26_000, 39_000, 52_000, 58_500, 65_000, 78_000, 86_667];

fn kbps(mcs: u8, streams: u8, width: u32, short: bool) -> u32 {
    // Data subcarriers: 52, 108 and 234.
    let carriers = match width { 80 => 234, 40 => 108, _ => 52 };
    let v = STREAM_KBPS[mcs as usize % 10] as u64 * carriers / 52 * streams as u64;
    (if short { v * 10 / 9 } else { v }) as u32
}

pub fn old(rates: &[u8]) -> Vec<Rate> {
    rates.iter().map(|&r| Rate { kind: Kind::Old(r), kbps: r as u32 * 500 }).collect()
}

/// The rates `peer` receives, going by `plan`; `short`: with the short pause
/// between symbols.
pub fn newer(peer: &super::ht::Peer, plan: &super::ht::Plan, short: bool) -> Vec<Rate> {
    let mut v = Vec::new();
    if let Some(vht) = &peer.vht {
        for streams in 1..=peer.streams.min(2) {
            let top = match vht.rx.0 >> (2 * (streams - 1)) & 3 { 0 => 7, 1 => 8, 2 => 9, _ => continue };
            // 802.11ac has no 9 at 20 MHz with one or two streams.
            let top = if plan.width == 20 { top.min(8) } else { top };
            v.extend((0..=top).map(|m| Rate { kind: Kind::Vht(m, streams), kbps: kbps(m, streams, plan.width, short) }));
        }
    } else {
        v.extend(peer.ht_rates.iter().filter(|&&r| r < 16)
            .map(|&r| Rate { kind: Kind::Ht(r), kbps: kbps(r % 8, r / 8 + 1, plan.width, short) }));
    }
    v
}

/// In thousandths.
const SURE: u32 = 1000;
/// What was seen of a rate counts for this long.
const FRESH_MS: u64 = 10_000;
/// A rate that did badly is left alone this long, then twice as long, ...
const AGAIN_MS: u64 = 500;
const AGAIN_MOST_MS: u64 = 16_000;

#[derive(Clone, Copy, Default)]
struct Seen {
    /// How much gets through, and when that was last counted (0: never).
    good: u32,
    at: u64,
    /// Not to be tried before; and how long that was.
    not_before: u64,
    wait: u64,
}

pub struct Rates {
    /// The slowest first.
    list: Vec<Rate>,
    seen: Vec<Seen>,
    cur: usize,
    /// Trying `cur`: the rate to go back to.
    from: Option<usize>,
    tried: u32,
    good: u32,
    since: u64,
    next_try: u64,
}

impl Rates {
    /// Starts at the fastest of `list` that isn't above `start_kbps`.
    pub fn new(mut list: Vec<Rate>, start_kbps: u32, now: u64) -> Self {
        if list.is_empty() {
            list = old(&[12]);
        }
        list.sort_by_key(|r| (r.kbps, r.streams()));
        let cur = list.iter().rposition(|r| r.kbps <= start_kbps).unwrap_or(0);
        let seen = list.iter().map(|_| Seen::default()).collect();
        Self { list, seen, cur, from: None, tried: 0, good: 0, since: now, next_try: now + 100 }
    }

    pub fn current(&self) -> Rate {
        self.list[self.cur]
    }

    /// `rate` was used `tried` times, `good` of them well.
    pub fn count(&mut self, rate: Rate, tried: u32, good: u32) {
        if rate == self.list[self.cur] {
            self.tried += tried;
            self.good += good.min(tried);
        }
    }

    /// What a rate moves: one that hardly gets through counts as nothing.
    fn moves(&self, i: usize, good: u32) -> u64 {
        if good < 100 { 0 } else { self.list[i].kbps as u64 * good as u64 }
    }

    /// The rates to fall back to, `i` first: slower ones with as many streams
    /// or fewer.
    pub fn below(&self, i: Rate) -> impl Iterator<Item = Rate> + '_ {
        self.list.iter().rev().filter(move |r| r.kbps < i.kbps && r.streams() <= i.streams()).copied()
    }

    /// Called often: true if the rate to use has changed.
    pub fn choose(&mut self, now: u64) -> bool {
        let long = now.saturating_sub(self.since) >= 100;
        if self.tried < if long { 8 } else if self.from.is_some() { 24 } else { 64 } {
            return false;
        }
        let was = self.cur;
        let good = self.good * SURE / self.tried;
        let s = &mut self.seen[was];
        s.good = if s.at != 0 && now - s.at < 1000 && self.from.is_none() { (s.good + good) / 2 } else { good };
        s.at = now.max(1);
        (self.tried, self.good, self.since) = (0, 0, now);
        let good = s.good;
        let here = self.moves(was, good);

        if let Some(from) = self.from.take() {
            self.next_try = now + 100;
            if here > self.moves(from, self.seen[from].good) {
                self.seen[was].wait = 0;
                return false; // it stays
            }
            let s = &mut self.seen[was];
            s.wait = (s.wait * 2).clamp(AGAIN_MS, AGAIN_MOST_MS);
            s.not_before = now + s.wait;
            self.cur = from;
            return true;
        }

        // Is another better, by what was seen of it, or likely to be? A slower
        // rate gets through more often; how much more, trying it tells.
        let streams = self.list[was].streams();
        let mut best = (here + here / 20, was);
        for (i, r) in self.list.iter().enumerate().filter(|&(i, _)| i != was) {
            let s = &self.seen[i];
            let known = s.at != 0 && now - s.at < FRESH_MS;
            let guess = if known {
                s.good
            } else if r.kbps < self.list[was].kbps && r.streams() <= streams {
                (good + 250).min(SURE)
            } else {
                continue;
            };
            let m = self.moves(i, guess);
            if m > best.0 {
                best = (m, i);
            }
        }
        if best.1 != was {
            self.cur = best.1;
            // What it was left for: not again at once.
            let s = &mut self.seen[was];
            s.wait = (s.wait * 2).clamp(AGAIN_MS, AGAIN_MOST_MS);
            s.not_before = now + s.wait;
            return true;
        }

        // Try one that would move more if it got through: the next one up.
        if now >= self.next_try {
            let up = (0..self.list.len()).find(|&i| i != was && self.moves(i, SURE) > here + here / 20
                && self.list[i].kbps >= self.list[was].kbps && now >= self.seen[i].not_before);
            if let Some(i) = up {
                self.from = Some(was);
                self.cur = i;
                return true;
            }
        }
        false
    }
}
