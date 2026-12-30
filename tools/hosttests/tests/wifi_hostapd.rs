//! Joining an access point's own software, hostapd, with the kernel's code.
//! tools/wpa_test/run.sh builds hostapd with a socket for a radio (driver.c
//! there says what goes over it) and runs this; without it nothing is tested.
//!
//! The steps are those of iwlwifi.rs and ath10k.rs, which can't be run here;
//! what the frames say and what the keys are is the code they share.

use std::io::{Error, Result as Io};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use hosttests::drivers::net::{bss::*, pmf::{self, Do, Guard}, sae, wifi_saved::Secret, wpa::{Akm, Handshake}};

const US: [u8; 6] = [2, 0, 0, 0, 0, 7];
const AP: [u8; 6] = [2, 0, 0, 0, 0, 1];

fn random(b: &mut [u8]) {
    use std::io::Read;
    std::fs::File::open("/dev/urandom").unwrap().read_exact(b).unwrap();
}

/// hostapd with these lines of configuration, and a station near it.
struct Air {
    hostapd: Child,
    socket: OwnedFd,
    dir: std::path::PathBuf,
    /// Keys hostapd has installed, and frames not looked at yet.
    keys: Vec<(u8, u8, [u8; 16])>,
    waiting: Vec<(u8, Vec<u8>)>,
}

fn connect(path: &std::path::Path) -> Io<OwnedFd> {
    unsafe {
        let s = OwnedFd::from_raw_fd(libc::socket(libc::AF_UNIX, libc::SOCK_SEQPACKET, 0));
        let mut a: libc::sockaddr_un = std::mem::zeroed();
        a.sun_family = libc::AF_UNIX as u16;
        for (to, from) in a.sun_path.iter_mut().zip(path.as_os_str().as_encoded_bytes()) { *to = *from as _ }
        match libc::connect(s.as_raw_fd(), &a as *const _ as _, size_of_val(&a) as u32) {
            0 => Ok(s),
            _ => Err(Error::last_os_error()),
        }
    }
}

