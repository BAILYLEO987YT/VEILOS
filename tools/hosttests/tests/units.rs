//! What each parser makes of well-formed input, against published vectors
//! or values worked out independently.

use hosttests::fs::{block, exfat, fat, ntfs, vfs::{FileSystem, FileType}};
use hosttests::{images, targets::repo};

fn hex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

// -----| getting a browser |-----

#[test]
fn brave_signature() {
    use hosttests::sys::browser::pgp::*;
    use hosttests::targets::{BRAVE_ASC, BRAVE_KEYS, BRAVE_SHA256};
    // Brave's own, of its release 1.101.68.
    let all = keys(BRAVE_KEYS).unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(verify(BRAVE_SHA256, BRAVE_ASC, &all), Ok(()));
    // Not of anything else, down to a bit.
    for i in 0..BRAVE_SHA256.len() {
        let mut bad = BRAVE_SHA256.to_vec();
        bad[i] ^= 1;
        assert_eq!(verify(&bad, BRAVE_ASC, &all), Err(Fault::Wrong));
    }
    // Nor another signature: what isn't signed of it is the key's short
    // number, the start of the hash and the armour's checksum.
    let text = std::str::from_utf8(BRAVE_ASC).unwrap();
    let from = text.find("\n\n").unwrap() + 2;
    let (mut refused, mut taken) = (0, 0);
    for i in from..text.rfind("\n=").unwrap() {
        if BRAVE_ASC[i] == b'\n' {
            continue;
        }
        let mut bad = BRAVE_ASC.to_vec();
        bad[i] = if bad[i] == b'A' { b'B' } else { b'A' };
        if verify(BRAVE_SHA256, &bad, &all).is_err() { refused += 1 } else { taken += 1 }
    }
    assert!(taken <= 18 && refused > 700, "{taken} {refused}");
    for cut in 0..text.rfind("\n=").unwrap() {
        assert!(verify(BRAVE_SHA256, &BRAVE_ASC[..cut], &all).is_err());
    }
    // By a key that isn't there; and by one under another's name.
    let others: String = BRAVE_KEYS.lines().filter(|l| !l.starts_with("B840")).map(|l| format!("{l}\n")).collect();
    assert_eq!(verify(BRAVE_SHA256, BRAVE_ASC, &keys(&others).unwrap()), Err(Fault::UnknownKey("B840107020F8BED83CF7696DEDC0814C91A8144D".into())));
    let swapped = others.replace("10A714FCA3C829A605E686A5C479D18E038EAF42", "B840107020F8BED83CF7696DEDC0814C91A8144D");
    assert_eq!(verify(BRAVE_SHA256, BRAVE_ASC, &keys(&swapped).unwrap()), Err(Fault::Wrong));
    assert!(keys("nonsense").is_none());
}

#[test]
fn brave_releases() {
    use hosttests::sys::browser::release::*;
    use hosttests::targets::BRAVE_SHA256;
    const BASE: &str = "https://github.com/brave/brave-browser/releases/";
    let v = Version::from_page(BASE, "https://github.com/brave/brave-browser/releases/tag/v1.101.68").unwrap();
    assert_eq!(v, Version(1, 101, 68));
    assert!(v > Version(1, 99, 200) && v < Version(1, 102, 0) && v < Version(2, 0, 0));
    assert_eq!(v.address(BASE, &v.package()), "https://github.com/brave/brave-browser/releases/download/v1.101.68/brave-v1.101.68-win32-x64.zip");
    assert_eq!(Version::from_page(BASE, "https://example.com/tag/v1.2.3"), None);
    for bad in ["1.2", "1.2.3.4", "1.2.3/../x", "01.2.3", "+1.2.3", "1.2.99999999999", "1..3", ""] {
        assert_eq!(Version::from_page(BASE, &format!("{BASE}tag/v{bad}")), None, "{bad}");
    }
    let hash = checksum(BRAVE_SHA256, &v.package()).unwrap();
    assert_eq!(hash[..], hex("3b0d195a71f5264e5bd22195adc22cd7d97ec1189b217d6e9c1a7b1dab6db891"));
    // Signed, but another release's.
    assert_eq!(checksum(BRAVE_SHA256, &Version(1, 101, 69).package()), None);
    let r = Record { version: v, installed: 1_798_500_000 };
    assert_eq!(Record::parse(r.text().as_bytes()), Some(r.clone()));
    // One that wasn't finished.
    assert_eq!(Record::parse(&r.text().as_bytes()[..r.text().len() - 4]), None);
}

// -----| Wi-Fi |-----

#[test]
fn wpa_published_vectors() {
    use hosttests::drivers::net::wpa::*;
    // IEEE 802.11-2016 J.4.2.
    assert_eq!(pmk(b"password", b"IEEE")[..], hex("f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e"));
    assert_eq!(pmk(b"ThisIsAPassword", b"ThisIsASSID")[..], hex("0dc0d6eb90555ed6419756b9a15ec3e3209b63df707dd508d14581f8982721af"));
    // RFC 2202, HMAC-SHA1 cases 1 and 2.
    assert_eq!(hmac_sha1(&[0x0B; 20], &[b"Hi ", b"There"])[..], hex("b617318655057264e28bc0b6fb378c8ef146be00"));
    assert_eq!(hmac_sha1(b"Jefe", &[b"what do ya want for nothing?"])[..], hex("effcdf6ae5eb2fa2d27416d5f184df9c259a7c79"));
    // IEEE 802.11's PRF-512 test.
    assert_eq!(prf(&[0x0B; 20], b"prefix", b"Hi There", 64), hex("bcd4c650b30b9684951829e0d75f9d54b862175ed9f00606e17d8da35402ffee75df78c3d31e0f889f012120c0862beb67753e7439ae242edb8373698356cf5a"));
    // RFC 3394 4.1.
    let kek: [u8; 16] = core::array::from_fn(|i| i as u8);
    let wrapped = hex("1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5");
    assert_eq!(aes_unwrap(&kek, &wrapped).unwrap(), hex("00112233445566778899aabbccddeeff"));
    for i in 0..wrapped.len() {
        let mut bad = wrapped.clone();
        bad[i] ^= 1;
        assert_eq!(aes_unwrap(&kek, &bad), None);
    }
    assert!(self_test());
}

#[test]
fn wifi_signal() {
    use hosttests::drivers::net::signal::*;
    assert_eq!([-30, -55, -56, -67, -68, -78, -79, -128].map(bars), [4, 4, 3, 3, 2, 2, 1, 1]);
    // Near a step it stays as it was, past it it follows.
    assert_eq!((bars_after(4, -56), bars_after(3, -54), bars_after(4, -58), bars_after(3, -52)), (4, 3, 3, 4));
    assert_eq!((bars_after(0, -40), bars_after(4, -90)), (4, 1));
    let mut l = Level::new(-50);
    l.hear(-90);
    assert_eq!(l.dbm(), -55); // one odd frame
    for _ in 0..60 { l.hear(-80); }
    assert!((-80..=-79).contains(&l.dbm()), "{l:?}");
    // Not measured.
    for d in [0, 5, -100, -128] { l.hear(d); }
    assert!((-80..=-79).contains(&l.dbm()), "{l:?}");
}

/// A cable network card with no cable in: off after 75 s, on for a cable.
#[test]
fn unused_network_card() {
    use hosttests::drivers::net::unused::{Do::{self, *}, Phase, Watch};
    // Every second (or 100 ms while it looks): what it's told to do, and when.
    let run = |w: &mut Watch, from: u64, to: u64, sign: &dyn Fn(Phase, u64) -> bool| -> Vec<(u64, Do)> {
        let (mut t, mut out) = (from, Vec::new());
        while t <= to {
            let d = w.step(t, sign(w.phase(), t));
            if d != Nothing { out.push((t, d)); }
            t += if w.phase() == Phase::Looking { 100 } else { 1_000 };
        }
        out
    };
    // In use, then the cable comes out at 60 s.
    let mut w = Watch::new(0);
    assert_eq!(run(&mut w, 0, 140_000, &|p, t| p == Phase::On && t < 60_000), [(134_000, TurnOff)]);
    // Never a cable: it looks each minute, for 6 s; the tenth time for 75.
    let mut w = Watch::new(0);
    let did = run(&mut w, 0, 900_000, &|_, _| false);
    assert_eq!(did[..5], [(75_000, TurnOff), (135_000, Look), (141_000, TurnOff), (201_000, Look), (207_000, TurnOff)]);
    assert_eq!(did[19..21], [(729_000, Look), (804_000, TurnOff)]);
    // Or at once, for long, when someone wants to know.
    let mut w = Watch::new(0);
    run(&mut w, 0, 80_000, &|_, _| false);
    w.wanted();
    assert_eq!(run(&mut w, 81_000, 160_000, &|_, _| false), [(81_000, Look), (156_000, TurnOff)]);
    // The card says there's a cable at 90 s: seen at once, the link 2 s later.
    let mut w = Watch::new(0);
    assert_eq!(run(&mut w, 0, 120_000, &|p, t| t >= if p == Phase::Off { 90_000 } else { 92_000 }), [(75_000, TurnOff), (90_000, Look), (92_000, Use)]);
    assert!(w.said() && w.phase() == Phase::On);
    // A card that doesn't say: found when it looks.
    let mut w = Watch::new(0);
    assert_eq!(run(&mut w, 0, 136_000, &|p, t| p != Phase::Off && t >= 90_000), [(75_000, TurnOff), (135_000, Look), (135_100, Use)]);
    assert!(!w.said());
    // It can't be set up again: tried again at the next look, not each second.
    w.failed(136_000);
    assert_eq!(run(&mut w, 137_000, 200_000, &|_, _| true), [(196_000, Look), (196_100, Use)]);
    // One that always says so, with no cable: believed once, not each second.
    let mut w = Watch::new(0);
    assert_eq!(run(&mut w, 0, 150_000, &|p, _| p == Phase::Off), [(75_000, TurnOff), (76_000, Look), (82_000, TurnOff), (142_000, Look), (148_000, TurnOff)]);
}

/// Two PCs, a cable between them, and cards that neither say nor answer
/// while they're off: whenever it's plugged in, both find it.
#[test]
fn unused_network_cards_find_each_other() {
    use hosttests::drivers::net::unused::{Do, Phase, Watch};
    let mut longest = 0;
    for later in (0..66_000).step_by(3_000) {
        for plugged in (100_000..1_000_000).step_by(37_000) {
            let mut pc = [Watch::new(0), Watch::new(later)];
            // How long both have been on with the cable in: 3 s for a link.
            let (mut both, mut t, mut used) = (0, later, [false; 2]);
            while used != [true; 2] {
                let on = t >= plugged && pc.iter().all(|w| w.phase() != Phase::Off);
                both = if on { both + 100 } else { 0 };
                for (w, used) in pc.iter_mut().zip(&mut used) {
                    let looks = w.phase() == Phase::Looking;
                    if looks || t % 1_000 == 0 {
                        let up = both >= 3_000 && w.phase() != Phase::Off;
                        *used |= w.step(t, up) == Do::Use || up && w.phase() == Phase::On;
                    }
                }
                t += 100;
                assert!(t < plugged + 1_000_000, "never: {later} {plugged}");
            }
            longest = longest.max(t - plugged);
        }
    }
    assert!(longest < 13 * 60_000, "{longest}");
    eprintln!("longest: {} s", longest / 1000);
}

