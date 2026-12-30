//! 802.11n and 802.11ac: what an access point and a card say they can do, and
//! what the two then do together. Shared by the Wi-Fi drivers; nothing here
//! touches a card. The rules follow the standard as Linux's mac80211 does
//! (ieee80211_ht_cap_ie_to_sta_ht_cap, ieee80211_vht_cap_ie_to_sta_vht_cap,
//! ieee80211_chandef_vht_oper).

use alloc::vec::Vec;

const HT_LDPC: u16 = 1;
pub const HT_WIDTH_40: u16 = 1 << 1;
const HT_GREENFIELD: u16 = 1 << 4;
pub const HT_SGI_20: u16 = 1 << 5;
pub const HT_SGI_40: u16 = 1 << 6;
const HT_TX_STBC: u16 = 1 << 7;
const HT_RX_STBC: u16 = 3 << 8;
const HT_DSSS_40: u16 = 1 << 12;
const VHT_RX_LDPC: u32 = 1 << 4;
pub const VHT_SGI_80: u32 = 1 << 5;
const VHT_TX_STBC: u32 = 1 << 7;
const VHT_RX_STBC: u32 = 7 << 8;
const VHT_AMPDU: u32 = 7 << 23;
/// Rates by streams, two bits each: 3 says "not with so many".
const NO_STREAM: u16 = 3;

/// What a beacon or an association reply says of the newer modes.
#[derive(Clone, Default, Debug)]
pub struct Elements {
    ht_cap: Option<[u8; 26]>,
    ht_op: Option<[u8; 22]>,
    vht_cap: Option<[u8; 12]>,
    vht_op: Option<[u8; 5]>,
    /// Traffic classes (WMM), which aggregation needs.
    wmm: bool,
}

impl Elements {
    /// Take element `id` in, if it is one of these.
    pub fn note(&mut self, id: u8, v: &[u8]) {
        match id {
            45 => self.ht_cap = v.get(..26).and_then(|v| v.try_into().ok()),
            61 => self.ht_op = v.get(..22).and_then(|v| v.try_into().ok()),
            191 => self.vht_cap = v.get(..12).and_then(|v| v.try_into().ok()),
            192 => self.vht_op = v.get(..5).and_then(|v| v.try_into().ok()),
            221 if v.starts_with(&[0x00, 0x50, 0xF2, 0x02]) => self.wmm = true,
            _ => {}
        }
    }

    /// Of a list of elements.
    pub fn of(mut list: &[u8]) -> Self {
        let mut e = Self::default();
        while let [id, len, rest @ ..] = list {
            let Some(v) = rest.get(..*len as usize) else { break };
            e.note(*id, v);
            list = &rest[*len as usize..];
        }
        e
    }

    /// Must frames in these modes be announced first (RTS), for old stations
    /// near by that wouldn't hear them?
    pub fn protect(&self, plan: &Plan) -> bool {
        match self.ht_op.map_or(0, |o| o[2] & 3) {
            1 | 3 => true,
            2 => plan.width > 20,
            _ => false,
        }
    }
}

/// What our card can do.
#[derive(Clone, Copy, Debug)]
pub struct Ours {
    pub ht_cap: u16,
    /// Longest A-MPDU received (8 KiB << 0 to 3) and the spacing in one (0 to 7).
    pub ampdu: (u8, u8),
    pub streams: u8,
    /// None: 802.11n only.
    pub vht_cap: Option<u32>,
}

/// How to be on the network's channel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Plan {
    /// In MHz: 20, 40 or 80.
    pub width: u32,
    pub primary: u32,
    pub center: u32,
    /// 802.11ac.
    pub vht: bool,
}

pub fn mhz_of(channel: u8) -> u32 {
    match channel as u32 {
        14 => 2484,
        c @ 1..=13 => 2407 + 5 * c,
        c => 5000 + 5 * c,
    }
}

