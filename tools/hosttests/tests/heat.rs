//! Heat: what the sensors' registers say, when VEILOS warns and turns the PC
//! off, and the firmware's thermal zones and sleep methods, on made-up
//! firmware (tools/thermal_test/zone.asl).

use hosttests::sys::aml::{Error, Host, Interp, IO, Object, R};
use hosttests::sys::heat::*;
use hosttests::sys::zones::{self, Zones};

const ZONE: &[u8] = include_bytes!("../../thermal_test/zone.aml");

// -----| registers |-----

#[test]
fn amd_registers() {
    // 60.0 on the plain scale; the same bits on the one from -49, chosen by
    // bit 19 (Zen) or bits 16 and 17.
    let at = |t: u32| t * 8 << 21;
    assert_eq!(amd(at(60), true, 0), Some(60));
    assert_eq!(amd(at(109) | 1 << 19, true, 0), Some(60));
    assert_eq!(amd(at(109) | 3 << 16, true, 0), Some(60));
    assert_eq!(amd(at(60) | 1 << 19, false, 0), Some(60));
    assert_eq!(amd(at(109) | 3 << 16, false, 0), Some(60));
    assert_eq!(amd(at(80), true, amd_offset(0x17, "AMD Ryzen 7 1700X Eight-Core Processor")), Some(60));
    assert_eq!(amd_offset(0x17, "AMD Ryzen 7 1700 Eight-Core Processor"), 0);
    assert_eq!(amd_offset(0x19, "AMD Ryzen 7 1700X"), 0);
    for bad in [0, u32::MAX, at(20) | 1 << 19, at(255)] {
        assert_eq!(amd(bad, true, 0), None, "{bad:#x}");
    }
    assert_eq!(amd_slows_at(1 | 36 << 16), Some(70));
    assert_eq!(amd_slows_at(36 << 16), None);
    assert_eq!(amd_slows_at(u32::MAX), None);
}

#[test]
fn nvidia_registers() {
    // A GTX 745 (GM107), a GTX 1080 (GP104), an RTX 2060 (TU106), an RTX 3080.
    assert_eq!(nvidia_chip(0x1170_00A2), 0x117);
    assert_eq!(nvidia_register(0x117), Some(0x20400));
    assert_eq!(nvidia_register(0x134), Some(0x20460));
    assert_eq!(nvidia_register(0x166), Some(0x20460));
    assert_eq!(nvidia_register(0x172), None);
    assert_eq!(nvidia_register(nvidia_chip(u32::MAX)), None);
    assert_eq!(nvidia_register(0x50), None);
    assert_eq!(nvidia(0x117, 41), Some(41));
    assert_eq!(nvidia(0x134, 1 << 29 | 41 << 8 | 0x80), Some(41));
    // Not valid, not set up, refused, gone.
    assert_eq!(nvidia(0x134, 41 << 8), None);
    for bad in [0, 0xBADF_1100, 0xBAD0_AC01, u32::MAX, 5000] {
        assert_eq!(nvidia(0x117, bad), None, "{bad:#x}");
        assert_eq!(nvidia(0x134, bad), None, "{bad:#x}");
    }
}

// -----| warnings |-----

fn feed(l: Limits, temps: &[i32]) -> Vec<Verdict> {
    let mut j = Judge::default();
    temps.iter().map(|&temp| j.feed(Reading { temp, ..Default::default() }, l)).collect()
}

const L: Limits = Limits { warn: Some(90), off: Some(100) };

#[test]
fn warns_once_until_it_cools() {
    use Verdict::*;
    assert_eq!(feed(L, &[50, 90, 95, 86, 85, 84, 90]), [Nothing, Hot, Nothing, Nothing, Nothing, Cooled, Hot]);
}

#[test]
fn turns_off_only_after_three() {
    use Verdict::*;
    assert_eq!(feed(L, &[50, 100, 120, 99, 100, 100, 100, 100, 80]), [Nothing, Hot, Nothing, Nothing, Nothing, Nothing, TurnOff, TurnOff, Cooled]);
    // No limit to turn off at: never.
    assert!(!feed(Limits { warn: Some(90), off: None }, &[50, 140, 141, 142, 143, 144]).contains(&TurnOff));
}

#[test]
fn a_stuck_sensor_never_turns_off() {
    assert!(!feed(L, &[127; 50]).contains(&Verdict::TurnOff));
    // One that moves is real, even if it was over from the start.
    assert!(feed(L, &[110, 111, 111, 112]).contains(&Verdict::TurnOff));
}

#[test]
fn what_the_part_says_itself() {
    let l = Limits { warn: Some(90), off: None };
    let mut j = Judge::default();
    let slowed = Reading { temp: 60, slowed: true, critical: false };
    assert_eq!(j.feed(slowed, l), Verdict::Hot);
    assert_eq!(j.feed(Reading { temp: 60, ..slowed }, l), Verdict::Nothing);
    assert_eq!(j.feed(Reading { temp: 60, slowed: false, critical: false }, l), Verdict::Cooled);
    let critical = Reading { temp: 100, slowed: true, critical: true };
    assert_eq!([(); 3].map(|_| j.feed(critical, l)), [Verdict::Hot, Verdict::Nothing, Verdict::TurnOff]);
    assert!(j.too_hot());
}