/// How full the display's buffer is kept for each wait for memory.
#[test]
fn screen_watermarks() {
    use hosttests::gfx::watermarks::*;
    // A byte each; none above a level that isn't there; 2 us more if level
    // 0 has none.
    assert_eq!(waits([0x0A06_0402, 0x2814_1410]), [2, 4, 6, 10, 16, 20, 20, 40]);
    assert_eq!(waits([0x0A06_0400, 0x2800_1410]), [2, 6, 8, 12, 18, 22, 0, 0]);
    // A laptop's panel at 60 Hz: 1366 x 768 in 1560 x 800, 32 bits a pixel.
    let mut p = Picture { pixels: 74_880, line: 1560, blank_lines: 32, width: 1366, bytes_per_pixel: 4, tiled: false };
    let w = [2, 19, 34, 34, 70, 90, 90, 110];
    let on = |lines: u32, blocks: u32| 1 << 31 | lines << 14 | blocks;
    // Level 1: 19 us x 74.88 x 4 / 512 = 11.1, so 12 + 2; under one line
    // (20.8 us, 11 + 1 blocks), so in blocks. Level 2: 34 us is 19.9 in
    // blocks, 24 in lines; the lower. And so on.
    assert_eq!(levels(&p, &w, 0, on(0, 3), 860), [on(1, 14), on(2, 22), on(2, 22), on(4, 43), on(5, 55), on(5, 55), on(6, 67)]);
    // Little of the buffer: only the levels that fit, with one block over.
    assert_eq!(levels(&p, &w, 0, on(0, 3), 55), [on(1, 14), on(2, 22), on(2, 22), on(4, 43), 0, 0, 0]);
    assert_eq!(levels(&p, &w, 0, on(0, 3), 0), [0; 7]);
    // Never less than the level below.
    assert_eq!(levels(&p, &w, 0, on(0, 30), 860)[..3], [on(1, 30), on(2, 30), on(2, 30)]);
    // A pause between frames too short for the longest: 110 us is 6 lines.
    p.blank_lines = 6;
    assert_eq!(levels(&p, &w, 0, on(0, 3), 860)[4..], [on(5, 55), on(5, 55), 0]);
    p.pixels = 0;
    assert_eq!(levels(&p, &w, 0, on(0, 3), 860), [0; 7]);
}

#[test]
fn wifi_networks_kept() {
    use hosttests::drivers::net::wifi_saved::*;
    let all = vec![
        Saved { ssid: b"Home network".to_vec(), secret: Secret::Key([0xA5; 32]), hidden: false },
        Saved { ssid: vec![0, b'\n', b' ', 0xFF], secret: Secret::Open, hidden: true },
        Saved { ssid: b"New router".to_vec(), secret: Secret::Wpa3("pass w\u{f6}rd\n".as_bytes().to_vec()), hidden: true },
    ];
    let file = text(&all);
    assert_eq!(parse(file.as_bytes()), all);
    // Cut short anywhere: never a network with less security than it had.
    for n in 0..file.len() {
        for s in parse(&file.as_bytes()[..n]) {
            assert!(all.iter().any(|a| a.ssid == s.ssid && a.secret == s.secret), "{n}: {s:?}");
        }
    }
    // Damaged lines are left out, and names of no or too many bytes.
    for bad in ["net=41 ope", "net=4 open", "net= open", "net=41 a5", "net=zz open", "41 open", "sae=41 ", "sae=41 6", "sae=41 open", "sae=41"] {
        assert_eq!(parse(format!("VWIFI1\n{bad}\nnet=42 open\n").as_bytes()), [Saved { ssid: b"B".to_vec(), secret: Secret::Open, hidden: false }], "{bad}");
    }
    assert!(parse(format!("VWIFI1\nnet={} open\n", "41".repeat(33)).as_bytes()).is_empty());
    assert!(parse(b"net=41 open\n").is_empty() && parse(&[0xFF; 40]).is_empty());
    // A password as typed isn't kept, nor shown in a log.
    let typed = Saved { ssid: b"A".to_vec(), secret: Secret::Password(b"horse".to_vec()), hidden: false };
    assert!(parse(text(&[typed.clone()]).as_bytes()).is_empty() && !format!("{typed:?} {all:?}").contains("104"));
    // The key is the one the password makes.
    let k = hosttests::drivers::net::wpa::pmk(b"password", b"IEEE");
    assert_eq!(unhex_key(hex(&k).as_bytes()), Some(k));
}

#[test]
fn wpa_group_key() {
    use hosttests::drivers::net::wpa::find_gtk;
    let kde = [&[0x30, 1, 9, 0xDD, 22, 0x00, 0x0F, 0xAC, 0x01, 2, 0][..], &[7; 16], &[0xDD, 0, 0]].concat();
    assert_eq!(find_gtk(&kde), Some((2, vec![7; 16])));
    assert_eq!(find_gtk(&kde[..20]), None);
}

#[test]
fn wpa_handshake() {
    use hosttests::{drivers::net::wpa::{mic_ok, Akm}, targets::AccessPoint};
    let mut ap = AccessPoint::new(Akm::Psk);
    let gtk = |k: u8| [&[0xDD, 22, 0x00, 0x0F, 0xAC, 0x01, 1, 0][..], &[k; 16]].concat();
    // Message 3 before 1 is for nobody.
    let early = ap.frame(0x13CA, 1, &ap.wrap(&gtk(7)));
    assert!(ap.station.handle(&early).is_none());
    // 1: answered with ours, signed.
    let m1 = ap.frame(0x008A, 1, &[]);
    let s = ap.station.handle(&m1).unwrap();
    assert!(ap.station.begun() && mic_ok(Akm::Psk, &s.reply.unwrap(), &ap.keys.kck) && s.tk.is_none());
    // 3 from one without the password: refused, no keys.
    let mut forged = ap.frame(0x13CA, 2, &ap.wrap(&gtk(7)));
    forged[90] ^= 1;
    assert!(ap.station.handle(&forged).is_none_or(|s| s.tk.is_none() && s.gtk.is_none() && s.reply.is_none()));
    // 3: both keys.
    let m3 = ap.frame(0x13CA, 2, &ap.wrap(&gtk(7)));
    let s = ap.station.handle(&m3).unwrap();
    assert_eq!((s.tk, s.gtk), (Some(ap.keys.tk), Some((1, vec![7; 16]))));
    assert!(mic_ok(Akm::Psk, &s.reply.unwrap(), &ap.keys.kck));
    // Played again (the KRACK attack): nothing is installed a second time.
    assert!(ap.station.handle(&m3).is_none());
    // A new group key.
    let g = ap.frame(0x1382, 3, &ap.wrap(&gtk(9)));
    let s = ap.station.handle(&g).unwrap();
    assert_eq!((s.tk, s.gtk), (None, Some((1, vec![9; 16]))));
}

#[test]
fn wpa3_published_vectors() {
    use hosttests::drivers::net::{pmf::*, sae::*, wpa::cmac};
    use p256::elliptic_curve::sec1::ToEncodedPoint;
    // RFC 4493 4, examples 1 to 4.
    let k: [u8; 16] = hex("2b7e151628aed2a6abf7158809cf4f3c").try_into().unwrap();
    let m = hex("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e5130c81c46a35ce411e5fbc1191a0a52eff69f2445df4f9b17ad2b417be66c3710");
    for (n, tag) in [(0, "bb1d6929e95937287fa37d129b756746"), (16, "070a16b46b4d4144f79bdd9dd04a287c"), (40, "dfa66747de9ae63030ca32611497c827"), (64, "51f0bebf7e3b9d92fc49741779363cfe")] {
        assert_eq!(cmac(&k, &m[..n])[..], hex(tag), "{n}");
    }
    // IEEE 802.11-2020 J.10: hunting and pecking, then both sides' keys.
    let (a, b) = ([0x4d, 0x3f, 0x2f, 0xff, 0xe3, 0x87], [0xa5, 0xd8, 0xaa, 0x95, 0x8e, 0x3c]);
    let mut random = [
        hex("992465fd3daa3c60aa6565b7f62a2a7f2e12dd12f198faf4fbed89d7ff1ace94"),
        hex("9507a90f777a044d6a0830b91ea3d5dd70bece44e1acffb86983b5e1bf9fb322"),
    ].into_iter();
    let mut sae = Sae::new(hunt(b"mekmitasdigoat", &a, &b).unwrap(), false, &mut |out| out.copy_from_slice(&random.next().unwrap()));
    assert_eq!(sae.commit(None)[6..], hex("13002e2c0f0db52440ad146d967114ce005ce1eab0aa2c2e5c2871b774f6c2575c65d5ad9e00829707aa36ba8b859738fc961d08243505f47c035376d7ac4bc8d7b95083bf43827d0fc31ed778dd3671fd21a46d1091d64b6f9a1e1272621325dbe1"));
    let theirs = hex("1300591b96f3397fb945100848e7b550543b6720d88337ee93fc49fd6df7e08b5223e71b9bb048d3873f20556953a96c91536fd8ee6ca9b4a68a148b056a909be03e83ae208f60f8ef55378580 74db06687032399862999b511e0a1552a5fea317c2".replace(' ', "").as_str());
    sae.take_commit(&theirs).unwrap();
    // Its confirm, made with the vector's key: ours must take it, and give
    // the vector's key.
    let kck = hex("1e733f6d9bd53256287304338831b09a39406d121017073a5c30db36f36cb81a");
    let ours = sae.confirm().unwrap();
    let commit = sae.commit(None);
    let sign = |parts: &[&[u8]]| {
        use hmac::Mac;
        let mut m = hmac::Hmac::<sha2::Sha256>::new_from_slice(&kck).unwrap();
        for p in parts { m.update(p) }
        m.finalize().into_bytes().to_vec()
    };
    assert_eq!(ours[8..], sign(&[&[1, 0], &commit[8..], &theirs[2..]]));
    let mut confirm = [&[1, 0][..], &sign(&[&[1, 0], &theirs[2..], &commit[8..]])].concat();
    assert_eq!(sae.take_confirm(&confirm).unwrap()[..], hex("4e4dfab1a2dd8ac1a91790f953faaa452ae5c6873ab75b63605ba663f8a7fe59"));
    confirm[9] ^= 1;
    assert_eq!(sae.take_confirm(&confirm), None);
    // Ours sent back, a scalar of 1, a point that isn't on the curve.
    for bad in [commit[6..].to_vec(), [&theirs[..2], &[0; 31], &[1], &theirs[34..]].concat(), [&theirs[..97], &[0]].concat()] {
        assert_eq!(sae.take_commit(&bad), None);
    }
    // The same annex: hash to element (its password identifier goes after the
    // password).
    let pt = hash_to_element(b"mekmitasdigoatpsk4internet", b"byteme");
    let p = for_addresses(&pt, &[0x00, 0x09, 0x5b, 0x66, 0xec, 0x1e], &[0x00, 0x0b, 0x6b, 0xd9, 0x02, 0x46]);
    assert_eq!(p.to_affine().to_encoded_point(false).as_bytes()[1..], hex("c93049b9e64000f848201649e999f2b5c22dea69b5632c9df4d633b8aa1f6c1e73634e94b53d82e7383a8d258199d9dc1a5ee8269d060382ccbf33e614ff59a0"));
    // Frames protected as sent, and back.
    let f = [&[0xD0, 0][..], &[1; 22], &[8, 1, 5, 6]].concat();
    let p = protect(&f, 0x0605_0403_0201);
    assert_eq!((p[1], &p[24..32], body(&[&p[..], &[0; 8]].concat(), true)), (0x40, &[1, 2, 0, 0x20, 3, 4, 5, 6][..], &[8, 1, 5, 6][..]));
}