/// How to join a network heard on `channel`; None: only the old way will do.
/// On 2.4 GHz always 20 MHz wide: the band has room for three such.
pub fn plan(ap: &Elements, channel: u8, ours: &Ours) -> Option<Plan> {
    let (cap, op) = (ap.ht_cap.as_ref()?, ap.ht_op.as_ref()?);
    if !ap.wmm {
        return None;
    }
    let primary = mhz_of(channel);
    let mut p = Plan { width: 20, primary, center: primary, vht: false };
    if channel <= 14 {
        return Some(p);
    }
    p.vht = ours.vht_cap.is_some() && ap.vht_op.is_some() && ap.vht_cap.as_ref().is_some_and(|c| u16::from_le_bytes([c[4], c[5]]) != 0xFFFF);
    // A second 20 MHz above or below, if any station may use it.
    let second = op[1] & 3;
    if ours.ht_cap & HT_WIDTH_40 == 0 || u16::from_le_bytes([cap[0], cap[1]]) & HT_WIDTH_40 == 0 || op[1] & 4 == 0 || !matches!(second, 1 | 3) {
        return Some(p);
    }
    p.width = 40;
    p.center = if second == 1 { primary + 10 } else { primary - 10 };
    let Some(v) = ap.vht_op.as_ref().filter(|v| p.vht && v[0] >= 1) else { return Some(p) };
    // The middle it gives may be that of 160 MHz (the old way of saying so):
    // our 80 is then the half that the 40 is in.
    let mut center = mhz_of(v[1]);
    if v[0] == 2 {
        center = if p.center < center { center - 40 } else { center + 40 };
    }
    if v[1] > 14 && matches!(p.center.abs_diff(center), 20) {
        (p.width, p.center) = (80, center);
    }
    Some(p)
}

/// How fast a network heard on `channel` at `signal` dBm is likely to be, in
/// kb/s on the air: to choose among access points, not to promise anything.
/// Twice the width takes in twice the noise, so it needs 3 dB more for the
/// same modulation, but carries twice as much. A card with one antenna gets
/// half, the same for all of them.
pub fn speed(ap: &Elements, channel: u8, signal: i8) -> u32 {
    /// What a 20 MHz channel hears of nothing at all, with the card's own noise.
    const NOISE: i32 = -92;
    /// Signal over noise that each modulation needs, in dB, and its bits for
    /// each subcarrier, in twelfths.
    const STEPS: [(i32, u32); 10] = [(2, 6), (5, 12), (9, 18), (11, 24), (15, 36), (18, 48), (20, 54), (25, 60), (29, 72), (31, 80)];
    // Whatever either of our cards could do.
    let any = Ours { ht_cap: HT_WIDTH_40, ampdu: (3, 5), streams: 2, vht_cap: Some(0) };
    // Subcarriers, what the width costs, the last step there is, streams.
    let (carriers, cost, last, streams) = match plan(ap, channel, &any) {
        None => (48, 0, 6, 1),
        Some(p) => {
            let (carriers, cost) = match p.width {
                80 => (234, 6),
                40 => (108, 3),
                _ => (52, 0),
            };
            let two = ap.ht_cap.is_some_and(|c| c[4] != 0);
            (carriers, cost, if !p.vht { 7 } else if p.width == 20 { 8 } else { 9 }, 1 + two as u32)
        }
    };
    let over = signal as i32 - NOISE - cost;
    let step = STEPS[..=last].iter().rev().find(|s| over >= s.0).map_or(0, |s| s.1);
    // 250,000 symbols a second.
    carriers * step * streams * 250 / 12
}

/// The rates of `streams` streams, all of them, in 802.11ac's form.
fn vht_map(streams: u8) -> u16 {
    (0..8).fold(0, |m, i| m | (if i < streams { 2 } else { NO_STREAM }) << (2 * i))
}

/// The elements an association request has beyond the old ones.
pub fn request(ours: &Ours, plan: &Plan) -> Vec<u8> {
    let mut f = Vec::new();
    let mut cap = ours.ht_cap;
    if plan.primary < 3000 {
        cap &= !(HT_WIDTH_40 | HT_SGI_40 | HT_DSSS_40);
    }
    f.extend_from_slice(&[45, 26]);
    f.extend_from_slice(&cap.to_le_bytes());
    f.push(ours.ampdu.0 | ours.ampdu.1 << 2);
    let mut mcs = [0u8; 16];
    mcs[..ours.streams.min(4) as usize].fill(0xFF);
    mcs[12] = 1; // we send with the same
    f.extend_from_slice(&mcs);
    f.extend_from_slice(&[0; 7]);
    if let (true, Some(cap)) = (plan.vht, ours.vht_cap) {
        f.extend_from_slice(&[191, 12]);
        f.extend_from_slice(&cap.to_le_bytes());
        let map = vht_map(ours.streams).to_le_bytes();
        f.extend_from_slice(&[map[0], map[1], 0, 0, map[0], map[1], 0, 0]);
    }
    f.extend_from_slice(&[221, 7, 0x00, 0x50, 0xF2, 2, 0, 1, 0]);
    f
}

