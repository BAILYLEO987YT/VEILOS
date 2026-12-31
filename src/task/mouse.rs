use conquer_once::spin::Lazy;
use crossbeam_queue::ArrayQueue;
use x86_64::instructions::port::Port;
use spin::Mutex;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU8, AtomicUsize, Ordering};

use super::pointer;

static MOUSE_BYTE_QUEUE: Lazy<ArrayQueue<u8>> = Lazy::new(|| ArrayQueue::new(256));

pub struct MouseState {
    pub x: i32,
    pub y: i32,
    pub left_button:  bool,
    pub right_button: bool,
    /// Accumulated delta since last get_state() call.
    pub dx: i32,
    pub dy: i32,
    /// Wheel notches not yet delivered (positive: towards the user).
    pub wheel: i32,
    /// The same, in 120ths of a notch: a touchpad scrolls by less than one.
    /// What of it doesn't make a notch in `wheel` yet is in `part`.
    pub scroll: i32,
    part: i32,
    /// Who was last told where the pointer is (`tell`), and when.
    told: (u32, u64),
    /// The movement since (logical pixels), wherever the pointer could go.
    since: (i32, i32),
    /// The move a thread took from its queue last, while it's at it: the
    /// thread, when, and where the move said the pointer was.
    at_move: (u32, u64, (i32, i32)),
    /// Who put the pointer somewhere last, since it's kept in (`set_clip`).
    putter: u32,
    /// The pointer went somewhere since the desktop last looked (`stirred`).
    stirred: bool,
}

/// Movement a program hasn't heard of is kept for its SetCursorPos if it
/// was told where the pointer was at most this long (ms) before.
const FOLLOWING_MS: u64 = 250;

impl MouseState {
    /// The mouse moved by this much (logical pixels).
    fn moved(&mut self, dx: i32, dy: i32) {
        let from = (self.x, self.y);
        self.since = (self.since.0.saturating_add(dx), self.since.1.saturating_add(dy));
        self.x = (self.x + dx).clamp(0, crate::gui::ui::screen_w() as i32 - 1);
        self.y = (self.y + dy).clamp(0, crate::gui::ui::screen_h() as i32 - 1);
        // Not below a shorter display, nor out of a program's clip.
        let to = confine(self.x, self.y);
        self.stirred |= to != from;
        (self.x, self.y) = to;
    }

    /// Do what the reports so far say.
    pub fn catch_up(&mut self) {
        let (dx, dy) = (PENDING_DX.swap(0, Ordering::Relaxed), PENDING_DY.swap(0, Ordering::Relaxed));
        let notches = PENDING_WHEEL.swap(0, Ordering::Relaxed);
        let fine = PENDING_SCROLL.swap(0, Ordering::Relaxed);
        self.scroll += notches * 120 + fine;
        self.part += fine;
        self.wheel += notches + self.part / 120;
        self.part %= 120;
        if (dx, dy) != (0, 0) {
            let (dx, dy) = to_logical(dx, dy);
            self.moved(dx, dy);
        }
    }

    /// Program `pid` is told that the pointer is at (x, y), where it was a
    /// moment ago or is now.
    pub fn tell(&mut self, pid: u32, x: i32, y: i32) {
        self.told = (pid, crate::arch::interrupts::TICKS.load(Ordering::Relaxed));
        self.since = (self.x - x, self.y - y);
    }

    /// Thread `tid` took a move from its queue, which says (x, y).
    pub fn took_move(&mut self, tid: u32, x: i32, y: i32) {
        self.at_move = (tid, crate::arch::interrupts::TICKS.load(Ordering::Relaxed), (x, y));
        AT_MOVE.store(tid, Ordering::Relaxed);
    }

    /// Where the pointer is, for thread `tid` of program `pid`, which asks.
    ///
    /// A program that keeps the pointer in (`keeps`) and puts it back after
    /// each move goes by the move or by what it's told here, and which can't
    /// be told when it does put it back (`move_to`). So while it's at a move,
    /// both say the same; what came since is carried over as ever.
    pub fn asked(&mut self, pid: u32, tid: u32, keeps: bool) -> (i32, i32) {
        let (at, when, place) = self.at_move;
        let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
        if keeps && self.putter == pid && at == tid && AT_MOVE.load(Ordering::Relaxed) == tid && now.saturating_sub(when) <= FOLLOWING_MS {
            return place;
        }
        let (x, y) = (self.x, self.y);
        self.tell(pid, x, y);
        (x, y)
    }