#[test]
fn wpa3_sent_off() {
    use hosttests::drivers::net::{pmf::*, wpa::cmac};
    let key = [7; 16];
    let mut g = Guard::default();
    g.set((4, [0; 6], key));
    let signed = |n: u8, key: &[u8; 16]| {
        let mut f = [&[0xC0, 0, 0, 0][..], &[0xFF; 6], &[2; 12], &[0, 0, 2, 0, 76, 16, 4, 0, n, 0, 0, 0, 0, 0], &[0; 8]].concat();
        let m = cmac(key, &[&f[..2], &f[4..22], &f[24..]].concat());
        let at = f.len() - 8;
        f[at..].copy_from_slice(&m[..8]);
        f
    };
    // One from the access point; the same played again; one from someone else.
    assert!(g.believe(&signed(1, &key), false, 100));
    assert!(!g.believe(&signed(1, &key), false, 100));
    // Now it is asked, and answers in time.
    let Do::Send(q) = g.tick(100) else { panic!() };
    assert_eq!((q[0], q[1], g.tick(150)), (8, 0, Do::Nothing));
    assert!(matches!(g.tick(301), Do::Send(_)));
    g.action(&[8, 1, q[2], q[3]], false); // not from the access point
    assert!(matches!(g.tick(600), Do::Send(_)));
    g.action(&[8, 1, q[2], q[3]], true);
    assert_eq!(g.tick(5000), Do::Nothing);
    // Unprotected, to us alone: asked, and no answer comes.
    let plain = [&[0xC0, 0, 0, 0][..], &[4; 6], &[2; 12], &[0, 0, 6, 0]].concat();
    assert!(!g.believe(&plain, false, 6000) && !g.believe(&signed(9, &[8; 16]), false, 6000));
    assert!(matches!(g.tick(6000), Do::Send(_)));
    assert_eq!((g.tick(7000), g.tick(7001)), (Do::Leave, Do::Nothing));
    assert!(g.believe(&plain, true, 8000));
    // It asks us.
    assert_eq!((g.action(&[8, 0, 3, 4], true), g.action(&[8, 0, 3, 4], false)), (Some(vec![8, 1, 3, 4]), None));
}

// -----| USB mice |-----

#[test]
fn mouse_reports() {
    use hosttests::{drivers::usb::hid_report::*, targets::MOUSE_REPORTS};
    let m = Mouse::from_descriptor(MOUSE_REPORTS[0]).unwrap();
    assert!(m.has_wheel());
    // X -2, Y 300, a notch towards the user, the right button.
    let said = Moved { buttons: 2, dx: -2, dy: 300, wheel: -1 };
    assert_eq!(m.read(&[1, 2, 0xFE, 0xCF, 0x12, 0xFF]), Some(said));
    // Another report, one cut short, nothing.
    assert_eq!(m.read(&[2, 2, 0xFE, 0xCF, 0x12, 0xFF]), None);
    assert_eq!(m.read(&[1, 2, 0xFE]), None);
    assert_eq!(m.read(&[]), None);
    // Reports without numbers.
    let m = Mouse::from_descriptor(MOUSE_REPORTS[1]).unwrap();
    assert_eq!(m.read(&[1, 5, 0xFB, 1]), Some(Moved { buttons: 1, dx: 5, dy: -5, wheel: 1 }));
    // Positions, not movement (a tablet): not read as a mouse.
    let mut tablet = MOUSE_REPORTS[1].to_vec();
    let at = tablet.iter().rposition(|&b| b == 0x06).unwrap();
    tablet[at] = 0x02;
    assert!(Mouse::from_descriptor(&tablet).is_none());
    // A mouse beside media keys in reports of their own, which come first.
    let keys = [0x05, 0x0C, 0x09, 0x01, 0xA1, 0x01, 0x85, 0x03, 0x75, 0x10, 0x95, 0x02, 0x15, 0x01, 0x26, 0x8C, 0x02, 0x19, 0x01, 0x2A, 0x8C, 0x02, 0x81, 0x00, 0xC0];
    let both = Mouse::from_descriptor(&[&keys[..], MOUSE_REPORTS[0]].concat()).unwrap();
    assert_eq!(both.read(&[1, 2, 0xFE, 0xCF, 0x12, 0xFF]), Some(said));
    assert_eq!(both.read(&[3, 0xE9, 0, 0, 0]), None);
}

// -----| Bluetooth audio |-----

#[test]
fn sbc_frames() {
    use hosttests::drivers::usb::sbc::Encoder;
    // 440 Hz at 44.1 kHz. ffmpeg's and BlueZ's decoders were given these
    // frames when this was written (README.md); the hash keeps them the same.
    let pcm: Vec<i16> = (0..Encoder::SAMPLES * 100).flat_map(|i| {
        let v = ((i as f64 * 440.0 * std::f64::consts::TAU / 44100.0).sin() * 12000.0).round() as i16;
        [v, v / 2]
    }).collect();
    let mut e = Encoder::new(2, true, false, 53);
    let mut out = Vec::new();
    for f in pcm.chunks(Encoder::SAMPLES * 2) {
        e.encode(f, &mut out);
    }
    // A2DP's high quality: joint stereo, bit pool 53, 119 bytes a frame.
    assert_eq!((e.frame_len(), out.len()), (119, 11900));
    assert!(out.chunks(119).all(|f| f[0] == 0x9C && f[2] == 53));
    if let Some(p) = std::env::var_os("SBC_OUT") {
        std::fs::write(p, &out).unwrap();
    }
    assert_eq!(hosttests::engine::hash(&out), "f221fe75f08b5f18");
}

// -----| disks |-----

fn names(fs: &dyn FileSystem, d: &images::Sparse, path: &str) -> Vec<(String, u64, bool)> {
    let mut v: Vec<_> = fs.list_dir(d, path).unwrap().into_iter().map(|e| (e.name, e.size, e.file_type == FileType::Directory)).collect();
    v.sort();
    v
}

#[test]
fn ntfs_reads() {
    let d = images::ntfs();
    let fs = ntfs::detect(&d).unwrap();
    assert_eq!(names(&*fs, &d, "/"), [("folder".into(), 0, true), ("runs.bin".into(), 1900, false), ("small.txt".into(), 26, false)]);
    assert_eq!(fs.read_file(&d, "/SMALL.txt").unwrap(), b"hello from a resident file");
    assert_eq!(fs.read_file(&d, "/folder/again.txt").unwrap(), b"hello from a resident file");
    // Two clusters, a hole, and part of one more.
    assert_eq!(fs.read_file(&d, "/runs.bin").unwrap(), [vec![b'A'; 1024], vec![0; 512], vec![b'B'; 364]].concat());
}

#[test]
fn ntfs_refuses_what_it_cannot_read() {
    // (offset, value): sector sizes, cluster sizes, record sizes.
    for (at, v) in [(0x0B, 0x00), (0x0C, 0x01), (0x0C, 0x10), (0x0D, 0), (0x0D, 3), (0x0D, 0x81), (0x40, 0x80), (0x40, 0), (0x40, 0xFF), (0x40, 100)] {
        let d = images::ntfs();
        let mut boot = [0u8; 512];
        d.read_into(0, &mut boot);
        boot[at] = v;
        d.write(0, &boot);
        let same = at == 0x0B; // 512's low byte is 0 already
        assert_eq!(ntfs::detect(&d).is_some(), same, "{at:#x} = {v:#x}");
    }
}

#[test]
fn exfat_reads() {
    let d = images::exfat();
    let fs = exfat::detect(&d).unwrap();
    assert_eq!(names(&*fs, &d, "/").iter().map(|n| n.0.as_str()).collect::<Vec<_>>(), ["folder", "two clusters, long name.txt"]);
    assert_eq!(fs.read_file(&d, "/two clusters, long name.txt").unwrap(), [b'x'; 700]);
    assert_eq!(fs.read_file(&d, "/FOLDER/inner.txt").unwrap(), b"inner");
    assert!(fs.write_file(&d, "/new.txt", b"no").is_err(), "writing isn't on yet");
    fs.begin_writes(&d, d.sectors).unwrap();
    let long: Vec<u8> = (0..20_000u32).map(|i| (i * 7) as u8).collect();
    fs.write_file(&d, "/folder/new.txt", &long).unwrap();
    fs.rename(&d, "/folder/new.txt", "/moved.txt").unwrap();
    assert_eq!(fs.read_file(&d, "/moved.txt").unwrap(), long);
    fs.delete_file(&d, "/moved.txt").unwrap();
    assert!(fs.stat(&d, "/moved.txt").is_none());
}

/// What security::access compares paths by: the same for every path a volume
/// takes for one file, so none of them misses the file's owner.
#[test]
fn case_keys() {
    let d = images::exfat();
    let fs = exfat::detect(&d).unwrap();
    let key = |p: &str| fs.case_key(&d, p).unwrap();
    for (a, b) in [("/folder/inner.txt", "/FOLDER/Inner.TXT"), ("/folder/", "//Folder"), ("/", "")] {
        assert_eq!(fs.stat(&d, a).is_some(), fs.stat(&d, b).is_some(), "{a} {b}");
        assert_eq!(key(a), key(b));
    }
    assert_ne!(key("/folder"), key("/folde"));
    assert_ne!(key("/folder/x"), key("/folderx"));
    // The volume's own table says which letters are one (this one's, ASCII's
    // only; tools/exfat_test has volumes with the usual table).
    fs.begin_writes(&d, d.sectors).unwrap();
    for (a, b) in [("/Ä", "/ä"), ("/S1", "/ſ1"), ("/Ж", "/ж"), ("/İ", "/i"), ("/ß", "/SS"), ("/K2", "/\u{212A}2")] {
        fs.write_file(&d, a, b"a").unwrap();
        let same = fs.stat(&d, b).is_some();
        assert_eq!(key(a) == key(b), same, "{a} {b}");
    }

    // FAT and NTFS ignore only ASCII's case, as the paths' text does.
    let d = images::fat(5000, 1);
    let (fs, _) = fat::detect(&d).unwrap();
    assert_eq!(fs.case_key(&d, "/Ä"), None);
    fs.write_file(&d, "/Ä.txt", b"a").unwrap();
    assert!(fs.stat(&d, "/ä.txt").is_none() && fs.stat(&d, "/Ä.TXT").is_some());
    // By the listed name, never by the 8.3 alias of a long one.
    assert!(fs.stat(&d, "/folder with a long name").is_some());
    assert!(fs.stat(&d, "/FOLDER~1").is_none() && fs.read_file(&d, "/folder~1/inside.bin").is_err());
    assert!(fs.write_file(&d, "/folder~1/new.txt", b"x").is_err() && fs.delete_file(&d, "/folder~1/inside.bin").is_err());
    let d = images::ntfs();
    assert_eq!(ntfs::detect(&d).unwrap().case_key(&d, "/Ä"), None);
}

#[test]
fn fat_reads_and_writes_all_three_kinds() {
    for (clusters, kind) in [(200, "FAT12"), (5000, "FAT16"), (66000, "FAT32")] {
        let d = images::fat(clusters, 1);
        let (fs, name) = fat::detect(&d).unwrap();
        assert_eq!(name, kind);
        assert_eq!(fs.read_file(&d, "/short.txt").unwrap(), [b's'; 700]);
        assert_eq!(fs.read_file(&d, "/folder WITH a long name/inside.bin").unwrap(), b"inner");
        let long: Vec<u8> = (0..20_000u32).map(|i| (i * 7) as u8).collect();
        fs.write_file(&d, "/Folder with a long name/päth.bin", &long).unwrap();
        fs.rename(&d, "/Folder with a long name/päth.bin", "/moved.bin").unwrap();
        assert_eq!(fs.read_file(&d, "/moved.bin").unwrap(), long);
        fs.delete_file(&d, "/moved.bin").unwrap();
        assert!(fs.stat(&d, "/moved.bin").is_none());
    }
}

#[test]
fn fat_follows_long_and_broken_chains() {
    // Clusters that follow each other are read in runs (`chain_within`): a
    // file whose chain goes on over hundreds of the table's sectors, and two
    // that grew by turns, in runs of all lengths that end anywhere in one.
    for (clusters, long) in [(5000, 3000usize), (66000, 40_000)] {
        let d = images::fat(clusters, 1);
        let (fs, _) = fat::detect(&d).unwrap();
        let text = |seed: usize, n: usize| -> Vec<u8> { (0..n).map(|i| (i / 512 * 31 + i + seed) as u8).collect() };
        fs.write_file(&d, "/long.bin", &text(1, long * 512)).unwrap();
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for f in ["/a.bin", "/b.bin"] {
            fs.write_file(&d, f, b"").unwrap();
        }
        let (mut fa, mut fb) = (fs.open_file(&d, "/a.bin").unwrap(), fs.open_file(&d, "/b.bin").unwrap());
        for i in 0..90 {
            for (f, all, seed) in [(&mut fa, &mut a, 2), (&mut fb, &mut b, 3)] {
                let more = text(seed + i, (1 + (i * 7 + seed) % 13) * 512 - i);
                fs.write_at(&d, f, all.len() as u64, &more).unwrap();
                all.extend(more);
            }
        }
        for (f, _) in [(&mut fa, 0), (&mut fb, 0)] {
            fs.sync(&d, f).unwrap();
        }
        for (name, want) in [("/long.bin", &text(1, long * 512)), ("/a.bin", &a), ("/b.bin", &b)] {
            let mut f = fs.open_file(&d, name).unwrap();
            let mut got = vec![0; want.len()];
            assert_eq!(fs.read_at(&d, &mut f, 0, &mut got).unwrap(), want.len(), "{name}");
            assert!(got == *want, "{name}");
            assert!(f.chain.len() == want.len().div_ceil(512), "{name}: {} clusters", f.chain.len());
        }
    }
}

