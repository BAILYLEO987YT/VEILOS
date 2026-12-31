//! The I2C controller in Intel chipsets (a Synopsys DesignWare one with
//! Intel's own registers beside it), as far as a touchpad needs it: one
//! device, 7-bit address, up to 400 kHz, without interrupts or DMA.

use super::Bus;

/// The controller's registers, and time.
pub trait Port {
    /// Make the registers reachable: after a sleep the controller may be
    /// powered down, and its registers at no address.
    fn power_up(&mut self) -> Result<(), &'static str>;
    fn read(&mut self, offset: u32) -> u32;
    fn write(&mut self, offset: u32, value: u32);
    /// Let others run for about a millisecond.
    fn pause(&mut self);
    fn now_ms(&mut self) -> u64;
}

const CON: u32 = 0x00;
const TAR: u32 = 0x04;
const DATA_CMD: u32 = 0x10;
const FS_SCL_HCNT: u32 = 0x1C;
const FS_SCL_LCNT: u32 = 0x20;
const INTR_MASK: u32 = 0x30;
const RAW_INTR_STAT: u32 = 0x34;
const CLR_INTR: u32 = 0x40;
const ENABLE: u32 = 0x6C;
const STATUS: u32 = 0x70;
const TXFLR: u32 = 0x74;
const RXFLR: u32 = 0x78;
const SDA_HOLD: u32 = 0x7C;
const TX_ABRT_SOURCE: u32 = 0x80;
const ENABLE_STATUS: u32 = 0x9C;
const COMP_PARAM_1: u32 = 0xF4;
const COMP_TYPE: u32 = 0xFC;
/// Intel's: bits 0 and 1 take the controller out of reset, 2 its DMA.
const RESETS: u32 = 0x204;

/// What COMP_TYPE reads as on every one.
const DESIGNWARE: u32 = 0x4457_0140;
/// CON: master, fast mode, restarts allowed, not a slave.
const CON_MASTER: u32 = 1 | 2 << 1 | 1 << 5 | 1 << 6;
const CMD_READ: u32 = 1 << 8;
const CMD_STOP: u32 = 1 << 9;
const CMD_RESTART: u32 = 1 << 10;
const RAW_TX_ABRT: u32 = 1 << 6;
const RAW_STOP: u32 = 1 << 9;
const STATUS_BUSY: u32 = 1 << 5;
/// How long a transfer may take (a report descriptor of 1 KiB: 25 ms).
const TIMEOUT_MS: u64 = 100;
/// So much of it one pause counts for at most: a pause that took longer went
/// to somebody else's work on this CPU, and says nothing about the
/// controller.
const PAUSE_MS: u64 = 4;

/// SCL's high and low times and how long SDA is held, in the controller's
/// clocks: 400 kHz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    pub high: u16,
    pub low: u16,
    pub hold: u16,
}

impl Timing {
    /// By the clock of `mhz`: 0.9 us high and 1.6 us low, with the edges (the
    /// bus wants 0.6 and 1.3 without), and SDA held 0.23 us. The controller
    /// adds 3 clocks to the high time and 1 to the low.
    pub fn at(mhz: u32) -> Self {
        Timing { high: (mhz * 900 / 1000 - 3) as u16, low: (mhz * 1600 / 1000 - 1) as u16, hold: (mhz * 230 / 1000) as u16 }
    }
}

/// The controller's clock (MHz) in the chipsets whose I2C is known: Skylake
/// and Kaby Lake (100 and 200 series mobile), Cannon Point and Comet Lake.
pub fn clock_mhz(vendor: u16, device: u16) -> Option<u32> {
    match (vendor, device) {
        (0x8086, 0x9D60..=0x9D65) => Some(120),
        (0x8086, 0x9DE8..=0x9DEB | 0x9DC5 | 0x9DC6 | 0x02E8..=0x02EB | 0x02C5 | 0x02C6) => Some(216),
        _ => None,
    }
}

/// Waiting for the controller.
struct Patience {
    last: u64,
    spent: u64,
}

impl Patience {
    fn new(p: &mut impl Port) -> Self {
        Patience { last: p.now_ms(), spent: 0 }
    }

