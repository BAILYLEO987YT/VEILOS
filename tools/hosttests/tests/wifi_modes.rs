//! 802.11n and ac: what is agreed on with an access point (ht.rs), received
//! frames put back in order (ampdu.rs), and finding the rate to send at
//! (rates.rs), against made-up access points and air.

use hosttests::drivers::net::ampdu::{packets, Reorder};
use hosttests::drivers::net::ht::{self, Elements, Ours};
use hosttests::drivers::net::rates::{self, Kind, Rates};

/// An Intel 7265's, as iwlwifi.rs says it.
const OURS: Ours = Ours { ht_cap: 0x11FE & !0x10, ampdu: (3, 5), streams: 2, vht_cap: Some(0x0380_01A0) };

fn element(id: u8, v: &[u8]) -> Vec<u8> {
    [&[id, v.len() as u8], v].concat()
}

/// A router with two streams on `channel`; `second`: 1 above, 3 below, 0 none;
/// `wide`: 802.11ac's width and two middles.
fn router(channel: u8, second: u8, wide: Option<[u8; 3]>) -> Elements {
    let mut cap = [0u8; 26];
    cap[..3].copy_from_slice(&[0xEF, 0x09, 0x17]);
    cap[3..5].fill(0xFF);
    let mut op = [0u8; 22];
    op[0] = channel;
    op[1] = second | if second != 0 { 4 } else { 0 };
    let mut v = [element(45, &cap), element(61, &op), element(221, &[0, 0x50, 0xF2, 2, 1, 1, 0])].concat();
    if let Some(w) = wide {
        v.extend(element(191, &[0xB2, 0x01, 0x80, 0x03, 0xFA, 0xFF, 0, 0, 0xFA, 0xFF, 0, 0]));
        v.extend(element(192, &[w[0], w[1], w[2], 0, 0]));
    }
    Elements::of(&v)
}

#[test]
fn channels() {
    // 100 to 112, whose middle is 106: each place in it.
    for (ch, second, center40) in [(100, 1, 5510), (104, 3, 5510), (108, 1, 5550), (112, 3, 5550)] {
        let p = ht::plan(&router(ch, second, Some([1, 106, 0])), ch, &OURS).unwrap();
        assert_eq!((p.width, p.center, p.vht), (80, 5530, true));
        let p = ht::plan(&router(ch, second, Some([0, 0, 0])), ch, &OURS).unwrap();
        assert_eq!((p.width, p.center, p.vht), (40, center40, true));
        // 160 MHz, said in the old way: our half.
        let p = ht::plan(&router(ch, second, Some([2, 114, 0])), ch, &OURS).unwrap();
        assert_eq!((p.width, p.center), (80, 5530));
    }
    let p = ht::plan(&router(6, 1, None), 6, &OURS).unwrap();
    assert_eq!((p.width, p.center, p.vht), (20, 2437, false));
    let p = ht::plan(&router(36, 0, None), 36, &OURS).unwrap();
    assert_eq!((p.width, p.center, p.vht), (20, 5180, false));
    assert!(ht::plan(&Elements::default(), 36, &OURS).is_none());
}

#[test]
fn agreed() {
    let ap = router(100, 1, Some([1, 106, 0]));
    let plan = ht::plan(&ap, 100, &OURS).unwrap();
    // What is asked for reads back as what it was made from.
    let asked = ht::request(&OURS, &plan);
    let peer = ht::peer(&Elements::of(&asked), &OURS, &plan).unwrap();
    assert_eq!((peer.streams, peer.ampdu, peer.ht_rates.len()), (2, (3, 5), 16));
    let peer = ht::peer(&ap, &OURS, &plan).unwrap();
    let r = rates::newer(&peer, &plan, true);
    assert_eq!(r.len(), 20);
    assert_eq!(r[19].kind, Kind::Vht(9, 2));
    assert!((866_000..867_500).contains(&r[19].kbps), "{}", r[19].kbps);
    let plan = ht::plan(&router(6, 0, None), 6, &OURS).unwrap();
    let r = rates::newer(&ht::peer(&router(6, 0, None), &OURS, &plan).unwrap(), &plan, false);
    assert_eq!((r.len(), r[15].kind, r[15].kbps), (16, Kind::Ht(15), 130_000));
}

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