impl Air {
    fn new(name: &str, config: &str) -> Option<Self> {
        let Some(hostapd) = std::env::var_os("HOSTAPD") else {
            eprintln!("{name}: not run (tools/wpa_test/run.sh does)");
            return None;
        };
        let dir = std::env::temp_dir().join(format!("veilos-wpa-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let base = "interface=air\ndriver=none\nhw_mode=g\nchannel=6\nauth_algs=1\nwpa=2\nrsn_pairwise=CCMP\n";
        std::fs::write(dir.join("conf"), format!("{base}{config}ctrl_interface={}\n", dir.join("ctl").display())).unwrap();
        let log = std::fs::File::create(dir.join("log")).unwrap();
        let hostapd = Command::new(hostapd).arg("-ddK").arg(dir.join("conf")).env("VEILOS_AIR", dir.join("air"))
            .stdout(Stdio::from(log.try_clone().unwrap())).stderr(log).spawn().unwrap();
        for _ in 0..200 {
            if let Ok(socket) = connect(&dir.join("air")) {
                return Some(Air { hostapd, socket, dir, keys: Vec::new(), waiting: Vec::new() });
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("hostapd didn't start: see {}", dir.join("log").display());
    }

    /// As hostapd_cli does.
    fn tell(&self, command: &str) {
        let here = std::os::unix::net::UnixDatagram::bind(self.dir.join("cli")).unwrap();
        here.send_to(command.as_bytes(), self.dir.join("ctl/air")).unwrap();
        let mut b = [0; 64];
        let n = here.recv(&mut b).unwrap();
        assert_eq!(&b[..n], b"OK\n");
        std::fs::remove_file(self.dir.join("cli")).unwrap();
    }

    fn say(&self, kind: u8, b: &[u8]) {
        let m = [&[kind], b].concat();
        assert_eq!(unsafe { libc::send(self.socket.as_raw_fd(), m.as_ptr() as _, m.len(), 0) }, m.len() as isize);
    }

    /// The next message `want` takes, within `ms`; others wait their turn.
    fn hear(&mut self, ms: u64, want: impl Fn(u8, &[u8]) -> bool) -> Option<Vec<u8>> {
        let end = Instant::now() + Duration::from_millis(ms);
        loop {
            if let Some(i) = self.waiting.iter().position(|(k, b)| want(*k, b)) {
                return Some(self.waiting.remove(i).1);
            }
            let left = end.saturating_duration_since(Instant::now()).as_millis() as i32;
            let mut p = libc::pollfd { fd: self.socket.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            if unsafe { libc::poll(&mut p, 1, left) } <= 0 {
                return None;
            }
            let mut b = [0u8; 4096];
            let n = unsafe { libc::recv(self.socket.as_raw_fd(), b.as_mut_ptr() as _, b.len(), 0) };
            if n <= 0 {
                return None;
            }
            match (b[0], &b[1..n as usize]) {
                (b'K', k) => self.keys.push((k[0], k[1], k[2..18].try_into().unwrap())),
                (kind, m) => self.waiting.push((kind, m.to_vec())),
            }
        }
    }

    fn management(sub: u8, body: &[u8]) -> Vec<u8> {
        [&[sub << 4, 0, 0, 0][..], &AP, &US, &AP, &[0, 0], body].concat()
    }

    fn ask(&mut self, sub: u8, body: &[u8], reply: u8) -> Vec<u8> {
        self.say(b'F', &Self::management(sub, body));
        self.hear(3000, |k, f| k == b'F' && f[0] >> 4 == reply).expect("no answer")
    }

    fn beacon(&mut self) -> Bss {
        self.say(b'S', &[]);
        let f = self.hear(3000, |k, _| k == b'B').expect("no beacon");
        Bss::from_frame(&f, -50, 6)
    }
}

impl Drop for Air {
    fn drop(&mut self) {
        let _ = self.hostapd.kill();
        let _ = self.hostapd.wait();
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.dir);
        } else {
            eprintln!("hostapd's log: {}", self.dir.join("log").display());
        }
    }
}

impl sae::Air for Air {
    fn send(&mut self, body: &[u8]) -> Result<(), String> {
        self.say(b'F', &Air::management(11, body));
        Ok(())
    }
    fn next(&mut self, ms: u64) -> Result<Option<Vec<u8>>, String> {
        Ok(self.hear(ms, |k, f| k == b'F' && f[0] >> 4 == 11).map(|f| f[24..].to_vec()))
    }
}

struct Joined {
    keys: Handshake,
    guard: Guard,
    access: Access,
    /// How often it was told to come back later.
    waits: u32,
}

fn join(air: &mut Air, ssid: &[u8], secret: &Secret) -> Result<Joined, String> {
    let mut bss = air.beacon();
    if bss.hidden() {
        // Asked for another name it says nothing.
        air.say(b'F', &Air::management(4, &probe_request(b"Other", 6)));
        assert!(air.hear(200, |k, f| k == b'F' && f[0] >> 4 == 5).is_none());
        let f = air.ask(4, &probe_request(ssid, 6), 5);
        let mut heard = vec![bss];
        note_bss(&mut heard, Bss::from_frame(&f, -50, 6));
        bss = heard.pop().unwrap();
        assert!(heard.is_empty());
    }
    assert_eq!(bss.ssid, ssid);
    let access = security_for(&bss, secret)?;
    let akm = access.akm.unwrap();
    let mut pmk = access.pmk;
    if akm == Akm::Sae {
        let pwe = if access.h2e {
            sae::for_addresses(&sae::hash_to_element(&access.password, ssid), &US, &AP)
        } else {
            sae::hunt(&access.password, &US, &AP).unwrap()
        };
        pmk = sae::authenticate(air, pwe, access.h2e, &mut random)?;
    } else {
        let a = air.ask(11, &[0, 0, 1, 0, 0, 0], 11);
        assert_eq!(a[28..30], [0, 0]);
    }
    let body = assoc_request(&bss, &access.ours);
    let mut waits = 0;
    loop {
        let a = air.ask(0, &body, 1);
        match u16::from_le_bytes([a[26], a[27]]) {
            0 => break,
            30 if waits < 3 => {
                waits += 1;
                std::thread::sleep(Duration::from_millis(try_again_after(&a[30..])));
            }
            s => return Err(format!("association refused ({s})")),
        }
    }
    let mut snonce = [0; 32];
    random(&mut snonce);
    let mut j = Joined { keys: Handshake::new(akm, pmk, AP, US, snonce, access.ours.clone(), access.theirs.clone()), guard: Guard::default(), access, waits };
    while !j.keys.done() {
        keys(air, &mut j, 3000).ok_or(if j.keys.begun() { "handshake not finished (wrong password?)" } else { "no handshake" })?;
    }
    // Message 4 has to reach it: then it has the same keys.
    let tk = j.keys.tk().unwrap();
    for _ in 0..20 {
        if air.keys.contains(&(b'c', 0, tk)) { return Ok(j) }
        air.hear(100, |_, _| false);
    }
    Err(format!("hostapd has other keys: {:?}", air.keys))
}

/// Answer one key message.
fn keys(air: &mut Air, j: &mut Joined, ms: u64) -> Option<()> {
    let e = air.hear(ms, |k, _| k == b'E')?;
    let Some(step) = j.keys.handle(&e) else { return Some(()) };
    if let Some(r) = &step.reply { air.say(b'E', r) }
    if let Some((id, k)) = &step.gtk {
        air.hear(20, |_, _| false);
        assert!(air.keys.contains(&(b'c', *id, k[..].try_into().unwrap())), "{}", step.what);
    }
    if let Some(k) = step.igtk {
        assert!(air.keys.contains(&(b'b', k.0 as u8, k.2)));
        j.guard.set(k);
    }
    Some(())
}

const SAE: &str = "ssid=Home\nwpa_key_mgmt=SAE\nieee80211w=2\nsae_password=correct horse\n";

fn typed(p: &str) -> Secret {
    Secret::Password(p.as_bytes().to_vec())
}

#[test]
fn wpa2_hidden() {
    let Some(mut air) = Air::new("wpa2_hidden", "ssid=Quiet\nwpa_key_mgmt=WPA-PSK\nwpa_passphrase=correct horse\nignore_broadcast_ssid=1\n") else { return };
    let j = join(&mut air, b"Quiet", &typed("correct horse")).unwrap();
    // Again with what is kept.
    assert!(matches!(j.access.keep, Secret::Key(_)));
    join(&mut air, b"Quiet", &j.access.keep).unwrap();
    assert!(join(&mut air, b"Quiet", &typed("correct house")).err().unwrap().contains("password"));
}

/// Zeros in the name's place, as some do it.
#[test]
fn wpa3_hidden_as_zeros() {
    let Some(mut air) = Air::new("wpa3_zeros", &format!("{SAE}ignore_broadcast_ssid=2\n")) else { return };
    join(&mut air, b"Home", &typed("correct horse")).unwrap();
}

#[test]
fn wpa3_hunting_and_pecking() {
    let Some(mut air) = Air::new("wpa3_hunt", &format!("{SAE}sae_pwe=0\n")) else { return };
    let j = join(&mut air, b"Home", &typed("correct horse")).unwrap();
    assert!(!j.access.h2e && j.access.keep == Secret::Wpa3(b"correct horse".to_vec()));
}

#[test]
fn wpa3_hash_to_element() {
    let Some(mut air) = Air::new("wpa3_h2e", &format!("{SAE}sae_pwe=1\n")) else { return };
    let j = join(&mut air, b"Home", &typed("correct horse")).unwrap();
    assert!(j.access.h2e);
}

/// It wants its token back before it does any sums.
#[test]
fn wpa3_busy() {
    for pwe in 0..2 {
        let Some(mut air) = Air::new(&format!("wpa3_busy{pwe}"), &format!("{SAE}sae_pwe={pwe}\nsae_anti_clogging_threshold=0\n")) else { return };
        join(&mut air, b"Home", &typed("correct horse")).unwrap();
        let log = std::fs::read_to_string(air.dir.join("log")).unwrap();
        assert!(log.contains("anti-clogging"), "no token was asked for");
    }
}

#[test]
fn wpa3_wrong_password() {
    for pwe in 0..2 {
        let Some(mut air) = Air::new(&format!("wpa3_wrong{pwe}"), &format!("{SAE}sae_pwe={pwe}\n")) else { return };
        let e = join(&mut air, b"Home", &typed("correct house")).err().unwrap();
        assert!(e.contains("password"), "{e}");
    }
}

/// Both kinds: WPA2, as the laptop's card is slow with protected frames.
#[test]
fn wpa2_and_wpa3() {
    let Some(mut air) = Air::new("wpa2_wpa3", "ssid=Home\nwpa_key_mgmt=WPA-PSK SAE\nieee80211w=1\nsae_require_mfp=1\nwpa_passphrase=correct horse\n") else { return };
    assert_eq!(join(&mut air, b"Home", &typed("correct horse")).unwrap().access.akm, Some(Akm::Psk));
}

/// The PC comes back without having said that it left (it lost power): the
/// access point asks whom it has on its list, and says to come back later.
#[test]
fn wpa3_back_too_soon() {
    let Some(mut air) = Air::new("wpa3_back", SAE) else { return };
    let j = join(&mut air, b"Home", &typed("correct horse")).unwrap();
    assert_eq!(j.waits, 0);
    let j = join(&mut air, b"Home", &j.access.keep).unwrap();
    assert!(j.waits > 0);
}

/// Asked if we are still there, as when someone else says to be us.
#[test]
fn wpa3_still_there() {
    let Some(mut air) = Air::new("wpa3_query", SAE) else { return };
    let mut j = join(&mut air, b"Home", &typed("correct horse")).unwrap();
    // Someone with our address asks to join.
    let bss = air.beacon();
    let body = assoc_request(&bss, &j.access.ours);
    let a = air.ask(0, &body, 1);
    assert_eq!(a[26], 30);
    let f = air.hear(2000, |k, f| k == b'F' && f[0] >> 4 == 13).expect("no question");
    let decrypted = f[1] & 0x40 != 0;
    assert!(decrypted);
    let answer = j.guard.action(pmf::body(&f, decrypted), decrypted).expect("no answer");
    let mut f = pmf::protect(&Air::management(13, &answer), 1);
    f.extend([0; 8]);
    air.say(b'F', &f);
    air.hear(300, |_, _| false);
    // It knows us still: another one is refused again.
    assert_eq!(air.ask(0, &body, 1)[26], 30);
    let log = std::fs::read_to_string(air.dir.join("log")).unwrap();
    assert!(log.contains("Reply to pending SA Query received"), "our answer wasn't taken");
}

/// New group keys as time goes by, and then the access point sends us off,
/// protected with our own key, and everyone, signed with the last one.
#[test]
fn wpa3_group_keys_and_sent_off() {
    let Some(mut air) = Air::new("wpa3_group", &format!("{SAE}wpa_group_rekey=1\n")) else { return };
    let mut j = join(&mut air, b"Home", &typed("correct horse")).unwrap();
    for _ in 0..3 {
        keys(&mut air, &mut j, 3000).expect("no new group key");
    }
    for who in ["02:00:00:00:00:07", "ff:ff:ff:ff:ff:ff"] {
        air.tell(&format!("DEAUTHENTICATE {who} reason=2"));
        let f = loop {
            match air.hear(2000, |k, f| k == b'E' || k == b'F' && f[0] >> 4 == 12) {
                Some(f) if f[0] == 0xC0 => break f,
                Some(_) => {}
                None => panic!("not sent off ({who})"),
            }
        };
        let (decrypted, to_all) = (f[1] & 0x40 != 0, f[4] & 1 != 0);
        assert_eq!((decrypted, to_all), (!who.starts_with("ff"), who.starts_with("ff")));
        assert!(j.guard.believe(&f, decrypted, 1000), "not believed: {f:02x?}");
        assert_eq!((j.guard.tick(1000), &pmf::body(&f, decrypted)[..2]), (Do::Nothing, &[2, 0][..]));
        if to_all {
            assert!(!j.guard.believe(&f, decrypted, 1000), "played again");
        }
    }
}