#[test]
fn partition_tables() {
    for (gpt, kind) in [(false, "MBR #1 type 0x01"), (true, "GPT #1 'VEILOS'")] {
        let d = images::partitioned(gpt);
        let sectors = d.sectors;
        let disk = block::Disk::new(Box::new(images::DiskOf(d)), "t".into(), sectors);
        let p = block::read_partitions(&disk);
        assert_eq!(p.len(), 1);
        assert_eq!((p[0].start, p[0].sectors, p[0].kind.as_str()), (64, sectors - 128, kind));
    }
}

// -----| programs |-----

#[test]
fn relocation_blocks_in_any_order() {
    use hosttests::exec::image::*;
    struct F(Vec<u8>);
    impl ImageFile for F {
        fn read_at(&self, off: u64, b: &mut [u8]) -> Option<usize> {
            let r = self.0.get(off as usize..).unwrap_or_default();
            let n = r.len().min(b.len());
            b[..n].copy_from_slice(&r[..n]);
            Some(n)
        }
    }
    // Page 2, page 0, and page 2 again: the later one counts.
    let mut t = Vec::new();
    for (page, at) in [(0x2000u32, 0x10u16), (0, 0x20), (0x2000, 0x30)] {
        t.extend(page.to_le_bytes());
        t.extend(12u32.to_le_bytes());
        t.extend((10 << 12 | at).to_le_bytes());
        t.extend(0u16.to_le_bytes());
    }
    let size = t.len() as u32;
    let secs = [Sec { va: 0x3000, vsize: size, raw_ptr: 0, raw_size: size, chars: 0 }];
    let f = F(t);
    let relocs = index_relocs(&f, &secs, Some((0x3000, size)));
    for (page, places) in [(0, vec![0x20]), (0x1000, vec![]), (0x2000, vec![0x30]), (0x4000, vec![])] {
        let mut bytes = [0u8; 4096];
        apply_relocs(&f, &secs, &relocs, 0x55, page, &mut bytes);
        let moved: Vec<usize> = (0..4096).filter(|&i| bytes[i] != 0).collect();
        assert_eq!(moved, places, "page {page:#x}");
    }
}

#[test]
fn a_program_image() {
    use hosttests::exec::{executable::PeFile, image::*};
    struct F(Vec<u8>);
    impl ImageFile for F {
        fn read_at(&self, off: u64, b: &mut [u8]) -> Option<usize> {
            let r = self.0.get(off as usize..).unwrap_or_default();
            let n = r.len().min(b.len());
            b[..n].copy_from_slice(&r[..n]);
            Some(n)
        }
    }
    let load = |f: &F, pe: &PeFile, size: usize| {
        let secs: Vec<Sec> = pe.sections.iter().map(|s| Sec { va: s.virtual_address, vsize: s.virtual_size, raw_ptr: s.pointer_to_raw_data, raw_size: s.size_of_raw_data, chars: s.characteristics }).collect();
        let relocs = index_relocs(f, &secs, pe.reloc_dir);
        let mut mem = vec![0u8; size.next_multiple_of(4096)];
        let base = mem.as_mut_ptr() as u64;
        for (i, p) in mem.chunks_mut(4096).enumerate() {
            fill_page(f, 0x200, &secs, base.wrapping_sub(pe.image_base), &relocs, i as u32 * 4096, p);
        }
        (mem, Mapped { base, size: size as u64 })
    };
    let f = F(images::pe());
    let pe = PeFile::parse(&f.0).unwrap();
    assert_eq!((pe.imports.len(), pe.imports[0].name.as_str(), pe.exports.len()), (1, "kernel32.dll", 3));
    let (mem, m) = load(&f, &pe, 0x3000);
    assert_eq!(m.imports(pe.import_dir).unwrap()[0].name, "kernel32.dll");
    assert_eq!((m.export_by_name(pe.export_dir, "alpha"), m.export_by_name(pe.export_dir, "beta"), m.export_by_name(pe.export_dir, "gamma")), (Some(0x1300), Some(0x1170), None));
    assert_eq!((m.export_by_ordinal(pe.export_dir, 3), m.export_by_ordinal(pe.export_dir, 0), m.export_by_ordinal(pe.export_dir, 4)), (Some(0x1310), None, None));
    let t = m.tls().unwrap().unwrap();
    assert_eq!((t.start - m.base, t.end - m.base, t.zero_fill, t.index - m.base, t.callbacks), (0x1240, 0x1250, 8, 0x1260, vec![m.base + 0x1300]));
    // The relocation that crosses a page.
    assert_eq!(u64::from_le_bytes(mem[0x1FFC..0x2004].try_into().unwrap()), m.base + 0x1234);

    // A TLS directory that names the kernel's memory, each way it can.
    for (at, v) in [(0x1208, u64::MAX), (0x1210, 0xFFFF_FFFF_8000_0000), (0x1210, 0x1000), (0x1218, 0xFFFF_8000_0000_0000), (0x1210, m.base + 0x2FFD)] {
        let (_keep, m) = load(&f, &pe, 0x3000);
        assert!(m.set_u64(at, v));
        assert!(m.tls().is_err(), "{at:#x} = {v:#x}");
    }
    assert!(m.imports(0x2FF0).is_err() && m.imports(u32::MAX).is_err());

    // Every program and DLL shipped: what the loader reads from the mapped
    // image is what the file says.
    let mut n = 0;
    for dir in ["storage/system", "storage/tests", "storage"] {
        for e in std::fs::read_dir(repo(dir)).unwrap().flatten() {
            let p = e.path();
            if !p.extension().is_some_and(|x| x == "exe" || x == "dll") {
                continue;
            }
            let f = F(std::fs::read(&p).unwrap());
            let pe = PeFile::parse(&f.0).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
            let opt = u32::from_le_bytes(f.0[0x3C..0x40].try_into().unwrap()) as usize + 24;
            let size = u32::from_le_bytes(f.0[opt + 56..opt + 60].try_into().unwrap()) as usize;
            let (_mem, m) = load(&f, &pe, size);
            let list = |v: &[hosttests::exec::executable::ImportedDll]| v.iter().map(|i| (i.name.clone(), i.first_thunk)).collect::<Vec<_>>();
            assert_eq!(list(&m.imports(pe.import_dir).unwrap()), list(&pe.imports), "{}", p.display());
            m.tls().unwrap_or_else(|e| panic!("{}: {e}", p.display()));
            for x in pe.exports.iter().filter(|x| x.name.is_some()) {
                assert_eq!(m.export_by_name(pe.export_dir, x.name.as_ref().unwrap()), Some(x.rva), "{}: {:?}", p.display(), x.name);
            }
            n += 1;
        }
    }
    assert!(n > 100, "{n} images");
}

// -----| pictures and fonts |-----

#[test]
fn gifs() {
    use hosttests::gfx::gif_decoder::*;
    let g = decode_gif(&images::gif(), 1000).unwrap();
    assert_eq!((g.width, g.height, g.frames.len(), g.complete), (4, 4, 2, true));
    assert_eq!((g.frames[0].delay_ms, g.frames[1].delay_ms), (100, 50));
    let row = [[0, 0, 0, 255], [255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]].concat();
    assert_eq!(g.frames[0].pixels, row.repeat(4));
    // Room for the canvas and one frame, then for none.
    let g = decode_gif(&images::gif(), 32).unwrap();
    assert_eq!((g.frames.len(), g.complete), (1, false));
    assert!(decode_gif(&images::gif(), 31).is_none());
    let spin = decode_gif(&std::fs::read(repo("storage/SPIN.gif")).unwrap(), 32 << 20).unwrap();
    assert_eq!((spin.width, spin.frames.len(), spin.complete), (640, 14, true));
}

#[test]
fn pngs_read_back() {
    let mut r = hosttests::engine::Rng::new(3);
    for (w, h) in [(1usize, 1usize), (7, 5), (640, 3), (300, 300)] {
        for noisy in [false, true] {
            let px: Vec<u32> = (0..w * h).map(|i| if noisy { r.next() as u32 & 0xFF_FFFF } else { (i / 50 * 0x010305) as u32 & 0xFF_FFFF }).collect();
            let png = hosttests::gfx::png_write::encode_rgb(&px, w, h);
            let mut d = zune_png::PngDecoder::new(zune_png::zune_core::bytestream::ZCursor::new(&png));
            let rgb = d.decode_raw().unwrap();
            assert_eq!(d.dimensions(), Some((w, h)));
            assert_eq!(rgb, px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect::<Vec<_>>());
        }
    }
}

