//! The networks heard and what joining one takes, whichever card heard them:
//! beacons, which access point to join and how, and the frames that ask to.

use alloc::{format, string::String, vec, vec::Vec};

use super::ht;
use super::wifi_saved::{Band, Secret};
use super::wpa::Akm;

fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

/// A network heard while scanning.
#[derive(Clone)]
pub struct Bss {
    pub bssid: [u8; 6],
    pub ssid: Vec<u8>,
    pub channel: u8,
    pub signal: i8,
    pub privacy: bool,
    pub rsn: Option<Vec<u8>>,
    /// More on its security (the RSN extension element), of WPA3's.
    pub rsnx: Option<Vec<u8>>,
    pub wpa: bool,
    pub beacon_int: u16,
    pub capability: u16,
    pub rates: Vec<u8>,
    /// 802.11n and ac, as it announces them.
    pub newer: ht::Elements,
    pub last_seen: u64,
}

impl Bss {
    /// From a beacon or probe response (at least 36 bytes) heard on `phy_ch`.
    pub fn from_frame(frame: &[u8], signal: i8, phy_ch: u8) -> Self {
        let mut bssid = [0u8; 6];
        bssid.copy_from_slice(&frame[16..22]);
        let beacon_int = le16(frame, 32);
        let capability = le16(frame, 34);
        let mut bss = Bss {
            bssid, ssid: Vec::new(), channel: phy_ch, signal, privacy: capability & 0x10 != 0,
            rsn: None, rsnx: None, wpa: false, beacon_int, capability, rates: Vec::new(), newer: Default::default(), last_seen: crate::arch::time::now_ms(),
        };
        let mut o = 36;
        while o + 2 <= frame.len() {
            let (id, l) = (frame[o], frame[o + 1] as usize);
            let Some(v) = frame.get(o + 2..o + 2 + l) else { break };
            match id {
                // A hidden network's is empty, or as many zeros.
                0 if v.iter().any(|&c| c != 0) => bss.ssid = v.to_vec(),
                1 | 50 => bss.rates.extend_from_slice(v),
                3 if l >= 1 => bss.channel = v[0],
                48 => bss.rsn = Some(v.to_vec()),
                244 => bss.rsnx = Some(v.to_vec()),
                221 if v.starts_with(&[0x00, 0x50, 0xF2, 0x01]) => bss.wpa = true,
                _ => bss.newer.note(id, v),
            }
            o += 2 + l;
        }
        bss
    }

    pub fn security(&self) -> &'static str {
        match (&self.rsn, self.wpa, self.privacy) {
            (Some(rsn), _, _) if rsn_has_akm(rsn, 2) => "WPA2-PSK",
            (Some(rsn), _, _) if rsn_has_akm(rsn, 8) => "WPA3-SAE",
            (Some(_), _, _) => "WPA2-EAP",
            (None, true, _) => "WPA1",
            (None, false, true) => "WEP",
            _ => "open",
        }
    }

    /// It doesn't say its name: only who knows it can join.
    pub fn hidden(&self) -> bool {
        self.ssid.is_empty()
    }

    pub fn ssid_text(&self) -> String {
        if self.hidden() {
            return String::from("(hidden)");
        }
        self.ssid.iter().map(|&c| if (0x20..0x7F).contains(&c) { c as char } else { '?' }).collect()
    }
}

/// Add a network to scan results, or bring what is known of it up to date.
pub fn note_bss(results: &mut Vec<Bss>, bss: Bss) {
    if let Some(old) = results.iter_mut().find(|b| b.bssid == bss.bssid) {
        if old.ssid.is_empty() || !bss.ssid.is_empty() {
            *old = Bss { signal: old.signal.max(bss.signal), ..bss };
        }
    } else if results.len() < 128 {
        results.push(bss);
    }
}