    /// Pause, or `Err(why)` if that was often enough.
    fn wait(&mut self, p: &mut impl Port, why: &'static str) -> Result<(), &'static str> {
        if self.spent > TIMEOUT_MS {
            return Err(why);
        }
        p.pause();
        let now = p.now_ms();
        self.spent += now.saturating_sub(self.last).clamp(1, PAUSE_MS);
        self.last = now;
        Ok(())
    }
}

pub struct Master<P: Port> {
    port: P,
    address: u8,
    timing: Timing,
    /// The FIFOs' depths: what's waiting to be sent, and to be read.
    depth: (u32, u32),
}

impl<P: Port> Master<P> {
    /// Take the controller out of reset and set it up for the device at
    /// `address`.
    pub fn new(port: P, address: u8, timing: Timing) -> Result<Self, &'static str> {
        let mut m = Master { port, address, timing, depth: (0, 0) };
        m.set_up()?;
        Ok(m)
    }

    /// From nothing, as after a sleep.
    pub fn set_up(&mut self) -> Result<(), &'static str> {
        self.port.power_up()?;
        self.port.write(RESETS, 0);
        self.port.write(RESETS, 7);
        self.port.pause();
        if self.port.read(COMP_TYPE) != DESIGNWARE {
            return Err("no I2C controller answers there");
        }
        let p = self.port.read(COMP_PARAM_1);
        self.depth = ((p >> 16 & 0xFF) + 1, (p >> 8 & 0xFF) + 1);
        self.enable(false)?;
        self.port.write(CON, CON_MASTER);
        self.port.write(FS_SCL_HCNT, self.timing.high as u32);
        self.port.write(FS_SCL_LCNT, self.timing.low as u32);
        self.port.write(SDA_HOLD, self.timing.hold as u32);
        self.port.write(TAR, self.address as u32);
        self.port.write(INTR_MASK, 0);
        self.enable(true)
    }

    fn enable(&mut self, on: bool) -> Result<(), &'static str> {
        self.port.write(ENABLE, on as u32);
        let mut patience = Patience::new(&mut self.port);
        while self.port.read(ENABLE_STATUS) & 1 != on as u32 {
            patience.wait(&mut self.port, "the I2C controller doesn't turn on or off")?;
        }
        Ok(())
    }

    fn run(&mut self, send: &[u8], receive: &mut [u8]) -> Result<(), &'static str> {
        let mut patience = Patience::new(&mut self.port);
        while self.port.read(STATUS) & STATUS_BUSY != 0 {
            patience.wait(&mut self.port, "the I2C bus stays busy")?;
        }
        self.port.read(CLR_INTR);
        let total = send.len() + receive.len();
        let (mut asked, mut got) = (0, 0);
        loop {
            let raw = self.port.read(RAW_INTR_STAT);
            if raw & RAW_TX_ABRT != 0 {
                // Bits 0 to 3: nobody acknowledged the address or a byte.
                let why = self.port.read(TX_ABRT_SOURCE);
                self.port.read(CLR_INTR);
                return Err(if why & 0xF != 0 { "the touchpad doesn't answer" } else { "the I2C transfer was broken off" });
            }
            for _ in 0..self.port.read(RXFLR).min(self.depth.1) {
                let b = self.port.read(DATA_CMD) as u8;
                if let Some(to) = receive.get_mut(got) {
                    *to = b;
                    got += 1;
                }
            }
            // Never more on the way than there's room for.
            let mut room = self.depth.0.saturating_sub(self.port.read(TXFLR)) as usize;
            while asked < total && room > 0 {
                let reading = asked >= send.len();
                if reading && asked - send.len() - got >= self.depth.1 as usize {
                    break;
                }
                let mut c = if reading { CMD_READ } else { send[asked] as u32 };
                if reading && asked == send.len() && asked > 0 {
                    c |= CMD_RESTART;
                }
                if asked + 1 == total {
                    c |= CMD_STOP;
                }
                self.port.write(DATA_CMD, c);
                asked += 1;
                room -= 1;
            }
            if asked == total && got == receive.len() && raw & RAW_STOP != 0 {
                return Ok(());
            }
            patience.wait(&mut self.port, "the I2C transfer doesn't end")?;
        }
    }
}

impl<P: Port> Bus for Master<P> {
    fn transfer(&mut self, send: &[u8], receive: &mut [u8]) -> Result<(), &'static str> {
        if send.is_empty() && receive.is_empty() {
            return Ok(());
        }
        let r = self.run(send, receive);
        if r.is_err() {
            // Off and on again: nothing of it is left in the FIFOs.
            let _ = self.enable(false);
            let _ = self.enable(true);
        }
        r
    }

    fn sleep_ms(&mut self, ms: u64) {
        let end = self.port.now_ms() + ms;
        while self.port.now_ms() < end {
            self.port.pause();
        }
    }
}