    /// Did the pointer go anywhere since the last call? It may be where it
    /// was all the same: put back, and moved as far again.
    pub fn stirred(&mut self) -> bool {
        core::mem::take(&mut self.stirred)
    }
}

/// Whose `at_move` is, if anyone's (0). Not only in MOUSE_STATE, so that a
/// thread that looks at its queue all the time needn't lock that.
static AT_MOVE: AtomicU32 = AtomicU32::new(0);

/// Thread `tid` is done with the move it took: it looks at its queue again.
pub fn done_with_move(tid: u32) {
    let _ = AT_MOVE.compare_exchange(tid, 0, Ordering::Relaxed, Ordering::Relaxed);
}

pub static MOUSE_STATE: Mutex<MouseState> = Mutex::new(MouseState {
    x: 512, // Start in center
    y: 384,
    left_button:  false,
    right_button: false,
    dx: 0,
    dy: 0,
    wheel: 0,
    scroll: 0,
    part: 0,
    told: (0, 0),
    since: (0, 0),
    at_move: (0, 0, (0, 0)),
    putter: 0,
    stirred: false,
});

/// The buttons as the last report had them (bit 0 left, bit 1 right), and
/// the presses of each so far. Kept here, not only in MOUSE_STATE, so that
/// a report that finds MOUSE_STATE locked still counts: the desktop compares
/// the presses with the ones it has seen, and a click that came and went
/// between two of its polls isn't lost (desktop::poll_input).
static BUTTONS: AtomicU8 = AtomicU8::new(0);
static LEFT_PRESSES: AtomicU32 = AtomicU32::new(0);
static RIGHT_PRESSES: AtomicU32 = AtomicU32::new(0);

/// A press only brought the screen back (sys/idle.rs): not there for anyone
/// until every button is up again.
static SWALLOWED: AtomicBool = AtomicBool::new(false);

/// The buttons as they count, ISR-safe.
fn counted(left: bool, right: bool) -> (bool, bool) {
    if !left && !right {
        SWALLOWED.store(false, Ordering::Relaxed);
    } else if BUTTONS.load(Ordering::Relaxed) == 0 && crate::sys::idle::swallows() {
        SWALLOWED.store(true, Ordering::Relaxed);
    }
    if SWALLOWED.load(Ordering::Relaxed) { (false, false) } else { (left, right) }
}

/// A report's buttons: count the presses. ISR-safe (atomics only).
pub fn note_buttons(left: bool, right: bool) {
    let now = left as u8 | (right as u8) << 1;
    let was = BUTTONS.swap(now, Ordering::AcqRel);
    if now != was {
        crate::gui::pace::stir();
    }
    if now & 1 != 0 && was & 1 == 0 {
        LEFT_PRESSES.fetch_add(1, Ordering::AcqRel);
    }
    if now & 2 != 0 && was & 2 == 0 {
        RIGHT_PRESSES.fetch_add(1, Ordering::AcqRel);
    }
}

/// The buttons now (left, right), from the latest report.
pub fn buttons() -> (bool, bool) {
    let b = BUTTONS.load(Ordering::Acquire);
    (b & 1 != 0, b & 2 != 0)
}

/// Presses so far (left, right).
pub fn presses() -> (u32, u32) {
    (LEFT_PRESSES.load(Ordering::Acquire), RIGHT_PRESSES.load(Ordering::Acquire))
}

/// Bytes in a packet: 3, or 4 once the mouse says it has a wheel.
static PACKET_SIZE: AtomicUsize = AtomicUsize::new(3);
static PENDING_WHEEL: AtomicI32 = AtomicI32::new(0);
/// A touchpad's scrolling, in 120ths of a notch.
static PENDING_SCROLL: AtomicI32 = AtomicI32::new(0);
/// Set after S3: the 8042 and the mouse lost their setup (sys/sleep.rs).
static REINIT: AtomicBool = AtomicBool::new(false);

/// The PS/2 mouse has been set up, or there is none.
static SET_UP: AtomicBool = AtomicBool::new(false);
/// Reports from it so far.
static PACKETS: AtomicU32 = AtomicU32::new(0);

/// Is setting the PS/2 mouse up over? That resets it, and a laptop's
/// touchpad is both (drivers::touchpad).
pub fn is_set_up() -> bool {
    !REINIT.load(Ordering::Acquire) && SET_UP.load(Ordering::Acquire)
}

pub fn packets() -> u32 {
    PACKETS.load(Ordering::Relaxed)
}

/// After waking from sleep: the mouse task sets the PS/2 mouse up again.
pub fn after_wake() {
    REINIT.store(true, Ordering::Release);
}