/// An RSN element's AKM suite list contains 00-0F-AC:`akm`.
pub fn rsn_has_akm(rsn: &[u8], akm: u8) -> bool {
    // version(2) group(4) pairwise count(2) + 4n, AKM count(2) + 4m
    if rsn.len() < 8 {
        return false;
    }
    let np = le16(rsn, 6) as usize;
    let at = 8 + 4 * np;
    if rsn.len() < at + 2 {
        return false;
    }
    let na = le16(rsn, at) as usize;
    (0..na).any(|i| rsn.get(at + 2 + 4 * i..at + 6 + 4 * i) == Some(&[0x00, 0x0F, 0xAC, akm][..]))
}

/// `e` of an access point that has another name than the one looked for.
pub const OTHER_NAME: &str = "it has another name";
/// `e` of a network that is secured in another way than when it was kept.
pub const CHANGED: &str = "it is secured in another way than before";

/// How a network is joined.
#[derive(Clone)]
pub struct Access {
    /// None: open.
    pub akm: Option<Akm>,
    /// WPA2's key. WPA3 agrees on one with each access point (sae.rs).
    pub pmk: [u8; 32],
    /// WPA3's password.
    pub password: Vec<u8>,
    /// WPA3's newer way to start from the password ("hash to element").
    pub h2e: bool,
    /// What we say about it when asking to join: our RSN elements.
    pub ours: Vec<u8>,
    /// What the access point's beacon said, which it repeats under the keys.
    pub theirs: Vec<u8>,
    /// What joining it again takes.
    pub keep: Secret,
}

/// What joining `bss` takes with what is known of it. Err if it uses
/// something other than open, WPA2 or WPA3 Personal with AES, or less than
/// it did when it was kept: anyone can give a network a name.
pub fn security_for(bss: &Bss, secret: &Secret) -> Result<Access, String> {
    let akm = match bss.security() {
        "open" => None,
        "WPA2-PSK" => Some(Akm::Psk),
        "WPA3-SAE" => Some(Akm::Sae),
        other => return Err(format!("it uses {}, which VEILOS can't do", other)),
    };
    let mut access = Access { akm, pmk: [0; 32], password: Vec::new(), h2e: false, ours: Vec::new(), theirs: Vec::new(), keep: Secret::Open };
    let Some(akm) = akm else {
        return match secret {
            Secret::Open => Ok(access),
            _ => Err(String::from("it is open, not secured as it should be")),
        };
    };
    let rsn = bss.rsn.clone().unwrap_or_default();
    let group = rsn.get(2..6).unwrap_or(&[]);
    if group != [0x00, 0x0F, 0xAC, 0x04] {
        return Err(format!("its group cipher is {:02x?}, not AES-CCMP (set the router to AES)", group));
    }
    if !rsn_pairwise_has(&rsn, 4) {
        return Err(String::from("it doesn't offer AES-CCMP (set the router to AES)"));
    }
    match (akm, secret) {
        (_, Secret::Open) => return Err(String::from("it needs a password")),
        (Akm::Psk, Secret::Key(k)) => access.pmk = *k,
        (Akm::Psk, Secret::Password(p)) => {
            access.pmk = match super::wifi_saved::unhex_key(p) {
                Some(k) => k,
                None if (8..=63).contains(&p.len()) => super::wpa::pmk(p, &bss.ssid),
                None => return Err(String::from("a WPA2 password is 8 to 63 characters")),
            }
        }
        (Akm::Sae, Secret::Password(p) | Secret::Wpa3(p)) => access.password = p.clone(),
        // A key made for WPA2 is no use here; and what WPA3 kept safe isn't
        // to be guessed at from a WPA2 handshake.
        (Akm::Psk, Secret::Wpa3(_)) | (Akm::Sae, Secret::Key(_)) => return Err(String::from(CHANGED)),
    }
    // Version 1, group CCMP, 1 pairwise CCMP, 1 AKM.
    let mut ours = vec![48, 20, 1, 0, 0x00, 0x0F, 0xAC, 4, 1, 0, 0x00, 0x0F, 0xAC, 4, 1, 0, 0x00, 0x0F, 0xAC];
    match akm {
        Akm::Psk => {
            ours.extend_from_slice(&[2, 0, 0]); // PSK, capabilities 0
            access.keep = Secret::Key(access.pmk);
        }
        Akm::Sae => {
            if !matches!(rsn_group_management(&rsn), None | Some([0x00, 0x0F, 0xAC, 6])) {
                return Err(String::from("it protects its management frames in a way VEILOS can't"));
            }
            // SAE, protected management frames required, no PMKID, BIP-CMAC-128.
            ours.extend_from_slice(&[8, 0xC0, 0, 0, 0, 0x00, 0x0F, 0xAC, 6]);
            ours[1] = 26;
            access.h2e = bss.rsnx.as_ref().is_some_and(|x| x.first().is_some_and(|b| b & 1 << 5 != 0));
            if access.h2e {
                ours.extend_from_slice(&[244, 1, 1 << 5]);
            }
            access.keep = Secret::Wpa3(access.password.clone());
        }
    }
    access.ours = ours;
    for (id, e) in [(48, &bss.rsn), (244, &bss.rsnx)] {
        if let Some(e) = e {
            access.theirs.extend_from_slice(&[id, e.len() as u8]);
            access.theirs.extend_from_slice(e);
        }
    }
    Ok(access)
}