/// An access point sending through air that loses frames, and sending those
/// again, keeping within a window of 64: all arrive once and in order.
#[test]
fn in_order() {
    let mut rng = Rng(7);
    for start in [0u16, 4090, 2047] {
        let mut r = Reorder::new(start, 64);
        let total = 20_000u32;
        let (mut first, mut acked) = (0u32, vec![false; total as usize]);
        let (mut out, mut now) = (Vec::new(), 0);
        while first < total {
            for n in first..(first + 64).min(total) {
                if !acked[n as usize] && rng.below(4) != 0 {
                    let sn = (start as u32 + n) as u16 & 0xFFF;
                    r.put(sn, n, now, &mut out);
                    // Its acknowledgement gets lost, sometimes: sent again.
                    acked[n as usize] = rng.below(10) != 0;
                }
            }
            while first < total && acked[first as usize] {
                first += 1;
            }
            now += 1;
            r.tick(now, &mut out);
        }
        assert!(out.iter().copied().eq(0..total));
    }
}

#[test]
fn gaps() {
    let mut out = Vec::new();
    let mut r = Reorder::new(4094, 64);
    for sn in [4095, 0, 1, 3] {
        r.put(sn, sn, 0, &mut out);
    }
    r.tick(99, &mut out);
    assert!(out.is_empty());
    r.tick(100, &mut out); // 4094 never comes
    assert_eq!(out, [4095, 0, 1]);
    r.tick(150, &mut out);
    assert_eq!(out.len(), 3);
    r.skip_to(3, 150, &mut out); // the access point gave up on 2
    assert_eq!(out, [4095, 0, 1, 3]);
    r.put(2, 2, 160, &mut out); // too late
    r.put(500, 500, 160, &mut out); // far ahead: the window goes with it
    r.put(437, 437, 160, &mut out);
    assert_eq!(out, [4095, 0, 1, 3, 437]);
    r.rest(&mut out);
    assert_eq!(out, [4095, 0, 1, 3, 437, 500]);
}

#[test]
fn several_packets() {
    let part = |n: usize| [&[1; 6][..], &[2; 6], &(n as u16).to_be_bytes(), &vec![n as u8; n]].concat();
    let mut body = part(61);
    body.resize(body.len().next_multiple_of(4), 0);
    body.extend(part(20));
    let got: Vec<_> = packets(&body).map(|(to, from, d)| (to, from, d.len())).collect();
    assert_eq!(got, [([1; 6], [2; 6], 61), ([1; 6], [2; 6], 20)]);
    assert_eq!(packets(&body[..80]).count(), 1);
}

/// How well the rates get through where `reach` is the fastest that nearly
/// always does: from there it falls off.
fn air(kbps: u32, reach: u32) -> f64 {
    let over = kbps as f64 / reach as f64;
    if over <= 1.0 { 0.97 } else { (0.97 - (over - 1.0) * 2.5).max(0.0) }
}

/// (part of what the best rate would have moved, rate changes)
fn send(r: &mut Rates, all: &[rates::Rate], reach: impl Fn(u64) -> u32, ms: std::ops::Range<u64>) -> (f64, u32) {
    let mut rng = Rng(3);
    let (mut moved, mut most, mut changes) = (0.0, 0.0, 0);
    for now in ms {
        let rate = r.current();
        // Each ms: as many frames of 12,000 bits as fit.
        let n = (rate.kbps / 12_000).max(1);
        let p = air(rate.kbps, reach(now));
        let good = (0..n).filter(|_| rng.below(1000) < (p * 1000.0) as u64).count() as u32;
        r.count(rate, n, good);
        moved += rate.kbps as f64 * good as f64 / n as f64;
        most += all.iter().map(|x| x.kbps as f64 * air(x.kbps, reach(now))).fold(0.0, f64::max);
        changes += r.choose(now) as u32;
    }
    (moved / most, changes)
}