/// Waking from sleep, before interrupts are back on: the 8042 comes back
/// reset, without translation to scan code set 1, and until `hw_init` gets to
/// it (a second or so) the first keys typed would be read as other keys.
pub fn translate_keys_again() {
    let mut command_port = Port::<u8>::new(0x64);
    let mut data_port = Port::<u8>::new(0x60);
    // SAFETY: the 8042's ports, with interrupts off: nothing else reads them.
    unsafe {
        if command_port.read() == 0xFF {
            return; // no 8042
        }
        // Keys pressed before now came without translation: dropped, while
        // the port is on (the keyboard has more than the one byte waiting).
        // Then no key between the command and its answer.
        for command in [None, Some(0xAD)] {
            if let Some(c) = command {
                wait_input();
                command_port.write(c);
                wait_input();
            }
            for _ in 0..64 {
                if command_port.read() & 0x01 == 0 {
                    break;
                }
                data_port.read();
            }
        }
        command_port.write(0x20);
        if wait_output() {
            let config = data_port.read();
            // IRQ1 and translation on, the keyboard's port enabled.
            wait_input();
            command_port.write(0x60);
            wait_input();
            data_port.write((config | 0x41) & !0x10);
            crate::serial_println!("[SLEEP] keyboard controller: {:#04X} -> {:#04X}", config, (config | 0x41) & !0x10);
        } else {
            wait_input();
            command_port.write(0xAE);
        }
    }
}

pub fn add_byte(byte: u8) {
    if let Err(_) = MOUSE_BYTE_QUEUE.push(byte) {
        // Queue full, ignore
    }
}

// -----| ISR-safe immediate packet processing |-----
//
// These three statics hold the in-progress PS/2 packet for the ISR path.
// They are only ever written from the mouse ISR (single CPU, interrupts
// disabled during ISR), so no locking is needed.
/// Movement not yet in MOUSE_STATE (`report`): mouse counts at the user's
/// speed, in parts of pointer::ONE; screen directions.
static PENDING_DX: AtomicI32 = AtomicI32::new(0);
static PENDING_DY: AtomicI32 = AtomicI32::new(0);
static mut ISR_PACKET: [u8; 4] = [0u8; 4];
static mut ISR_IDX: usize = 0;

/// Called directly from the mouse ISR instead of `add_byte`.
///
/// Feeds the byte into MOUSE_BYTE_QUEUE (so the async task still works when
/// the executor is alive) AND assembles + processes the packet inline so
/// MOUSE_STATE is updated immediately — even when the async executor is
/// permanently frozen after `iretq` launches a user process.
pub fn add_byte_and_process(byte: u8) {
    // NOTE: the byte is deliberately NOT also pushed to MOUSE_BYTE_QUEUE. `mouse_tick` pops that
    // queue and runs `process_packet`, which applies the same dx/dy to MOUSE_STATE a second time:
    // every movement used to be counted twice (cursor travelled 2x the real pointer distance).
    // This ISR path is the single place that applies motion and buttons.
    unsafe {
        // Packet synchronisation: bit 3 of the first byte is always set.
        // If we're at index 0 and it isn't, we're out of sync — drop and wait.
        if ISR_IDX == 0 && (byte & 0x08) == 0 { return; }

        ISR_PACKET[ISR_IDX] = byte;
        ISR_IDX += 1;
        if ISR_IDX < PACKET_SIZE.load(Ordering::Relaxed) { return; } // Packet not yet complete.
        ISR_IDX = 0;               // Reset for next packet.
        PACKETS.fetch_add(1, Ordering::Relaxed);
        // A whole packet is movement, a button or the wheel: activity for
        // the idle lock (an atomic store, safe here in the interrupt).
        crate::security::users::note_input();
        let mut wheel = if PACKET_SIZE.load(Ordering::Relaxed) == 4 { pointer::wheel(ISR_PACKET[3] as i8 as i32) } else { 0 };

        let flags = ISR_PACKET[0];
        let mut dx = ISR_PACKET[1] as i32;
        let mut dy = ISR_PACKET[2] as i32;

        // PS/2 uses 9-bit signed values — sign-extend if the overflow bits are set.
        if (flags & 0x10) != 0 { dx -= 256; }
        if (flags & 0x20) != 0 { dy -= 256; }

        // A Windows program reads the mouse itself (DirectInput), and may have
        // it alone: then the pointer stays and nothing is clicked.
        let mut buttons = flags & 0x07;
        if crate::nt::raw_input::mouse(dx, -dy, buttons, -wheel) {
            (dx, dy, wheel, buttons) = (0, 0, 0, 0);
        } else {
            buttons = crate::nt::raw_input::visible_buttons(buttons);
        }
        let (left, right) = counted((buttons & 0x01) != 0, (buttons & 0x02) != 0);
        note_buttons(left, right);

        report(dx, -dy, pointer::mouse_speed(), left, right, wheel); // PS/2 Y is inverted
    }
}