/// An icon's path: what is covered, and what is refused.
#[test]
fn vector_icons() {
    use hosttests::gfx::vecicon::*;
    let at = |m: &[u8], x: usize, y: usize| m[y * 24 + x];
    // A line 2 wide along y = 12: rows 11 and 12, with round ends.
    let line = Icon::parse("M4 12h16").unwrap().mask(24, 512);
    assert_eq!((at(&line, 10, 11), at(&line, 10, 12), at(&line, 10, 9), at(&line, 10, 14), at(&line, 1, 12)), (255, 255, 0, 0, 0));
    // A filled square, by relative and by absolute commands.
    let square = Icon::parse("M6 6h12v12h-12z").unwrap().mask(24, 0);
    assert_eq!((at(&square, 6, 6), at(&square, 17, 17), at(&square, 5, 6), at(&square, 18, 17)), (255, 255, 0, 0));
    assert_eq!(square, Icon::parse("M6,6 L18,6 18,18 6,18 Z").unwrap().mask(24, 0));
    // A circle of radius 8 as two arcs, either way round, and as one large
    // arc and a small one, their flags run together.
    for path in ["M4 12a8 8 0 1 0 16 0a8 8 0 1 0-16 0z", "M4 12a8 8 0 0 1 16 0a8 8 0 0 1-16 0z", "M12 4a8 8 0 108 8M20 12a8 8 0 00-8-8"] {
        let area: u32 = Icon::parse(path).unwrap().mask(24, 0).iter().map(|&v| v as u32).sum::<u32>() / 255;
        let want = if path.contains("108 8M") { 0 } else { 201 };
        assert!(want == 0 || area.abs_diff(want) <= 4, "{path}: {area}");
        let ring = Icon::parse(path).unwrap().mask(24, 512);
        assert_eq!((at(&ring, 12, 12), at(&ring, 12, 4) > 200, at(&ring, 4, 12) > 200, at(&ring, 12, 19) > 200), (0, true, true, true), "{path}");
        assert_eq!((at(&ring, 12, 1), at(&ring, 1, 12), at(&ring, 22, 12)), (0, 0, 0), "{path}");
    }
    assert!(Icon::parse("").unwrap().is_empty());
    for bad in ["h4", "M4", "M4 4 X", "M4 4 a3 5 30 0 1 4 4", "M1 1 l999 0", "M1 1 a2 2 0 2 0 1 1", "M . 4"] {
        assert!(Icon::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn fonts() {
    use hosttests::gfx::font::*;
    let f = Font::parse(images::font()).unwrap();
    assert_eq!((f.family.as_str(), f.units_per_em, f.num_glyphs(), f.weight), ("Test", 1000, 4, 500));
    assert_eq!((f.glyph_index('A'), f.glyph_index('B'), f.glyph_index('1'), f.glyph_index('z')), (1, 2, 3, 0));
    assert_eq!((f.kern(1, 2), f.kern(2, 1)), (-80, -30));
    for name in ["Poppins-Medium.ttf", "CascadiaMono.ttf"] {
        let f = Font::parse(std::fs::read(repo("storage/FONTS").join(name)).unwrap()).unwrap();
        for c in ' '..='~' {
            let g = render_glyph(&f, f.glyph_index(c), 16 * 64, 0).unwrap();
            assert!(f.has_glyph(c) && (c == ' ' || g.data.iter().any(|&v| v > 128)), "{name} {c}");
        }
    }
}

// -----| text, time, data |-----

#[test]
fn text_encodings() {
    use hosttests::userland::text_encoding::*;
    // Windows-1252 (Unicode's CP1252.TXT).
    assert_eq!(decode(b"\x80 \x93q\x94 \xE9").unwrap(), ("€ “q” é".into(), Encoding::Ansi));
    assert_eq!(decode(b"\xFF\xFEa\0\x3D\xD8\0\xDE").unwrap(), ("a😀".into(), Encoding::Utf16Le));
    assert_eq!(decode(b"\xFE\xFF\0a").unwrap(), ("a".into(), Encoding::Utf16Be));
    assert_eq!(decode(b"MZ\x90\0\x03\0\0\0"), None);
    assert_eq!(encode("日", Encoding::Ansi), Err('日'));
}

#[test]
fn time_zones() {
    use hosttests::gui::ui_runtime::DateTime;
    use hosttests::sys::timezone::*;
    let at = |year, month, day, hour, minute| secs_of(&DateTime { year, month, day, hour, minute, second: 0 });
    // 1970-01-01 is 11644473600 s after 1601.
    assert_eq!(at(1970, 1, 1, 0, 0), 11_644_473_600);
    let bias = |key: &str, utc| nt_abi::tz::bias_at(&ZONES.iter().find(|z| z.key == key).unwrap().rule, utc);
    // 2026: Europe changed on 29 March and 25 October at 01:00 UTC, the US
    // on 8 March and 1 November at 02:00 local, Sydney on 5 April and 4 October.
    assert_eq!((bias("GMT Standard Time", at(2026, 3, 29, 0, 59)), bias("GMT Standard Time", at(2026, 3, 29, 1, 0))), ((0, false), (-60, true)));
    assert_eq!((bias("GMT Standard Time", at(2026, 10, 25, 0, 59)), bias("GMT Standard Time", at(2026, 10, 25, 1, 0))), ((-60, true), (0, false)));
    assert_eq!((bias("Eastern Standard Time", at(2026, 3, 8, 6, 59)), bias("Eastern Standard Time", at(2026, 3, 8, 7, 0))), ((300, false), (240, true)));
    assert_eq!((bias("AUS Eastern Standard Time", at(2026, 4, 4, 15, 59)), bias("AUS Eastern Standard Time", at(2026, 4, 4, 16, 0))), ((-660, true), (-600, false)));
}

#[test]
fn compression_gives_everything_back() {
    use hosttests::sys::compression::*;
    // Counts that double: the deepest Huffman tree there is, past 15 bits.
    let deep: Vec<u8> = (0..20u32).flat_map(|i| vec![i as u8; 1 << i]).collect();
    assert_eq!(huffman_decode(&huffman_encode(&deep)).unwrap(), deep);
    let text = std::fs::read(repo("README.md")).unwrap();
    let packed = huffman_encode(&text);
    assert!(packed.len() < text.len() * 3 / 4);
    assert_eq!(huffman_decode(&packed).unwrap(), text);
    assert_eq!(huffman_decode(&packed[..packed.len() - 1]), None);
    // The clipboard: the same text stored with and without Huffman.
    let mut p = CompressionPipeline::new();
    let (a, b) = (p.compress_fast(b"some text", "a"), p.compress(b"some text", "b", &LayerConfig { transforms: vec![], dict_enabled: false, huffman_enabled: true, chunk_size: 0 }));
    assert_eq!((p.decompress(a).unwrap(), p.decompress(b).unwrap()), (b"some text".to_vec(), b"some text".to_vec()));
}

// -----| Windows' files, scripts, devices |-----

#[test]
fn inf_and_registry() {
    use hosttests::nt::{ntos::inf::*, registry::*};
    let text = String::from_utf8((hosttests::targets::named("inf").seeds)().remove(0)).unwrap();
    images::files(&[]);
    restart();
    let id = |s: &str| [String::from(s)];
    assert!(install_service("test", "/drv/test.inf", &text, &id("PCI\\VEN_1234")).is_none());
    install_service("test", "/drv/test.inf", &text, &id("pci\\ven_10de")).unwrap();
    let key = r"HKLM\SYSTEM\CurrentControlSet\Services\test";
    let sz = |s: &str| s.encode_utf16().chain([0]).flat_map(|c| c.to_le_bytes()).collect::<Vec<u8>>();
    assert_eq!(kernel_get(key, "ImagePath"), Some((2, sz("/drv\\test.sys"))));
    assert_eq!(kernel_get(key, "Start"), Some((4, vec![3, 0, 0, 0])));
    install_device("test", &id("PCI\\VEN_10DE"), r"HKLM\D", r"HKLM\H").unwrap();
    assert_eq!(kernel_get(r"HKLM\D\Sub", "Bin"), Some((3, vec![1, 2, 3])));
    assert_eq!(kernel_get(r"HKLM\D", "Multi"), Some((7, [sz("a"), sz("b\"c"), vec![0, 0]].concat())));
    assert_eq!(kernel_get(r"HKLM\SOFTWARE\Test", "Text"), Some((1, sz("A name 100%"))));
    assert_eq!(kernel_get(r"HKLM\H\Device Parameters", "Expand"), Some((2, sz(r"\SystemRoot\System32\drivers\x"))));
    // Across a restart.
    tick(10_000);
    restart();
    assert_eq!(kernel_get(key, "Start"), Some((4, vec![3, 0, 0, 0])));
    forget("test");
}

struct Desk(Vec<String>);
impl hosttests::vsh::vsh_lang::Host for Desk {
    fn set_system(&mut self, _: &str, _: &hosttests::vsh::vsh_lang::VValue) -> Result<(), String> {
        Ok(())
    }
    fn call(&mut self, name: &str, args: &[hosttests::vsh::vsh_lang::CallArg]) -> Option<Result<hosttests::vsh::vsh_lang::VValue, String>> {
        if name == "print" {
            self.0.push(args.iter().map(|a| a.value.to_display()).collect::<Vec<_>>().join(" "));
        }
        Some(Ok(hosttests::vsh::vsh_lang::VValue::None))
    }
    fn read_file(&mut self, path: &str) -> Result<String, String> {
        std::fs::read_to_string(repo("storage").join(path.trim_start_matches('/'))).map_err(|e| e.to_string())
    }
}

fn vsh(text: &str) -> (Vec<String>, Vec<String>) {
    let mut d = Desk(Vec::new());
    let e = hosttests::vsh::vsh_lang::Interp::new().load("t", text, &mut d);
    (d.0, e)
}

#[test]
fn vsh_language() {
    let (out, errors) = vsh("function f(n) { if n < 2 { return n; } else if n == 2 { return 1; } else { return f(n - 1) + f(n - 2); } }\n\
        var l = []; for i in (1, 2, 3) { l.append(i * i); }\nprint(f(12), l, \"{l[2]} and {len(l)}\", 7 % 4, 1 + 2 * 3, not (1 == 2));");
    assert_eq!((out, errors), (vec!["144 [1, 4, 9] 9 and 3 3 7 true".into()], vec![]));
    // An else-if chain longer than blocks may nest; a sum longer than any in use.
    let chain: String = (0..200).map(|i| format!("if x == {i} {{ print({i}); }} else ")).collect();
    assert_eq!(vsh(&format!("var x = 150; {chain} {{ print(\"none\"); }}")).0, ["150"]);
    assert_eq!(vsh(&format!("print({}1);", "1 + ".repeat(200))).0, ["201"]);
}

/// Live properties are worked out again when `generation` moves. A function's
/// own variables don't move it: one that a property calls would make each
/// evaluation the reason for the next, and an idle desktop never rests.
#[test]
fn vsh_local_variables_are_no_change() {
    use hosttests::vsh::vsh_lang::{Interp, VValue};
    let mut i = Interp::new();
    let mut d = Desk(Vec::new());
    let text = "var names = [\"a\", \"b\"]; var count = 0;
        function joined(l) { var s = \"\"; for n in l { var t = s; s = t + n; } var o = [1]; o[0] = 2; o.append(3); return s; }
        on_event look() { print(joined(names)); }
        on_event more() { count = count + 1; }
        on_event grow() { names.append(\"c\"); }";
    assert_eq!(i.load("t", text, &mut d), Vec::<String>::new());
    let mut moved = |event: &str, d: &mut Desk| {
        let before = i.generation;
        assert_eq!(i.trigger(event, None, &Default::default(), d), Vec::<String>::new());
        (i.generation != before, i.writes_since(before).is_none(), i.get_global("count") == Some(&VValue::Integer(1)))
    };
    assert_eq!(moved("look", &mut d), (false, false, false));
    assert_eq!(moved("more", &mut d), (true, true, true));
    assert_eq!(moved("grow", &mut d), (true, true, true));
    assert_eq!(moved("look", &mut d), (false, false, true));
    assert_eq!(d.0, ["ab", "abc"]);
}

#[test]
fn vsh_limits_say_so() {
    for (text, why) in [
        ("var s = \"ab\"; for i in (1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22) { s = s + s; }", "too large"),
        ("var l = [1]; for a in (1,2,3,4,5,6,7,8,9,10) { for b in (1,2,3,4,5,6,7,8,9,10) { l = [l]; } }", "nested too deeply"),
        ("var o: object; o.a = 1; for a in (1,2,3,4,5,6,7,8,9,10) { for b in (1,2,3,4,5,6,7,8,9,10) { o.a = o; } }", "nested too deeply"),
        ("function f(a) { return f(a); } f(1);", "call depth"),
    ] {
        let (_, errors) = vsh(text);
        assert!(errors.len() == 1 && errors[0].contains(why), "{text}: {errors:?}");
    }
    for (text, why) in [("1+".repeat(2000), "too long"), ("if 1 {".repeat(50), "nested too deeply"), ("(".repeat(100), "nested too deeply")] {
        let (_, errors) = vsh(&text);
        assert!(errors[0].contains(why), "{errors:?}");
    }
}

/// None of the scripts shipped comes near a limit.
#[test]
fn vsh_scripts_shipped() {
    let mut n = 0;
    for p in ["config.vsh", "SHELL.VSH", "ICONS.VSH", "LOOK.VSH", "SETTINGS.VSH", "THEMES/DARK.VSH", "THEMES/LIGHT.VSH", "THEMES/HIGH_CONTRAST.VSH", "tests/ui_demo/ui.vsh", "tests/shape_demo/ui.vsh", "tests/input_test/input.vsh", "system/apps/files/ui.vsh", "system/apps/files/example_override.vsh", "system/apps/terminal/ui.vsh", "system/apps/terminal/example_override.vsh"] {
        let (_, errors) = vsh(&std::fs::read_to_string(repo("storage").join(p)).unwrap());
        for e in errors {
            assert!(!e.contains("LEX") && !e.contains("PARSE") && !e.contains("nested") && !e.contains("too l") && !e.contains("memory"), "{p}: {e}");
        }
        n += 1;
    }
    assert_eq!(n, 15);
}

#[test]
fn pci_devices() {
    use hosttests::hal::pci::*;
    (hosttests::targets::named("pci").run)(&(hosttests::targets::named("pci").seeds)()[0]);
    let all = devices();
    assert_eq!(all.len(), 3);
    let d = all.iter().find(|d| d.bus == 1).unwrap();
    assert_eq!((d.bars[0].kind, d.bars[0].base, d.bars[0].size), (BarKind::Mem32, 0xF000_0000, 16 << 20));
    assert_eq!((d.bars[1].kind, d.bars[1].base, d.bars[1].prefetchable), (BarKind::Mem64, 0xE000_0000, true));
    assert_eq!((d.bars[5].kind, d.bars[5].io_port(), d.bars[5].size), (BarKind::Io, Some(0xD000), 128));
    assert_eq!((d.find_capability(1), d.find_capability(5), d.find_capability(0x11)), (Some(0x60), Some(0x68), Some(0xB0)));
}

/// Files kept twice (accounts, owners): any one byte changed, and any cut,
/// is noticed; a file from before the checksum is taken only if whole.
#[test]
fn kept_files() {
    use hosttests::images;
    use hosttests::security::kept::{open, seal, Found, Kept};
    fn whole(t: &str) -> bool {
        t.lines().count() == 3
    }
    let text = "# VEILOS users v2\nuser=ann\tsteps=password:12\nuser=bob\tsteps=\n";
    let sealed = seal(text).into_bytes();
    assert_eq!(open(&sealed, whole).as_deref(), Some(text));
    for i in 0..sealed.len() {
        assert_eq!(open(&sealed[..i], whole), None, "cut at {i}");
        for b in 0..=255u8 {
            let mut d = sealed.clone();
            d[i] = b;
            assert!(b == sealed[i] || open(&d, whole).is_none(), "byte {i} as {b:#x}");
        }
    }
    assert_eq!(open(text.as_bytes(), whole).as_deref(), Some(text));
    assert_eq!(open(&text.as_bytes()[..text.len() - 1], whole), None);
    assert_eq!(open(b"", |_| true), None);

    let file = Kept { path: "/etc/a", copy: "/etc/b", whole };
    let bad: &[u8] = b"# \xFF\n";
    let good = &sealed[..];
    let t = || String::from(text);
    for (files, found) in [
        (&[("/etc/a", good), ("/etc/b", bad)][..], Found::Text(t())),
        (&[("/etc/a", bad), ("/etc/b", good)], Found::Copy(t())),
        (&[("/etc/b", good)], Found::Copy(t())),
        (&[("/etc/a", bad), ("/etc/b", bad)], Found::Damaged),
        (&[("/etc/a", bad)], Found::Damaged),
        (&[("/etc/x", good)], Found::Nothing),
    ] {
        images::files(files);
        assert_eq!(file.read(), found, "{files:?}");
    }
}

/// Chrome's, Edge's and Brave's chrome_elf.dll is in a folder named after
/// their version, which only their manifests say.
#[test]
fn private_assemblies() {
    use hosttests::{exec::sxs::*, targets::{SXS_ASSEMBLY, SXS_PROGRAM}};
    let program = parse(SXS_PROGRAM.as_bytes());
    assert_eq!(program.needs.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["Microsoft.Windows.Common-Controls", "159.1.101.68"]);
    let find = |home: &'static str, text: &'static str| {
        private_dlls("/apps/brave", &program, &move |p| (p == format!("{home}/159.1.101.68.manifest")).then(|| text.into()))
    };
    let dll = |at: &str| vec![("chrome_elf.dll".to_string(), format!("{at}/chrome_elf.dll"))];
    assert_eq!(find("/apps/brave/159.1.101.68", SXS_ASSEMBLY), dll("/apps/brave/159.1.101.68"));
    assert_eq!(find("/apps/brave", SXS_ASSEMBLY), dll("/apps/brave"));
    assert_eq!(find("/elsewhere", SXS_ASSEMBLY), []);
    // Another version, and a file that isn't in the folder.
    assert_eq!(find("/apps/brave", "<assemblyIdentity name='159.1.101.68' version='1'/><file name='a.dll'/>"), []);
    assert_eq!(find("/apps/brave", "<assemblyIdentity name='159.1.101.68' version='159.1.101.68'/><file name='../a.dll'/>"), []);

    // The manifest in a program: type 24, the first name, the first language.
    let mut r = vec![0u8; 0x90];
    let mut put = |at: usize, v: u32| r[at..at + 4].copy_from_slice(&v.to_le_bytes());
    for (at, v) in [(12, 2 << 16), (16, 3), (20, 0x8000_0080), (24, 24), (28, 0x8000_0020), (0x2C, 1 << 16), (0x30, 1), (0x34, 0x8000_0040),
        (0x4C, 1 << 16), (0x50, 1033), (0x54, 0x60), (0x60, 0x70), (0x64, 5)] {
        put(at, v);
    }
    r[0x70..0x75].copy_from_slice(b"<abc>");
    let read = |rva: u32, len: usize| r.get(rva as usize..rva as usize + len).map(<[u8]>::to_vec);
    assert_eq!(embedded(0, &read).unwrap(), b"<abc>");
}

// -----| Windows Installer |-----

#[test]
fn an_msi_package() {
    use hosttests::msi::*;
    let db = table::Database::open(Memory(SMALL), ascii).ok().unwrap();
    assert_eq!(db.find("Property", "Property", "ProductVersion").unwrap().text("Value"), "1.2.3");
    let f = db.rows("File").next().unwrap();
    assert!(f.text("FileName").ends_with("a small file.txt"));
    assert_eq!(f.int("FileSize"), 1000);
    assert_eq!(db.rows("File").count(), 1);
    let about = db.stream("\u{5}SummaryInformation").unwrap();
    assert_eq!(table::summary(&about, 7, ascii).unwrap(), "x64;1033");
    let media = db.rows("Media").next().unwrap().text("Cabinet");
    let mut got = Files::default();
    cab::unpack(&db.open_stream(media.trim_start_matches('#')).unwrap(), &mut got).unwrap();
    assert_eq!(got.done.values().next().unwrap()[..], b"A small file to install. ".repeat(40)[..]);
}

#[test]
fn an_lzx_cabinet() {
    use hosttests::msi::*;
    let (cabinet, text) = lzx_cabinet();
    let mut got = Files::default();
    cab::unpack(&Memory(&cabinet), &mut got).unwrap();
    assert_eq!(got.done["lzx.txt"], text);
    // Cut short anywhere, it's said to be damaged.
    for n in 0..cabinet.len() - 2 {
        assert!(cab::unpack(&Memory(&cabinet[..n]), &mut Files::default()).is_err(), "{n}");
    }
}

#[test]
fn msi_conditions() {
    use hosttests::msi::{expr::*, Some5};
    for (condition, want) in [
        ("", Some(true)),
        ("A", Some(true)),
        ("Q", Some(false)),
        ("NOT Q", Some(true)),
        ("A=5", Some(true)),
        ("A = \"5\"", Some(true)),
        ("A>10", Some(false)),
        ("B=\"ABC\"", Some(false)),
        ("B~=\"ABC\"", Some(true)),
        ("Q=5", Some(false)),
        ("Q<>5", Some(true)),
        ("(A=5) AND (NOT Q OR B)", Some(true)),
        ("1 OR 0 AND 0", Some(true)),
        ("VersionNT > 400 OR (VersionNT = 400 AND ServicePackLevel > 3)", Some(true)),
        ("Installed OR (VersionNT >= 603) OR (VersionNT >= 602 AND MsiNTProductType <> 1)", Some(true)),
        ("&F=3", Some(true)),
        ("!F=2 and $C=-1", Some(true)),
        ("$Z=2", Some(false)),
        ("$Z<>2", Some(true)),
        ("B >< \"b\"", Some(true)),
        ("B<<\"ab\"", Some(true)),
        ("B>>\"ab\"", Some(false)),
        ("%X=\"envX\"", Some(true)),
        ("A AND", None),
        ("A B", None),
        ("NOT A=5", Some(false)),
        ("0 IMP 1", Some(true)),
        ("NOT WIX_DOWNGRADE_DETECTED", Some(true)),
        ("REMOVE~=\"ALL\"", Some(false)),
    ] {
        assert_eq!(holds(condition, &Some5), want, "{condition}");
    }
    for (text, want) in [
        ("[DIR]a.exe", "C:\\x\\a.exe"),
        ("x[Q]y", "xy"),
        ("{a[Q]b}c", "c"),
        ("{a[A]b}c", "a5bc"),
        ("{ab}", "{ab}"),
        ("[[N]]", "abc"),
        ("[\\[]Q[\\]]", "[Q]"),
        ("a[~]b", "a\0b"),
        ("[#k] [$C] [%P]", "C:\\k C:\\c\\ envP"),
        ("[1] x", "[1] x"),
        ("un[closed", "un[closed"),
        ("[[Q]]", ""),
    ] {
        assert_eq!(format(text, &Some5), want, "{text}");
    }
    let code = "{8D7F1234-ABCD-EF01-2345-6789ABCDEF01}";
    assert_eq!(packed(code).unwrap(), "4321F7D8DCBA10FE32547698BADCFE10");
    assert_eq!(unpacked("4321F7D8DCBA10FE32547698BADCFE10").unwrap(), code);
}

/// The icons users choose for files (gui/icon_rules.rs): rules read from a
/// script's options, which of them a file goes by, and written back.
#[test]
fn icon_rules_choose_and_keep() {
    use hosttests::gui::icon_rules::*;
    use hosttests::vsh::vsh_lang::{Interp, VValue};
    let read = |text: &str| {
        let mut i = Interp::new();
        assert_eq!(i.load("t", &format!("var icons = {text};"), &mut Desk(Vec::new())), Vec::<String>::new());
        i.get_global("icons").unwrap().clone()
    };
    let (rules, errors) = parse(&read(r##"[
        { kind: "folder", color: #112233 },
        { match: "*.LOG", icon: "script" },
        { match: "work*/", icon: "disk" },
        { match: "/home/me/Work", icon: "/home/me/icons/w.png" },
        { match: "a?.log", icon: "audio", color: #FF0000 },
    ]"##));
    assert_eq!(errors, Vec::<String>::new());
    let icon = |path: &str, kind| look(&rules, path, path.rsplit('/').next().unwrap(), kind).cloned().unwrap_or_default();
    assert_eq!(icon("/x/big.log", Kind::Text).icon, Some(Icon::Builtin(Kind::Script)));
    // The later of two name rules; a name before a kind; a path before both.
    assert_eq!(icon("/x/AB.log", Kind::Text), Look { icon: Some(Icon::Builtin(Kind::Audio)), color: Some((255, 0, 0)) });
    assert_eq!(icon("/x/other", Kind::Folder), Look { icon: None, color: Some((0x11, 0x22, 0x33)) });
    assert_eq!(icon("/x/workshop", Kind::Folder).icon, Some(Icon::Builtin(Kind::Disk)));
    assert_eq!(icon("/home/me/work", Kind::Folder).icon, Some(Icon::Picture("/home/me/icons/w.png".into())));
    // A pattern ending in "/" isn't for files; nothing is for this one.
    assert_eq!(icon("/x/workshop", Kind::Other), Look::default());

    // Kept as VSH, they are the same.
    assert_eq!(parse(&to_value(&rules)), (rules.clone(), vec![]));
    // One is replaced, not added to; and taken away.
    let mut r = rules.clone();
    let log = || What::Name { pattern: "*.log".into(), folders: false };
    set(&mut r, log(), Some(Look { icon: Some(Icon::Builtin(Kind::Pdf)), color: None }));
    assert_eq!((r.len(), look(&r, "/x/big.log", "big.log", Kind::Text).unwrap().icon.clone()), (5, Some(Icon::Builtin(Kind::Pdf))));
    set(&mut r, log(), None);
    assert_eq!((r.len(), look(&r, "/x/big.log", "big.log", Kind::Text)), (4, None));
    // A folder that moved takes its own rule, and those of what's in it.
    let mut r = rules.clone();
    set(&mut r, What::Path("/home/me/Work/in.txt".into()), Some(Look { icon: None, color: Some((1, 2, 3)) }));
    assert!(moved(&mut r, "/home/me/work", "/mnt/w"));
    assert!(look(&r, "/mnt/w", "w", Kind::Folder).unwrap().icon.is_some());
    assert_eq!(look(&r, "/mnt/w/in.txt", "in.txt", Kind::Text).unwrap().color, Some((1, 2, 3)));
    assert!(!moved(&mut r, "/mnt/wx", "/a") && !moved(&mut r, "/mn", "/a"));

    // Mistakes say what they are, and the other rules are still used.
    let (ok, errors) = parse(&read(r#"[{ match: "*.a", icon: "nope" }, { icon: "pdf" }, { match: "*.b" }, 3, { match: "*.c", icon: "pdf" }, { match: "x", colour: 1 }]"#));
    assert_eq!((ok.len(), errors.len()), (1, 5));
    assert!(errors[0].contains("rule 1") && errors[0].contains("nope"), "{}", errors[0]);
    assert_eq!(parse(&VValue::Integer(1)).1.len(), 1);

    for (p, n, yes) in [("*", "", true), ("*.txt", "a.TXT", true), ("*.txt", "a.txt.b", false), ("a*b*c", "aXbYbZc", true), ("?", "\u{e9}", true), ("?", "", false), ("*a", "b", false)] {
        assert_eq!(glob(p, n), yes, "{p} {n}");
    }
}

// -----| the Terminal's command line |-----

#[test]
fn a_program_by_its_path() {
    use hosttests::userland::command_line::*;
    assert_eq!(split_first("  /a/b.exe  -v  X "), ("/a/b.exe", "-v  X"));
    assert_eq!(split_first("\"/a/My App.exe\" \"one two\""), ("/a/My App.exe", "\"one two\""));
    assert_eq!(split_first("\"/a/My App.exe"), ("/a/My App.exe", ""));
    assert_eq!(split_first(""), ("", ""));
    assert!(is_path("/a.exe") && is_path("C:\\a.exe") && !is_path("HELP") && !is_path("a.exe"));
    assert_eq!(without_drive("c:\\a\\b.exe"), Some("\\a\\b.exe"));
    assert_eq!(without_drive("/a/b.exe"), Some("/a/b.exe"));
    assert_eq!(without_drive("D:\\a"), None);
}

#[test]
fn who_runs_a_line() {
    use hosttests::userland::command_line::{who_runs, Runs::*, TOLD};
    let mut known = vec!["LS", "CAT", "MKDIR", "CP", "RM", "ECHO", "WIFI", "USERADD", "OWNER", "DFSGET", "REBOOT", "ZIP"];
    known.extend(TOLD);
    let who = |line: &str, folder: &str| who_runs(line, folder, &known);
    let own = |s: &str| Own(s.into());
    // VEILOS's commands, from the folder it's in.
    assert_eq!(who("ls", "/"), own("LS /"));
    assert_eq!(who("ls", "/home/me"), own("LS /home/me"));
    assert_eq!(who("cat a.txt", "/"), own("cat a.txt"));
    assert_eq!(who("cat a.txt", "/home/me"), own("cat /home/me/a.txt"));
    assert_eq!(who("cp a /b", "/home"), own("cp /home/a /b"));
    assert_eq!(who("dfsget peer1 /x y", "/home"), own("dfsget peer1 /x /home/y"));
    assert_eq!(who("cls", "/home"), own("CLEAR"));
    // What they can't say, the command language does.
    for line in ["cat \"a b\"", "rm *.txt", "ls > x", "ps | find \"x\"", "echo %PATH%", "cat C:\\a", "free & ver"] {
        assert_eq!(who(line, "/"), Shell, "{line}");
    }
    assert_eq!(who("cat a", "/My Files"), Shell);
    assert_eq!(who("owner a", "/My Files"), Spaces);
    assert_eq!(who("owner /a", "/My Files"), own("owner /a"));
    // A password may have anything in it, and goes nowhere else.
    for line in ["wifi connect home a&b|%c%>d", "useradd me user p&q", "reboot"] {
        assert_eq!(who(line, "/home"), own(line));
    }
    // Windows' commands, programs by name and batch files.
    for line in ["cd ..", "cd..", "cd\\", "dir/w", "dir /b", "set a=b", "code .", "@echo off", "(echo a)", "/a/b.bat x", "\"C:\\a b\\c.CMD\"", "/a/b.exe > out", "for %i in (a) do @echo %i"] {
        assert_eq!(who(line, "/"), Shell, "{line}");
    }
    for line in ["/a/b.exe -v", "C:\\a\\b.exe", "\"/a b/c.exe\" \"x & y\"", ".\\b.exe", "./b.exe", "/a.txt"] {
        assert_eq!(who(line, "/"), Path, "{line}");
    }
}

/// COMMANDS has every command execute_command handles, and no other: what it
/// lacks, the Terminal hands to cmd.exe, which doesn't know it.
#[test]
fn terminal_commands_are_listed() {
    let source = include_str!("../../../src/task/terminal.rs").replace("\r\n", "\n");
    let quoted = |s: &str| s.split('"').skip(1).step_by(2).map(String::from).collect::<std::collections::BTreeSet<_>>();
    let list = source.split_once("pub const COMMANDS: &[&str] = &[").unwrap().1;
    let listed = quoted(list.split_once("];").unwrap().0);
    let body = source.split_once("\nfn execute_command(").unwrap().1.split_once("match parts[0] {").unwrap().1;
    let body = body.split_once("\n    }\n").unwrap().0;
    // Its arms: the lines this far in that start with a quoted word.
    let handled = body.lines().filter(|l| l.starts_with("        \"")).flat_map(|l| quoted(l.split_once("=>").map_or(l, |a| a.0)))
        .filter(|w| !w.is_empty()).collect::<std::collections::BTreeSet<_>>();
    assert!(handled.len() > 90, "found only {}", handled.len());
    assert_eq!(handled, listed);
}

#[test]
fn help_fits_its_window() {
    use hosttests::userland::command_line::*;
    let words = |s: &str| s.split(|c: char| c == ' ' || c == '|').filter(|w| !w.is_empty()).map(String::from).collect::<Vec<_>>();
    let all: Vec<String> = HELP.iter().flat_map(|(g, c)| {
        let mut w = vec![format!("{}:", g)];
        w.extend(c.iter().flat_map(|c| words(c)));
        w
    }).collect();
    for cols in [0, 31, 40, 56, 57, 80, 100, 200] {
        let lines = help(cols);
        assert!(lines.iter().all(|l| l.len() <= cols.max(31)), "{} columns", cols);
        // Nothing lost, whatever the width.
        let shown = words(&lines.join(" "));
        assert!(shown.ends_with(&all), "{} columns", cols);
    }
}

#[test]
fn shortcuts_read_and_written() {
    use hosttests::gui::lnk::*;
    let s = parse(&images::lnk()).unwrap();
    assert_eq!((s.target.as_str(), s.relative.as_str(), s.folder.as_str(), s.arguments.as_str(), s.show), ("C:\\test\\a.exe", ".\\a.exe", "C:\\test", "-v \"é\"", 3));
    // What's written reads the same, whichever of its parts there are.
    let full = Lnk {
        target: "C:\\Program Files\\Ünïcode 語\\a b.exe".into(), relative: String::new(), arguments: "\"x y\" /z".into(), folder: "C:\\Program Files".into(),
        description: "What it is".into(), icon: "%ProgramFiles%\\i.ico".into(), icon_index: -101, show: 7,
    };
    let app = Lnk { target: "shell:AppsFolder\\VEILOS.terminal".into(), show: 1, ..Lnk::default() };
    for l in [full, app] {
        assert_eq!(parse(&l.to_bytes(false)), Some(l));
    }
    // One with only a block for its target.
    let mut b = images::lnk()[..0x4C].to_vec();
    b[0x14..0x18].copy_from_slice(&0x280u32.to_le_bytes());
    b.extend(0x314u32.to_le_bytes());
    b.extend(0xA000_0001u32.to_le_bytes());
    let mut names = vec![0u8; 260 + 520];
    for (i, c) in "%windir%\\n.exe".bytes().enumerate() {
        names[i] = c;
        names[260 + i * 2] = c;
    }
    b.extend(names);
    assert_eq!(parse(&b).unwrap().target, "%windir%\\n.exe");
    assert_eq!(parse(b"MZ"), None);
    assert_eq!((stem("A.b.LNK"), stem(".lnk"), stem("a.txt"), stem("語"), stem("a語k")), (Some("A.b"), None, None, None, None));
}

#[test]
fn icons_of_files_and_programs() {
    use hosttests::gfx::icon::*;
    let program = images::icon_program();
    let program = hosttests::targets::Bin(&program);
    assert_eq!(description(&program).as_deref(), Some("Rig Browser"));
    // The size closest to what's wanted, not smaller if there's a choice.
    for (want, side) in [(1, 4), (4, 4), (5, 8), (64, 8)] {
        for icon in [from_ico(&images::ico(), want), from_program(&program, 0, want), from_program(&program, -7, want)] {
            let Some(Icon::Pixels(w, h, px)) = icon else { panic!("{want}: {icon:?}") };
            assert_eq!((w, h), (side, side));
            if side == 4 {
                // Its left column clear by the mask, red at the top, black at the bottom.
                assert_eq!(px[..8], [255, 0, 0, 0, 255, 0, 0, 255]);
                assert_eq!(px[52..56], [0, 0, 0, 255]);
            } else {
                assert!(px.chunks(4).all(|p| p == [0, 0, 255, 128]));
            }
        }
    }
    assert_eq!(from_program(&program, 1, 32), None);
    assert_eq!(from_program(&program, -8, 32), None);
    assert_eq!(from_program(&hosttests::targets::Bin(&images::pe()), 0, 32), None);
}

/// Rich edit controls: an RTF document's text.
#[test]
fn rtf_text() {
    let decode = |cp: u32, b: &[u8]| {
        assert_eq!(cp, 1252);
        b.iter().map(|&b| b as u16).collect()
    };
    let read = |b: &[u8]| String::from_utf16(&hosttests::rtf::text(b, &decode)).unwrap();
    assert_eq!(read(hosttests::targets::RTF), "LICENCE\r\n\u{b7}\tcaf\u{e9} \u{201c}a\u{201d}\u{a0}{b}\r\n\u{f0b7}x\u{2014}y");
    assert_eq!(read(b"{\\rtf1 a{\\header no}b\\"), "ab");
    assert_eq!(read(b"}"), "");
    assert!(hosttests::rtf::is_rtf(b"{\\rtf1}") && !hosttests::rtf::is_rtf(b"plain"));
}

/// A shortcut's properties, as IPropertyStore sets them, in its file.
#[test]
fn shortcut_properties() {
    use hosttests::props::{from_blocks, to_block};
    let all = hosttests::targets::props_seed();
    let b = to_block(&all[..1]);
    // [MS-PROPSTORE]: the block, a set, a value of 26 characters and a NUL.
    assert_eq!(b.len(), 8 + 24 + (9 + 4 + 4 + 56) + 4 + 4);
    assert_eq!((&b[4..8], &b[12..16]), (&[9, 0, 0, 0xA0][..], &b"1SPS"[..]));
    // Another block before it, and nothing after.
    let mut file = vec![12, 0, 0, 0, 5, 0, 0, 0xA0, 1, 2, 3, 4];
    file.extend(to_block(&all));
    file.extend([0; 4]);
    let read = from_blocks(&file);
    assert!(read.len() == 4 && all.iter().all(|p| read.contains(p)));
    assert!(from_blocks(&[]).is_empty() && to_block(&[]).is_empty());
}

/// VEILOS's cmd.exe: what lines stand for (win32/cmd/src/lang.rs).
#[test]
fn command_lines() {
    use hosttests::cmd_lang::*;
    struct Env(bool);
    impl Names for Env {
        fn get(&self, n: &str) -> Option<String> {
            match n.to_ascii_uppercase().as_str() {
                "NAME" => Some("Hello World".into()),
                _ => None,
            }
        }
        fn argument(&self, n: usize) -> Option<String> {
            ["me.bat", "one", "\"two three\""].get(n).map(|s| s.to_string())
        }
        fn all(&self) -> String {
            "one \"two three\"".into()
        }
        fn modified(&self, how: &str, value: &str) -> String {
            format!("<{how}|{value}>")
        }
        fn batch(&self) -> bool {
            self.0
        }
    }
    let at_prompt = |s: &str| expand(s, &Env(false));
    let in_file = |s: &str| expand(s, &Env(true));
    assert_eq!(at_prompt("%name%! %NOPE% 50% %%"), "Hello World! %NOPE% 50% %%");
    assert_eq!(in_file("%name%! [%NOPE%] %%i %1 %~2 %~dp0 %* %9"), "Hello World! [] %i one <|\"two three\"> <dp|me.bat> one \"two three\" ");
    assert_eq!(in_file("%NAME:~0,5%|%NAME:~-5%|%NAME:~1,-1%|%NAME:o=0%|%NAME:* =%"), "Hello|World|ello Worl|Hell0 W0rld|World");

    let simple = |s: &str| Node::Simple(s.into(), vec![]);
    assert_eq!(parse("echo a & echo b"), Ok(Node::All(vec![simple("echo a "), simple("echo b")])));
    assert_eq!(parse("echo \"a & b\" ^& c"), Ok(simple("echo \"a & b\" & c")));
    assert_eq!(
        parse("prog x>out 2>&1"),
        Ok(Node::Simple("prog x ".into(), vec![Redirect { fd: 1, to: To::Write("out".into()) }, Redirect { fd: 2, to: To::Same(1) }]))
    );
    assert_eq!(parse("echo a1>f"), Ok(Node::Simple("echo a1".into(), vec![Redirect { fd: 1, to: To::Write("f".into()) }])));
    assert_eq!(parse("a | b"), Ok(Node::Pipe("a ".into(), "b".into())));
    // A bracket is open: another line is asked for; closed, it's one command.
    assert_eq!(parse("if exist x ("), Err(Wrong::More));
    let Ok(Node::If { not: true, fold: true, test, yes, no }) = parse("if /i not a==B (\n echo y\n) else echo n") else { panic!() };
    assert_eq!(test, Test::Compare("a".into(), "==".into(), "B".into()));
    assert_eq!(*yes, Node::Group(Box::new(simple("echo y")), vec![]));
    assert_eq!(*no, simple("echo n"));
    assert!(matches!(parse("if a = b"), Err(Wrong::Here(_))));
    assert!(matches!(parse(")"), Err(Wrong::Here(_))));

    let Ok(Node::For { kind, options, var: 'a', set, body }) = parse("for /f \"tokens=1,2 delims=,\" %a in ('type x') do echo %a %~nxa %b") else { panic!() };
    assert_eq!((kind.as_str(), options.as_str(), set.as_str()), ("/F", "\"tokens=1,2 delims=,\"", "'type x'"));
    let done = put(&body, &[('a', "1".into()), ('b', "2".into())], &|h, v| format!("<{h}|{v}>"));
    assert_eq!(done, simple("echo 1 <nx|1> 2"));

    assert_eq!(words("a \"b c\",d=e"), ["a", "\"b c\"", "d", "e"]);
    for (line, name, rest) in [("cd..", "cd", ".."), ("echo.x", "echo", ".x"), ("dir/b", "dir", "/b"), ("dir.exe a", "dir.exe", " a"), ("\"C:\\a b\\c.exe\" d", "C:\\a b\\c.exe", " d")] {
        assert_eq!(split_command(line), (name.into(), rest.into()));
    }
    for (name, pattern, yes) in [("a.txt", "*.TXT", true), ("a.txt", "*.*", true), ("a", "*.*", true), ("ab.c", "?.c", false), ("abcabd", "*abd", true)] {
        assert_eq!(fits(name, pattern), yes, "{name} {pattern}");
    }
    let mut set = vec![];
    let mut calc = |s: &str| sum(s, &|n| if n == "x" { 5 } else { 0 }, &mut |n, v| set.push((n.to_string(), v)));
    assert_eq!(calc("1+2*3"), Some(7));
    assert_eq!(calc("(1+2)*3 << 2"), Some(36));
    assert_eq!(calc("a=x*2, x-=1"), Some(4));
    assert_eq!(calc("0x10 + 010 - -1"), Some(25));
    assert_eq!(calc("1/0"), None);
    assert_eq!(calc("1+"), None);
    assert_eq!(set, [("a".to_string(), 10), ("x".to_string(), 4)]);
}

/// The commands installers register to remove their programs.
#[test]
fn uninstall_lines() {
    use hosttests::userland::uninstall_line::{is_uninstaller, split};
    let there = [r"C:\Program Files\Foo Bar\uninst.exe", r"C:\Program.exe", r"C:\Old\setup.exe", "MsiExec.exe", r"C:\my.exe files\un.exe"];
    let find = |p: &str| there.iter().find(|t| t.eq_ignore_ascii_case(p)).map(|t| t.to_string());
    let is = |line: &str, program: &str, args: &str| assert_eq!(split(line, &find), Some((program.to_string(), args.to_string())), "{line}");
    is(r#""C:\Program Files\Foo Bar\uninst.exe""#, there[0], "");
    is(r#" "C:\Program Files\Foo Bar\uninst.exe" /S  /D=C:\a b "#, there[0], r"/S  /D=C:\a b");
    // Without quotes, and never C:\Program.exe instead.
    is(r"C:\Program Files\Foo Bar\uninst.exe", there[0], "");
    is(r"c:\program files\foo bar\UNINST.EXE /S C:\Old\setup.exe", there[0], r"/S C:\Old\setup.exe");
    is(r"C:\my.exe files\un.exe -x", there[4], "-x");
    is(r"C:\Program Files\Foo Bar\uninst /S", there[0], "/S");
    is(r"C:\Old\setup -remove", there[2], "-remove");
    // Packages: /I asks what to change, /X removes.
    is("MsiExec.exe /I{AB-1}", "MsiExec.exe", "/X{AB-1}");
    is("msiexec /i {AB-1} /qb", "MsiExec.exe", "/X{AB-1} /qb");
    is("MsiExec.exe /X{AB-1}", "MsiExec.exe", "/X{AB-1}");
    is(r"C:\Old\setup.exe /i{AB-1}", there[2], "/i{AB-1}");
    for gone in [r#""C:\Gone\u.exe" /S"#, r"C:\Gone\u.exe /S", r#""C:\Old\setup.exe"#, "", "\"\"", "語 語"] {
        assert_eq!(split(gone, &find), None, "{gone}");
    }
    // "C:\Program Files\Gone\u.exe" isn't "C:\Program" with arguments.
    assert_eq!(split(r"C:\Program Files\Gone\u.exe", &find), None);
    for (name, yes) in [("Uninstall Foo.lnk", true), ("unins000.exe", true), ("uninst.exe", true), ("Foo uninstaller", true), ("Uninspired.exe", false), ("Reunion", false), ("unins", false)] {
        assert_eq!(is_uninstaller(name), yes, "{name}");
    }
}

// -----| the screen off, and sleep |-----

#[test]
fn idle_settings() {
    use hosttests::sys::idle::*;
    let mut s = Settings::default();
    assert_eq!(write(&s), "VSL1\n");
    s[0] = Chosen { screen: Some(120), sleep: None, lid: Some(Lid::Lock) };
    s[1] = Chosen { screen: None, sleep: Some(0), lid: Some(Lid::Nothing) };
    assert_eq!(read(&write(&s)), s);
    // What isn't understood is left as at the start.
    assert_eq!(read(""), Settings::default());
    assert_eq!(read("VPW1\nmains.sleep=60\n"), Settings::default());
    let odd = read("VSL1\nmains.sleep=soon\nmains.screen=99999999\nmains.lid=open\nroof.lid=sleep\nbattery.sleep=60\nx\n=\n");
    assert_eq!(odd, [Chosen { sleep: Some(60), ..Default::default() }, Chosen::default()]);
    // A PC that isn't a laptop doesn't sleep unless asked to.
    assert_eq!(odd[1].plan(start(Source::Mains, false)).sleep, 0);
    assert_eq!(odd[1].plan(start(Source::Mains, true)).sleep, 1800);
    assert_eq!(odd[0].plan(start(Source::Battery, true)), Plan { screen: 300, sleep: 60, lid: Lid::Sleep });
}

#[test]
fn idle_times() {
    use hosttests::sys::idle::*;
    let up: Vec<u32> = std::iter::successors(Some(60), |s| Some(next(*s, 1))).take(14).map(|s| s / 60).collect();
    assert_eq!(up, [1, 2, 3, 5, 10, 15, 20, 30, 45, 60, 120, 180, 0, 0]);
    assert_eq!((next(0, -1), next(60, -1), next(0, -13)), (10_800, 60, 60));
    // One only the file can say: its neighbours.
    assert_eq!((next(90, 1), next(90, -1), next(20, -1), next(20, 1), next(80_000, 1)), (120, 60, 60, 60, 0));
    assert_eq!((words(0), words(60), words(5400), words(7200), words(20)), ("Never".into(), "1 minute".into(), "90 minutes".into(), "2 hours".into(), "20 seconds".into()));
    let p = Plan { screen: 60, sleep: 120, lid: Lid::Sleep };
    assert_eq!(due(&p, 59_999, 0, 0, 0, 0), (false, false));
    assert_eq!(due(&p, 120_000, 0, 0, 0, 0), (true, true));
    // A film keeps both off; a download, sleep; so does work.
    assert_eq!(due(&p, 500_000, 0, 500_000, 0, 0), (false, false));
    assert_eq!(due(&p, 500_000, 0, 0, 500_000, 0), (true, false));
    assert_eq!(due(&p, 500_000, 0, 0, 0, 400_000), (true, false));
    assert_eq!(due(&Plan { screen: 0, sleep: 0, ..p }, u64::MAX, 0, 0, 0, 0), (false, false));
}

#[test]
fn a_time_servers_answer() {
    use hosttests::ntp::*;
    let nonce = *b"question";
    let asked = question(&nonce);
    assert_eq!((asked[0], &asked[40..]), (0x23, &nonce[..]));
    // Came at 2026-12-31 12:00:00.250 UTC and left 100 ms later; 1900 is
    // 2208988800 s before 1970.
    let secs = (1_798_718_400u64 + 2_208_988_800) as u32;
    let mut p = [0u8; 48];
    (p[0], p[1]) = (4 << 3 | 4, 3);
    p[24..32].copy_from_slice(&nonce);
    p[32..36].copy_from_slice(&secs.to_be_bytes());
    p[36..40].copy_from_slice(&0x4000_0000u32.to_be_bytes());
    p[40..44].copy_from_slice(&secs.to_be_bytes());
    p[44..48].copy_from_slice(&0x5999_999Au32.to_be_bytes());
    let noon = (11_644_473_600i64 + 1_798_718_400) * 1000;
    // 140 ms in all: 20 of them the way back.
    assert_eq!(answer(&p, &nonce, 140), Some(noon + 370));
    // Past 2036, when the seconds start again.
    let mut later = p;
    later[32..48].fill(0);
    later[43] = 1;
    assert_eq!(answer(&later, &nonce, 0), Some((9_435_484_800 + (1i64 << 32) + 1) * 1000));
    // Somebody else's, a clock not set, "don't ask me", cut short.
    assert_eq!(answer(&p, b"somebody", 140), None);
    for (at, v) in [(0, 0xE4), (0, 0x23), (1, 0), (1, 16)] {
        let mut q = p;
        q[at] = v;
        assert_eq!(answer(&q, &nonce, 140), None);
    }
    assert_eq!(answer(&p[..47], &nonce, 140), None);
}

#[test]
fn a_clock_chip_that_keeps_local_time_is_noticed() {
    use hosttests::sys::timezone::*;
    // One test at a time has the zone (the other here only looks at ZONES).
    let zone = |key: &str| ZONES.iter().position(|z| z.key == key).unwrap();
    let july = secs_of(&hosttests::gui::ui_runtime::DateTime { year: 2026, month: 7, day: 1, hour: 12, minute: 0, second: 0 });
    let _ = set_zone(zone("UTC"));
    assert!(!notice_local(0, july) && !notice_local(3600, july));
    let _ = set_zone(zone("GMT Standard Time"));
    assert!(!notice_local(0, july) && !notice_local(-3600, july) && !notice_local(4000, july));
    assert!(notice_local(3605, july) && rtc_local());
    // It says so once.
    assert!(!notice_local(3605, july));
}