// -----| zones |-----

/// The test's ports: the temperature at 0x2FF, what's said at 0x4E2.
#[derive(Default)]
struct Ports {
    temp: u64,
    said: String,
    log: Vec<String>,
    broken: bool,
}

impl Host for Ports {
    fn read(&mut self, space: u8, addr: u64, _: u32) -> R<u64> {
        match (space, addr) {
            (IO, 0x2FF) if !self.broken => Ok(self.temp),
            _ => Err(Error(format!("read {space} {addr:#x}"))),
        }
    }
    fn write(&mut self, space: u8, addr: u64, _: u32, v: u64) -> R<()> {
        assert_eq!((space, addr), (IO, 0x4E2));
        self.said.push(v as u8 as char);
        Ok(())
    }
    fn sleep_ms(&mut self, _: u64) {}
    fn stall_us(&mut self, _: u64) {}
    fn now_us(&mut self) -> u64 {
        0
    }
    fn global_lock(&mut self, _: bool) -> R<()> {
        Ok(())
    }
    fn log(&mut self, line: &str) {
        self.log.push(line.into());
    }
}

struct Pc {
    i: Interp<Ports>,
    z: Zones,
}

impl Pc {
    fn new() -> Self {
        let mut i = Interp::new(Ports { temp: 40, ..Default::default() });
        assert!(!zones::present(&i));
        i.load(ZONE).unwrap();
        assert_eq!((i.problems, i.host.log.len()), (0, 0));
        assert!(zones::present(&i));
        i.start();
        let z = Zones::find(&mut i);
        Pc { i, z }
    }
    /// At this temperature: what the firmware is told.
    fn at(&mut self, temp: u64) -> String {
        self.i.host.temp = temp;
        self.z.tick(&mut self.i);
        std::mem::take(&mut self.i.host.said)
    }
}

#[test]
fn a_zone_and_its_limits() {
    let mut p = Pc::new();
    assert_eq!(p.at(40), "");
    let info = p.z.info(&p.i);
    assert_eq!(info.len(), 1);
    let z = &info[0];
    assert_eq!((z.name.as_str(), z.temp, z.hot, z.off), ("\\_TZ_.THRM", Some(40), Some(90), Some(100)));
    assert_eq!(z.fans, [(70, "\\_SB_.FAN0 \\_SB_.FAN1".into(), false), (55, "\\_SB_.FAN1".into(), false)]);
}

#[test]
fn fans_only_as_the_firmware_asks() {
    let mut p = Pc::new();
    // The second fan is on already: nothing to do, and never turned off.
    assert_eq!(p.at(56), "");
    assert_eq!(p.at(69), "");
    assert_eq!(p.at(70), "F");
    assert_eq!(p.at(80), "");
    // Let go 3 degrees under, not before.
    assert_eq!(p.at(68), "");
    assert_eq!(p.at(66), "f");
    assert_eq!(p.at(30), "");
    assert_eq!(p.at(75), "F");
}

#[test]
fn a_zone_that_cant_be_read_leaves_the_fans() {
    let mut p = Pc::new();
    assert_eq!(p.at(75), "F");
    p.i.host.log.clear();
    p.i.host.broken = true;
    assert_eq!(p.at(75) + &p.at(75), "");
    assert_eq!(p.z.info(&p.i)[0].temp, None);
    assert_eq!(p.i.host.log.len(), 1, "said once: {:?}", p.i.host.log);
    p.i.host.broken = false;
    // An unset sensor reads 0.
    assert_eq!(p.at(0), "");
    assert_eq!(p.at(40), "f");
}

#[test]
fn fans_again_after_sleep() {
    let mut p = Pc::new();
    assert_eq!(p.at(75), "F");
    // Power went: the resource is off again.
    let pwr = p.i.find("\\_SB.PFN0").unwrap();
    p.i.call(pwr, "_OFF", &[]).unwrap().unwrap();
    p.i.host.said.clear();
    p.z.slept();
    assert_eq!(p.at(75), "F");
    // It stayed on through a sleep: still VEILOS's to turn off.
    p.z.slept();
    assert_eq!(p.at(75), "");
    assert_eq!(p.at(40), "f");
}

#[test]
fn sleep_methods() {
    let mut p = Pc::new();
    for (name, said) in [("\\_PTS", "P3"), ("\\_WAK", "W3")] {
        let id = p.i.find(name).unwrap();
        p.i.run(id, &[Object::Int(3)]).unwrap();
        assert_eq!(std::mem::take(&mut p.i.host.said), said);
    }
}