/// Movement from another mouse (USB: usb::hid) or a touchpad, in the same
/// state the PS/2 mouse fills. `dy` is positive downwards (screen direction),
/// `speed` in parts of pointer::ONE, `wheel` positive towards the user. From
/// an interrupt: never waits for the lock.
pub fn add_motion(dx: i32, dy: i32, speed: i32, left: bool, right: bool, wheel: i32) {
    // Idle lock (see add_byte_and_process). Only real input counts: some USB
    // mice repeat an unchanged report, which must not keep the session awake.
    if dx != 0 || dy != 0 || wheel != 0 || left || right {
        crate::security::users::note_input();
    }
    let (left, right) = counted(left, right);
    note_buttons(left, right);
    report(dx, dy, speed, left, right, wheel);
}

/// Two fingers scroll on a touchpad (drivers::touchpad): 120ths of a wheel's
/// notch, towards the user positive.
pub fn add_scroll(scroll: i32) {
    PENDING_SCROLL.fetch_add(scroll, Ordering::Relaxed);
    crate::gui::pace::stir();
}

/// Set the PS/2 mouse up again: the touchpad behind it was used otherwise.
pub fn start_again() {
    REINIT.store(true, Ordering::Release);
}

/// A mouse's report (mouse counts, screen directions), from an interrupt:
/// never waits for the lock. If that's taken, the movement and wheel are done
/// with the next report or the desktop's next look, whichever is first; the
/// buttons are in BUTTONS already.
fn report(dx: i32, dy: i32, speed: i32, left: bool, right: bool, wheel: i32) {
    // Raw input is what the mouse said, whatever speed the pointer goes at.
    RAW_X.fetch_add(dx, Ordering::Relaxed);
    RAW_Y.fetch_add(dy, Ordering::Relaxed);
    PENDING_DX.fetch_add(dx * speed, Ordering::Relaxed);
    PENDING_DY.fetch_add(dy * speed, Ordering::Relaxed);
    PENDING_WHEEL.fetch_add(wheel, Ordering::Relaxed);
    // (Some mice repeat a report that says nothing new.)
    if (dx, dy, wheel) != (0, 0, 0) {
        crate::gui::pace::stir();
    }
    if let Some(mut state) = MOUSE_STATE.try_lock() {
        state.catch_up();
        state.left_button = left;
        state.right_button = right;
    }
}

/// The movement itself (screen directions), wherever the pointer could go:
/// what raw input tells programs.
static RAW_X: AtomicI32 = AtomicI32::new(0);
static RAW_Y: AtomicI32 = AtomicI32::new(0);

/// How far the mouse moved since last asked, in its own counts.
pub fn take_raw() -> (i32, i32) {
    (RAW_X.swap(0, Ordering::Relaxed), RAW_Y.swap(0, Ordering::Relaxed))
}

/// Where a program keeps the pointer in (ClipCursor): left, top, right,
/// bottom. Atomics: the mouse interrupt reads it.
static CLIP: [AtomicI32; 4] = [const { AtomicI32::new(0) }; 4];
static CLIPPED: AtomicBool = AtomicBool::new(false);

/// Keep the pointer inside `rect`, or let it go anywhere.
pub fn set_clip(rect: Option<[i32; 4]>) {
    CLIPPED.store(false, Ordering::Release);
    let Some(r) = rect else {
        MOUSE_STATE.lock().putter = 0;
        return;
    };
    for (c, v) in CLIP.iter().zip(r) {
        c.store(v, Ordering::Relaxed);
    }
    CLIPPED.store(true, Ordering::Release);
    let mut m = MOUSE_STATE.lock();
    (m.x, m.y) = confine(m.x, m.y);
}

/// Where it's kept in now; None: anywhere.
pub fn clip() -> Option<[i32; 4]> {
    CLIPPED.load(Ordering::Acquire).then(|| [0, 1, 2, 3].map(|i| CLIP[i].load(Ordering::Relaxed)))
}

fn confine(x: i32, y: i32) -> (i32, i32) {
    let (mut x, mut y) = (x, y);
    if CLIPPED.load(Ordering::Acquire) {
        let [l, t, r, b] = [0, 1, 2, 3].map(|i| CLIP[i].load(Ordering::Relaxed));
        x = x.min(r - 1).max(l);
        y = y.min(b - 1).max(t);
    }
    crate::gui::desktop::clamp_to_displays(x, y)
}