/// 802.11ac with the access point.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PeerVht {
    pub cap: u32,
    /// The rates it receives (and so we send) and sends, two bits a stream,
    /// and the fastest of each (0: no such limit).
    pub rx: (u16, u16),
    pub tx: (u16, u16),
}

/// What the access point can do of what we can.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Peer {
    pub ht_cap: u16,
    pub ampdu: (u8, u8),
    /// The 802.11n rates (0 to 31) it receives.
    pub ht_rates: Vec<u8>,
    pub vht: Option<PeerVht>,
    pub streams: u8,
}

/// Going by its association reply. None: it takes us for an old station.
pub fn peer(ap: &Elements, ours: &Ours, plan: &Plan) -> Option<Peer> {
    let c = ap.ht_cap.as_ref()?;
    if !ap.wmm {
        return None;
    }
    let mut ht_cap = u16::from_le_bytes([c[0], c[1]])
        & (ours.ht_cap | !(HT_LDPC | HT_WIDTH_40 | HT_GREENFIELD | HT_SGI_20 | HT_SGI_40 | HT_DSSS_40));
    if ours.ht_cap & HT_TX_STBC == 0 {
        ht_cap &= !HT_RX_STBC;
    }
    if ours.ht_cap & HT_RX_STBC == 0 {
        ht_cap &= !HT_TX_STBC;
    }
    let mut ht_rates: Vec<u8> = (0..ours.streams.min(4) * 8).filter(|&i| c[3 + i as usize / 8] >> (i % 8) & 1 != 0).collect();
    if ht_rates.is_empty() {
        ht_rates.extend(0..8); // every station has these
    }
    let mut streams = ht_rates[ht_rates.len() - 1] / 8 + 1;
    let vht = ap.vht_cap.as_ref().zip(ours.vht_cap).filter(|_| plan.vht).and_then(|(v, own)| {
        let theirs = u32::from_le_bytes([v[0], v[1], v[2], v[3]]);
        let mut cap = theirs & (VHT_RX_LDPC | VHT_AMPDU | 3 << 28) | (theirs & 3).min(own & 3) | theirs & own & VHT_SGI_80;
        if own & VHT_TX_STBC != 0 {
            cap |= theirs & VHT_RX_STBC;
        }
        if own & VHT_RX_STBC != 0 {
            cap |= theirs & VHT_TX_STBC;
        }
        let mine = vht_map(ours.streams);
        let both = |map: u16| (0..8).fold(0, |m, i| {
            let (a, b) = (map >> (2 * i) & 3, mine >> (2 * i) & 3);
            m | (if a == NO_STREAM || b == NO_STREAM { NO_STREAM } else { a.min(b) }) << (2 * i)
        });
        let word = |at: usize| u16::from_le_bytes([v[at], v[at + 1]]);
        let rx = both(word(4));
        let n = (0..8).filter(|i| rx >> (2 * i) & 3 != NO_STREAM).max()? + 1;
        streams = n;
        Some(PeerVht { cap, rx: (rx, word(6) & 0x1FFF), tx: (both(word(8)), word(10) & 0x1FFF) })
    });
    Some(Peer { ht_cap, ampdu: (c[2] & 3, c[2] >> 2 & 7), ht_rates, vht, streams })
}

/// How a mode is told to people: "802.11ac, 80 MHz".
pub fn name(plan: Option<&Plan>) -> alloc::string::String {
    match plan {
        Some(p) => alloc::format!("802.11{}, {} MHz", if p.vht { "ac" } else { "n" }, p.width),
        None => alloc::string::String::from("802.11a/g, 54 Mb/s at most"),
    }
}