/// The cipher for group management frames an RSN element names, if it does.
fn rsn_group_management(rsn: &[u8]) -> Option<[u8; 4]> {
    let count = |at: usize| rsn.get(at..at + 2).map(|b| le16(b, 0) as usize);
    let akms = 8 + 4 * count(6)?;
    let pmkids = akms + 2 + 4 * count(akms)? + 2;
    let at = pmkids + 2 + 16 * count(pmkids)?;
    rsn.get(at..at + 4)?.try_into().ok()
}

/// The best access point called `ssid` among scan results: one on the band
/// chosen, if any is heard there, then the likely fastest (ht::speed), then
/// the loudest.
pub fn best_bss(results: &[Bss], ssid: &[u8], band: Band) -> Option<Bss> {
    // The exact name first; else one that differs only in case (the
    // terminal shows everything in capitals).
    let good = |b: &&Bss| (Band::of(b.channel) == band, ht::speed(&b.newer, b.channel, b.signal), b.signal);
    results.iter().filter(|b| b.ssid == ssid).max_by_key(good)
        .or_else(|| results.iter().filter(|b| b.ssid.eq_ignore_ascii_case(ssid)).max_by_key(good))
        .cloned()
}

/// Those to try for `ssid`, one after the other: the best, then up to two
/// more of the same name and security, should it be too far off after all.
/// One in `old_only` counts for what it does in the old mode.
pub fn ways_in(results: &[Bss], ssid: &[u8], band: Band, old_only: &[[u8; 6]]) -> Vec<Bss> {
    let Some(best) = best_bss(results, ssid, band) else { return Vec::new() };
    let mut ways: Vec<Bss> = results.iter()
        .filter(|b| b.ssid == best.ssid && b.security() == best.security()).cloned().collect();
    sort_ways(&mut ways, band, old_only);
    ways.truncate(3);
    ways
}

/// Hidden networks heard, any of which may be the one looked for (each is
/// asked): in the order `ways_in` has.
pub fn hidden_ways(results: &[Bss], band: Band, old_only: &[[u8; 6]]) -> Vec<Bss> {
    let mut ways: Vec<Bss> = results.iter().filter(|b| b.hidden()).cloned().collect();
    sort_ways(&mut ways, band, old_only);
    ways.truncate(HIDDEN_MOST);
    ways
}

/// Asking one takes a good part of a second.
const HIDDEN_MOST: usize = 12;