/// Program `pid` puts the pointer at (x, y), or as near as it may be.
///
/// One that follows the mouse and puts the pointer back each time (a locked
/// pointer) adds up how far it moved. Movement that came after it was last
/// told is done from the new place, as if it had come just after: the
/// program can't tell the two apart, and dropped it would never be counted.
pub fn move_to(pid: u32, x: i32, y: i32) {
    let mut m = MOUSE_STATE.lock();
    let (who, when) = m.told;
    let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
    if who != pid || now.saturating_sub(when) > FOLLOWING_MS {
        m.since = (0, 0);
    }
    let (dx, dy) = m.since;
    let clamp = |x: i32, y: i32| confine(x.clamp(0, crate::gui::ui::screen_w() as i32 - 1), y.clamp(0, crate::gui::ui::screen_h() as i32 - 1));
    let (x, y) = clamp(x, y);
    let to = clamp(x.saturating_add(dx), y.saturating_add(dy));
    m.stirred |= to != (m.x, m.y);
    (m.x, m.y) = to;
    m.putter = pid;
    AT_MOVE.store(0, Ordering::Relaxed);
}

/// What's left over of the movement, in the parts it's added up in, below
/// one logical pixel (screen directions).
static REM_X: AtomicI32 = AtomicI32::new(0);
static REM_Y: AtomicI32 = AtomicI32::new(0);

/// Movement (mouse counts in parts of pointer::ONE, screen directions: y
/// down) to the desktop's logical pixels. At 200% scaling a logical pixel is 2 of the display's,
/// so it takes 2 counts, and the pointer crosses the display at the same
/// speed as at 100% (as Windows has it); the remainder carries over to the
/// next report. ISR-safe (atomics only).
fn to_logical(dx: i32, dy: i32) -> (i32, i32) {
    let s = crate::gfx::graphics::scale().max(1) as i32 * pointer::ONE;
    let one = |rem: &AtomicI32, d: i32| {
        let t = rem.load(Ordering::Relaxed) + d;
        let q = t.div_euclid(s);
        rem.store(t - q * s, Ordering::Relaxed);
        q
    };
    (one(&REM_X, dx), one(&REM_Y, dy))
}

// -----| PS/2 low-level helpers |-----

/// How long to wait for the PS/2 controller. A mouse reset (0xFF) can take
/// several hundred ms to send its self-test result.
const PS2_TIMEOUT_US: u64 = 500_000;

/// Spins until the PS/2 controller input buffer is empty (safe to write).
/// Returns false on timeout — caller logs and continues rather than hanging.
fn wait_input() -> bool {
    let mut port = Port::<u8>::new(0x64);
    crate::arch::time::spin_until(PS2_TIMEOUT_US, || unsafe { port.read() } & 0x02 == 0)
}

/// Spins until the PS/2 controller output buffer has data ready to read.
/// Returns false on timeout.
fn wait_output() -> bool {
    let mut port = Port::<u8>::new(0x64);
    crate::arch::time::spin_until(PS2_TIMEOUT_US, || unsafe { port.read() } & 0x01 != 0)
}

/// Sends a byte to the mouse (PS/2 second port).
fn mouse_write(data: u8) {
    let mut command_port = Port::<u8>::new(0x64);
    let mut data_port    = Port::<u8>::new(0x60);
    unsafe {
        if wait_input() {
            command_port.write(0xD4); // Route next byte to second PS/2 port
            if wait_input() {
                data_port.write(data);
            }
        }
    }
}

/// Reads one byte from the PS/2 output buffer with a timeout.
/// Logs the result (or a timeout warning) so every step is visible on serial.
fn mouse_read_logged(label: &str) -> u8 {
    if wait_output() {
        let mut data_port = Port::<u8>::new(0x60);
        let val = unsafe { data_port.read() };
        crate::serial_println!("[MOUSE] {} = {:#04X}", label, val);
        val
    } else {
        crate::serial_println!("[MOUSE] TIMEOUT waiting for {}", label);
        0x00
    }
}

// -----| the PS/2 keyboard's own commands |-----
//
// The keyboard's bytes go to its interrupt (interrupts.rs), so both PS/2
// interrupts are masked while a command waits for its answer.

/// Is a PS/2 keyboard there? It stops being asked once it doesn't answer.
static PS2_KEYBOARD: AtomicBool = AtomicBool::new(false);
/// The lights it was last given, as HID has them; 0xFF: none yet.
static PS2_LIGHTS: AtomicU8 = AtomicU8::new(0xFF);

