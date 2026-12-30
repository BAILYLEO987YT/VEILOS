//! A made-up Wi-Fi card (`wifi-test` feature), to try the desktop's Wi-Fi
//! panel in QEMU, which emulates no Wi-Fi card. It hears the same networks
//! every time and takes as long as a real one; it carries no traffic. Never
//! in a normal build. tools/wifi_test drives it.

use alloc::{string::String, vec, vec::Vec};
use spin::Mutex;

use super::iwlwifi::{security_for, Bss};
use super::wifi::Card;

/// The password of every network here that has one.
const PASSWORD: &[u8] = b"correct horse";

struct Fake {
    running: bool,
    heard: Vec<Bss>,
    on: Option<Vec<u8>>,
    channel: u8,
}

static CARD: Mutex<Fake> = Mutex::new(Fake { running: false, heard: Vec::new(), on: None, channel: 0 });

pub fn card<R>(f: impl FnOnce(&mut dyn Card) -> R) -> Option<R> {
    Some(f(&mut *CARD.lock()))
}

pub fn try_card<R>(f: impl FnOnce(&mut dyn Card) -> R) -> Option<R> {
    Some(f(&mut *CARD.try_lock()?))
}

pub fn attach(_: [u8; 6], _: u64) {}

fn wait(ms: u64) {
    let end = crate::arch::time::now_ms() + ms;
    while crate::arch::time::now_ms() < end {
        core::hint::spin_loop();
    }
}

fn bss(n: u8, ssid: &[u8], signal: i8, akm: u8) -> Bss {
    let rsn = (akm != 0).then(|| vec![1, 0, 0x00, 0x0F, 0xAC, 4, 1, 0, 0x00, 0x0F, 0xAC, 4, 1, 0, 0x00, 0x0F, 0xAC, akm, 0, 0]);
    Bss {
        bssid: [2, 0, 0, 0, 0, n], ssid: ssid.to_vec(), channel: 6, signal, privacy: akm != 0, rsn, wpa: false,
        beacon_int: 100, capability: 0, rates: Vec::new(), newer: Default::default(), last_seen: 0,
    }
}

/// The same on channel 100, 80 MHz wide.
fn on_5ghz(b: Bss) -> Bss {
    let mut e = vec![45, 26, 0xEF, 0x09, 0x17, 0xFF, 0xFF];
    e.resize(28, 0);
    e.extend_from_slice(&[61, 22, 100, 5]);
    e.resize(28 + 24, 0);
    e.extend_from_slice(&[221, 7, 0, 0x50, 0xF2, 2, 1, 1, 0]);
    e.extend_from_slice(&[191, 12, 0xB2, 0x01, 0x80, 0x03, 0xFA, 0xFF, 0, 0, 0xFA, 0xFF, 0, 0]);
    e.extend_from_slice(&[192, 5, 1, 106, 0, 0, 0]);
    Bss { channel: 100, newer: super::ht::Elements::of(&e), ..b }
}

impl Card for Fake {
    fn running(&self) -> bool {
        self.running
    }

    fn up(&mut self) -> Result<(), String> {
        wait(500);
        self.running = true;
        Ok(())
    }

    fn scan(&mut self) -> Result<usize, String> {
        wait(3000);
        self.heard = vec![
            bss(1, b"Home network", -45, 2), on_5ghz(bss(2, b"Home network", -72, 2)), bss(3, b"Cafe (free)", -58, 0),
            bss(4, b"", -60, 2), bss(5, b"New router", -62, 8), bss(6, b"Office", -66, 1),
            bss(7, b"A network with a name of 32 chars", -72, 2), bss(8, "Caf\u{e9} \u{fc}ber".as_bytes(), -75, 2),
            bss(9, b"Silent", -80, 2), bss(10, b"Upstairs", -83, 2), bss(11, b"Next door", -88, 2),
        ];
        Ok(self.heard.len())
    }

    fn heard(&self) -> &[Bss] {
        &self.heard
    }

    fn on(&self) -> Option<Vec<u8>> {
        self.on.clone()
    }

    fn channel(&self) -> Option<u8> {
        self.on.is_some().then_some(self.channel)
    }

    /// Comes and goes, a step every 4 seconds.
    fn signal(&self) -> Option<i8> {
        self.on.as_ref().map(|_| [-45, -60, -72, -85][(crate::arch::time::now_ms() / 4000 % 4) as usize])
    }

    fn connect(&mut self, ssid: &[u8], pass: Option<&[u8]>) -> Result<(), String> {
        self.on = None;
        let bss = super::iwlwifi::best_bss(&self.heard, ssid, super::wifi::band_of(ssid)).ok_or("no network found by the scan")?;
        let (wpa, pmk, _) = security_for(&bss, pass)?;
        wait(1500);
        if ssid == b"Silent" {
            return Err(String::from("the AP didn't answer authentication"));
        }
        if wpa && pmk != super::wpa::pmk(PASSWORD, ssid) {
            return Err(String::from("handshake not finished (wrong password?)"));
        }
        crate::serial_println!("[WIFI] test card: on {}, channel {}", bss.ssid_text(), bss.channel);
        self.channel = bss.channel;
        self.on = Some(ssid.to_vec());
        Ok(())
    }

    fn leave(&mut self) {
        crate::serial_println!("[WIFI] test card: off the network");
        self.on = None;
    }

    fn identity(&self) -> ([u8; 6], u64) {
        ([2, 0, 0, 0, 0, 0], 0)
    }
}