fn sort_ways(ways: &mut [Bss], band: Band, old_only: &[[u8; 6]]) {
    ways.sort_by_key(|b| {
        let old = old_only.contains(&b.bssid);
        let speed = if old { ht::speed(&Default::default(), b.channel, b.signal) } else { ht::speed(&b.newer, b.channel, b.signal) };
        core::cmp::Reverse((Band::of(b.channel) == band, speed, b.signal))
    });
}

/// After `e` from the access point `bss`: is another one worth trying? Not
/// for a wrong password, unless it was so faint that the keys may have been
/// lost on the way.
pub fn try_next(bss: &Bss, e: &str) -> bool {
    !e.contains("password") || bss.signal < -70
}

/// The body of an association request, but for 802.11n and ac (ht::request).
pub fn assoc_request(bss: &Bss, rsn_ie: &[u8]) -> Vec<u8> {
    let mut f = Vec::new();
    let mut cap: u16 = 0x0001 | 0x0020; // ESS, short preamble
    if bss.channel <= 14 {
        cap |= 0x0400; // short slot time
    }
    if bss.privacy {
        cap |= 0x0010;
    }
    f.extend_from_slice(&cap.to_le_bytes());
    f.extend_from_slice(&10u16.to_le_bytes()); // listen interval
    f.push(0);
    f.push(bss.ssid.len() as u8);
    f.extend_from_slice(&bss.ssid);
    let rates: Vec<u8> = if bss.rates.is_empty() {
        if bss.channel <= 14 { vec![0x82, 0x84, 0x8B, 0x96, 0x0C, 0x12, 0x18, 0x24, 0x30, 0x48, 0x60, 0x6C] }
        else { vec![0x8C, 0x12, 0x98, 0x24, 0xB0, 0x48, 0x60, 0x6C] }
    } else {
        bss.rates.clone()
    };
    f.push(1);
    f.push(rates.len().min(8) as u8);
    f.extend_from_slice(&rates[..rates.len().min(8)]);
    if rates.len() > 8 {
        f.push(50);
        f.push((rates.len() - 8) as u8);
        f.extend_from_slice(&rates[8..]);
    }
    f.extend_from_slice(rsn_ie);
    f
}

/// An RSN element's pairwise cipher list contains 00-0F-AC:`suite`.
fn rsn_pairwise_has(rsn: &[u8], suite: u8) -> bool {
    if rsn.len() < 8 {
        return false;
    }
    let n = le16(rsn, 6) as usize;
    (0..n).any(|i| rsn.get(8 + 4 * i..12 + 4 * i) == Some(&[0x00, 0x0F, 0xAC, suite][..]))
}

/// The body of a probe request: are you `ssid`? For one access point, which
/// if it is answers with its name.
pub fn probe_request(ssid: &[u8], channel: u8) -> Vec<u8> {
    let mut f = vec![0, ssid.len() as u8];
    f.extend_from_slice(ssid);
    if channel <= 14 {
        f.extend_from_slice(&[1, 8, 0x82, 0x84, 0x8B, 0x96, 0x0C, 0x12, 0x18, 0x24, 50, 4, 0x30, 0x48, 0x60, 0x6C]);
    } else {
        f.extend_from_slice(&[1, 8, 0x8C, 0x12, 0x98, 0x24, 0xB0, 0x48, 0x60, 0x6C]);
    }
    f
}

/// For an association refused for now (status 30): how long until it may be
/// asked again. The access point first makes sure that whom it has on its
/// list under our address isn't there any more. `elements`: the answer's.
pub fn try_again_after(elements: &[u8]) -> u64 {
    let mut o = 0;
    while let Some(&[id, l]) = elements.get(o..o + 2) {
        let v = elements.get(o + 2..o + 2 + l as usize).unwrap_or(&[]);
        if id == 56 && v.len() >= 5 && v[0] == 3 {
            // Time units of 1024 us.
            return u32::from_le_bytes([v[1], v[2], v[3], v[4]]).min(4000) as u64 * 1024 / 1000 + 20;
        }
        o += 2 + l as usize;
    }
    1000
}