/// Hand on whatever the controller holds, as its interrupts would.
fn hand_on_waiting() {
    for _ in 0..16 {
        // SAFETY: the 8042's status and data ports.
        let status = unsafe { Port::<u8>::new(0x64).read() };
        if status & 1 == 0 || status == 0xFF {
            return;
        }
        let byte = unsafe { Port::<u8>::new(0x60).read() };
        if status & 0x20 != 0 { add_byte_and_process(byte) } else { crate::task::keyboard::add_scancode(byte) }
    }
}

/// Send the keyboard these bytes, each acknowledged (0xFA) before the next.
fn keyboard_command(bytes: &[u8]) -> bool {
    crate::arch::interrupts::mask_irq(1);
    crate::arch::interrupts::mask_irq(12);
    let ok = bytes.iter().all(|&b| {
        hand_on_waiting();
        if !wait_input() {
            return false;
        }
        // SAFETY: the 8042's data port; a plain write goes to the keyboard.
        unsafe { Port::<u8>::new(0x60).write(b) };
        let mut acked = false;
        crate::arch::time::spin_until(25_000, || {
            let status = unsafe { Port::<u8>::new(0x64).read() };
            if status & 1 == 0 {
                return false;
            }
            let byte = unsafe { Port::<u8>::new(0x60).read() };
            match (status & 0x20 != 0, byte) {
                (true, b) => add_byte_and_process(b),
                (false, 0xFA) => acked = true,
                (false, 0xFE) => return true, // "send again": it won't have it
                (false, b) => crate::task::keyboard::add_scancode(b),
            }
            acked
        });
        acked
    });
    crate::arch::interrupts::unmask_irq(1);
    crate::arch::interrupts::unmask_irq(12);
    // What came in while they were masked raises no interrupt of its own.
    x86_64::instructions::interrupts::without_interrupts(hand_on_waiting);
    ok
}

/// After S3 a keyboard that lost its power may not send keys until told to.
fn wake_keyboard() {
    let ok = keyboard_command(&[0xF4]);
    crate::serial_println!("[KEYBOARD] PS/2 keyboard {}", if ok { "is sending keys again" } else { "didn't answer after waking" });
}

/// Its caps, num and scroll lock lights, when they changed.
fn keyboard_lights() {
    let want = crate::drivers::usb::hid::LOCK_LIGHTS.load(Ordering::Relaxed);
    if !PS2_KEYBOARD.load(Ordering::Relaxed) || PS2_LIGHTS.swap(want, Ordering::Relaxed) == want {
        return;
    }
    // HID: num 1, caps 2, scroll 4. PS/2: scroll 1, num 2, caps 4.
    let ps2 = (want & 1) << 1 | (want & 2) << 1 | (want & 4) >> 2;
    let ok = keyboard_command(&[0xED, ps2]);
    if !ok {
        PS2_KEYBOARD.store(false, Ordering::Relaxed);
    }
    crate::serial_println!("[KEYBOARD] PS/2 lights {:#x}{}", want, if ok { "" } else { ": no answer (no PS/2 keyboard?)" });
}

// -----| async hardware initialization |-----
//
// Previously this was a synchronous `initialize()` called from kernel_main
// before executor.run().  Each mouse_read() could spin for up to ~1M iterations
// and there were 8+ such calls in sequence — enough to hang the boot visibly.
//
// Now the entire PS/2 setup runs inside mouse_tick() at the top of the async
// task, before the packet loop.  The executor is already running, so:
//   * Other tasks (gui_refresh_task, focus_manager) keep ticking normally.
//   * SleepFuture yields between the heavy steps so the timer ISR stays fed.
//   * If the PS/2 controller never responds, we log a warning and move on
//     instead of silently blocking kernel_main forever.