#[test]
fn finds_the_rate() {
    let ap = router(100, 1, Some([1, 106, 0]));
    let plan = ht::plan(&ap, 100, &OURS).unwrap();
    let ac = rates::newer(&ht::peer(&ap, &OURS, &plan).unwrap(), &plan, true);
    let old = rates::old(&[12, 18, 24, 36, 48, 72, 96, 108]);
    for (list, reaches) in [(&ac, &[40_000, 150_000, 300_000, 500_000, 900_000][..]), (&old, &[6_000, 24_000, 54_000][..])] {
        for &reach in reaches {
            for start in [0, 1_000_000] {
                let mut r = Rates::new(list.clone(), start, 0);
                send(&mut r, list, |_| reach, 0..5_000);
                let (part, _) = send(&mut r, list, |_| reach, 5_000..25_000);
                assert!(part > 0.88, "reach {reach} from {start}: {part:.2}");
            }
        }
    }
    // Down when the PC is carried off, and up again when it comes back.
    let mut r = Rates::new(ac.clone(), 0, 0);
    let reach = |now: u64| if (20_000..40_000).contains(&now) { 60_000 } else { 600_000 };
    send(&mut r, &ac, reach, 0..20_000);
    let (part, _) = send(&mut r, &ac, reach, 21_000..40_000);
    assert!(part > 0.8, "far: {part:.2}");
    send(&mut r, &ac, reach, 40_000..50_000);
    let (part, _) = send(&mut r, &ac, reach, 50_000..70_000);
    assert!(part > 0.85, "back: {part:.2}");
}

/// Which access point of one name to join: what the test PC heard, among others.
#[test]
fn likely_speed() {
    let wide = |signal| ht::speed(&router(100, 1, Some([1, 106, 0])), 100, signal);
    let narrow = |signal| ht::speed(&router(6, 0, None), 6, signal);
    let old = |ch, signal| ht::speed(&Elements::default(), ch, signal);
    // Under a desk: 5 GHz at -72 dBm, 2.4 GHz at -46.
    assert_eq!((wide(-72), narrow(-46)), (234_000, 130_000));
    assert!(wide(-77) > narrow(-46) && wide(-82) < narrow(-46));
    // At the end of the garden 2.4 GHz is all there is.
    assert!(wide(-86) < narrow(-80));
    assert_eq!((wide(-40), old(36, -40), old(36, -127)), (780_000, 54_000, 0));
    // Louder is never slower.
    for s in -127..0 {
        assert!(wide(s) <= wide(s + 1) && narrow(s) <= narrow(s + 1) && old(1, s) <= old(1, s + 1));
    }
}

#[test]
fn bands_kept() {
    use hosttests::drivers::net::wifi_saved::{bands_text, parse, parse_bands, text, Band, Saved, Secret};
    let nets = [Saved { ssid: b"Home".to_vec(), secret: Secret::Key([7; 32]), hidden: true }, Saved { ssid: b"Cafe".to_vec(), secret: Secret::Open, hidden: false }];
    let bands = [(b"Home".to_vec(), Band::High), (b"Cafe".to_vec(), Band::Any), (vec![0xFF, 0], Band::Low)];
    let file = text(&nets) + &bands_text(&bands);
    // Neither list minds the other's lines: an older VEILOS still reads its own.
    assert_eq!(parse(file.as_bytes()), nets);
    assert_eq!(parse_bands(file.as_bytes()), [bands[0].clone(), bands[2].clone()]);
    assert!(parse_bands(b"VWIFI1\nband=41 6\nband=4 5\nband=41\n").is_empty() && parse_bands(b"band=41 5\n").is_empty());
}