async fn hw_init() {
    crate::serial_println!("[MOUSE] Async PS/2 init starting (executor is live).");

    let mut command_port = Port::<u8>::new(0x64);
    let mut data_port    = Port::<u8>::new(0x60);

    // 0. Mask IRQ12 for the whole init. Firmware may have left it unmasked,
    //    and if the mouse ISR runs during init it reads port 0x60 itself and
    //    swallows every ACK/self-test byte this sequence is polling for.
    crate::arch::interrupts::mask_irq(12);

    // No 8042 at all (newer boards; QEMU's i8042=off): the port reads as
    // 0xFF, which looks like a controller that is always busy and always has
    // data. The mouse is USB then (usb::hid), if there is one.
    if unsafe { command_port.read() } == 0xFF {
        crate::serial_println!("[MOUSE] no PS/2 controller (status 0xFF): no PS/2 mouse");
        return;
    }

    unsafe {
        // 1. Disable both PS/2 ports for a clean slate.
        crate::serial_println!("[MOUSE] Disabling PS/2 ports...");
        wait_input();
        command_port.write(0xAD); // Disable keyboard port
        wait_input();
        command_port.write(0xA7); // Disable mouse port

        // 2. Flush the output buffer (discard any stale bytes; bounded,
        //    in case the controller never stops claiming to have some).
        for _ in 0..64 {
            if command_port.read() & 0x01 == 0 {
                break;
            }
            data_port.read();
        }
    }

    // Yield so gui_refresh_task gets a tick while we pause between steps.
    crate::arch::interrupts::SleepFuture::new(5).await;

    let config = unsafe {
        // 3. Read, patch, and write the Controller Configuration Byte.
        crate::serial_println!("[MOUSE] Reading controller config...");
        wait_input();
        command_port.write(0x20); // Request config byte
        let config_raw = mouse_read_logged("config byte");
        // Enable IRQ1 (keyboard), clear both port-disable bits. The mouse
        // IRQ bit stays OFF until init is finished (step 9) so ACK bytes are
        // left in the output buffer for the polling reads below.
        //
        // Also set translation (bit 6): the keyboard decoder reads scan code
        // set 1, which the controller makes from the keyboard's set 2. The
        // firmware turns it on at boot, but after S3 the controller comes
        // back reset (QEMU: 0x33 -> no translation) and nothing restores it,
        // so without this the keyboard sends raw set 2 after a wake.
        let config = (config_raw | 0x41) & !0x32;

        wait_input();
        command_port.write(0x60); // Write config byte
        wait_input();
        data_port.write(config);
        crate::serial_println!("[MOUSE] Config written: {:#04X} -> {:#04X}", config_raw, config);

        // 4. Re-enable the mouse port.
        crate::serial_println!("[MOUSE] Enabling mouse port...");
        wait_input();
        command_port.write(0xA8);
        config
    };

    crate::arch::interrupts::SleepFuture::new(5).await;

    // 5. Reset the mouse device and collect the three-byte response.
    crate::serial_println!("[MOUSE] Sending reset (0xFF)...");
    mouse_write(0xFF);

    // The mouse takes a few ms to self-test — yield instead of spinning.
    crate::arch::interrupts::SleepFuture::new(10).await;

    let ack  = mouse_read_logged("reset ACK  (expect 0xFA)");
    let test = mouse_read_logged("self-test  (expect 0xAA)");
    let id   = mouse_read_logged("device ID  (expect 0x00)");

    if ack != 0xFA {
        crate::serial_println!("[MOUSE] WARN: unexpected reset ACK {:#04X} -- continuing anyway.", ack);
    }
    if test != 0xAA {
        crate::serial_println!("[MOUSE] WARN: self-test result {:#04X} (expected 0xAA) -- continuing anyway.", test);
    }
    let _ = id; // logged above; value is informational only

    crate::arch::interrupts::SleepFuture::new(5).await;

    // 6a. The IntelliMouse knock: sample rates 200, 100, 80, and a mouse with
    //     a wheel then reports device id 3 and sends 4-byte packets.
    for rate in [200u8, 100, 80] {
        mouse_write(0xF3);
        mouse_read_logged("knock ACK");
        mouse_write(rate);
        mouse_read_logged("knock value ACK");
    }
    mouse_write(0xF2);
    mouse_read_logged("get-id ACK");
    if mouse_read_logged("device id") == 3 {
        PACKET_SIZE.store(4, Ordering::Relaxed);
        crate::serial_println!("[MOUSE] Wheel found: 4-byte packets");
    }

    // 6. Set sample rate to 200 Hz for better precision.
    crate::serial_println!("[MOUSE] Setting sample rate 200...");
    mouse_write(0xF3);
    mouse_read_logged("sample-rate ACK");
    mouse_write(200);
    mouse_read_logged("sample-rate value ACK");

    // 7. Set resolution to 4 counts/mm.
    crate::serial_println!("[MOUSE] Setting resolution 4 counts/mm...");
    mouse_write(0xE8);
    mouse_read_logged("resolution ACK");
    mouse_write(0x03);
    mouse_read_logged("resolution value ACK");

    crate::arch::interrupts::SleepFuture::new(5).await;

    // 8. Enable data reporting (start the packet stream).
    crate::serial_println!("[MOUSE] Enabling data reporting...");
    mouse_write(0xF4);
    mouse_read_logged("data-report ACK (expect 0xFA)");

    // 9. Unmask IRQ12 in the PIC now that the device is fully configured.
    //    Doing this last prevents spurious interrupts during init.
    unsafe {
        // Turn on the controller's mouse IRQ (config bit 1) first. Reuse the
        // byte from step 3 rather than re-reading it: with the keyboard IRQ
        // live, the keyboard ISR would consume the 0x20 response byte.
        let mut command_port = Port::<u8>::new(0x64);
        let mut data_port    = Port::<u8>::new(0x60);
        wait_input();
        command_port.write(0x60);
        wait_input();
        data_port.write(config | 0x02);
        crate::serial_println!("[MOUSE] Mouse IRQ enabled: config -> {:#04X}", config | 0x02);
    }
    crate::arch::interrupts::unmask_irq(12);

    crate::serial_println!("[MOUSE] PS/2 init complete. IRQ12 unmasked.");
    PS2_LIGHTS.store(0xFF, Ordering::Relaxed);
    PS2_KEYBOARD.store(true, Ordering::Relaxed);
}

// -----| packet processing task |-----

pub async fn mouse_tick() {
    crate::serial_println!("[MOUSE] mouse_tick started -- running async PS/2 init.");

    // Run the full hardware init here, inside the executor, so kernel_main
    // is never blocked waiting for PS/2 responses.
    hw_init().await;
    SET_UP.store(true, Ordering::Release);

    crate::serial_println!("[MOUSE] Entering packet loop.");

    let mut packet = [0u8; 3];
    let mut i = 0;

    loop {
        if REINIT.load(Ordering::Acquire) {
            SET_UP.store(false, Ordering::Release);
            REINIT.store(false, Ordering::Release);
            while MOUSE_BYTE_QUEUE.pop().is_some() {}
            i = 0;
            hw_init().await;
            SET_UP.store(true, Ordering::Release);
            if PS2_KEYBOARD.load(Ordering::Relaxed) {
                wake_keyboard();
            }
        }
        keyboard_lights();
        // 1. Drain the entire accumulated packet queue instantly.
        while let Some(byte) = MOUSE_BYTE_QUEUE.pop() {
            // -----| packet synchronisation |-----
            // The first byte of every 3-byte PS/2 packet always has bit 3 set.
            // If we are at index 0 and this bit is clear, we are out of sync --
            // skip the byte and wait for a valid packet start.
            if i == 0 && (byte & 0x08) == 0 {
                continue;
            }

            packet[i] = byte;
            i += 1;

            if i == 3 {
                process_packet(packet);
                i = 0;
            }
        }
        
        // 2. Movement and buttons don't come this way (`add_byte_and_process`
        //    takes them in the interrupt): what is left for this loop is the
        //    keyboard's lights and the set-up after sleep, so it needn't keep
        //    the CPU awake looking for them.
        crate::arch::interrupts::SleepFuture::new(50).await;
    }
}

fn process_packet(p: [u8; 3]) {
    let flags = p[0];
    let mut dx = p[1] as i32;
    let mut dy = p[2] as i32;

    // Apply sign extension (PS/2 uses 9-bit signed values).
    if (flags & 0x10) != 0 { dx -= 256; }
    if (flags & 0x20) != 0 { dy -= 256; }

    let left  = (flags & 0x01) != 0;
    let right = (flags & 0x02) != 0;
    note_buttons(left, right);

    let mut state = MOUSE_STATE.lock();
    let speed = pointer::mouse_speed();
    let (mx, my) = to_logical(dx * speed, -dy * speed); // Y is inverted in PS/2
    state.x = (state.x + mx).clamp(0, crate::gui::ui::screen_w() as i32 - 1);
    state.y = (state.y + my).clamp(0, crate::gui::ui::screen_h() as i32 - 1);
    // Not below a shorter display, nor out of a program's clip.
    (state.x, state.y) = confine(state.x, state.y);
    state.left_button  = left;
    state.right_button = right;
    state.dx = state.dx.saturating_add(dx);
    state.dy = state.dy.saturating_add(-dy);
}

/// Returns (x, y, dx, dy, buttons) for a single low-latency input snapshot.
/// dx/dy are the deltas since the last call to this function.
/// buttons: bit 0 = left, bit 1 = right.
pub fn get_state() -> (i32, i32, i32, i32, u8) {
    let mut state = MOUSE_STATE.lock();
    let dx = state.dx;
    let dy = state.dy;
    state.dx = 0;
    state.dy = 0;
    let buttons = (state.left_button  as u8)
                | ((state.right_button as u8) << 1);
    (state.x, state.y, dx, dy, buttons)
}
