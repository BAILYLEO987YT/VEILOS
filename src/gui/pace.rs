// -----| how often the desktop's loop comes round (gui_refresh_task) |-----
//
// The loop looks after everything on the desktop, and used to come round 60
// times a second with nobody at the PC too. Now, once nothing has gone on for
// a moment, it comes round ten times a second, and at each half second, when
// clocks and cursors change. Input, and anything to draw, wakes it at once.
//
// It keeps to 60 where it can't be told that something is due:
//
//   * a program runs: its windows, messages and sockets
//   * a frame came or went for this PC only, or the mesh has peers and there
//     was work for it lately: network cards are looked at, they don't
//     interrupt. (Peers alone don't count: two idle PCs on one network kept
//     each other at 60. The first thing one asks waits up to 0.1 s.)
//   * a Windows driver has started
//   * a key is held on a USB keyboard (hid::repeat), or a mouse button

use core::pin::Pin;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use core::task::{Context, Poll};
use futures_util::task::AtomicWaker;

use crate::arch::interrupts::{SleepFuture, TICKS};

/// Between two passes (ms): with something going on, and without.
const BUSY_MS: u64 = 16;
const CALM_MS: u64 = 100;
/// How long after input the loop keeps its pace, and after a frame came or
/// went on the network: an answer is mostly there within this.
const AFTER_INPUT_MS: u64 = 1_000;
const AFTER_FRAME_MS: u64 = 250;
/// How long after the mesh last had work here (mesh_sleep::touch).
const AFTER_WORK_MS: u64 = 10_000;
/// It draws, and did this long ago or less: something moves, so it keeps its
/// pace as long again. A blinking cursor or a clock is slower than that.
const MOVING_MS: u64 = 250;

/// The loop, while it waits calmly.
static LOOP: AtomicWaker = AtomicWaker::new();
/// Input came since the loop last looked.
static STIRRED: AtomicBool = AtomicBool::new(false);
/// The loop keeps its pace until then (TICKS).
static BUSY_UNTIL: AtomicU64 = AtomicU64::new(0);
/// When it last drew something that doesn't change each half second.
static DREW: AtomicU64 = AtomicU64::new(0);
/// Its last wait was cut short.
static CUT_SHORT: AtomicBool = AtomicBool::new(false);

/// Input. Any CPU, interrupts too.
pub fn stir() {
    STIRRED.store(true, Ordering::Release);
    LOOP.wake();
}

/// A network frame for this PC only, or from it to one other. Any CPU.
pub fn traffic() {
    BUSY_UNTIL.fetch_max(TICKS.load(Ordering::Relaxed) + AFTER_FRAME_MS, Ordering::Release);
    LOOP.wake();
}

/// There is something to draw (gui::damage). Any CPU, interrupts too.
pub fn wake() {
    LOOP.wake();
}

fn busy(now: u64) -> bool {
    now < BUSY_UNTIL.load(Ordering::Relaxed)
        || crate::task::mouse::buttons() != (false, false)
        || crate::drivers::usb::hid::key_held()
        || crate::nt::ntos::image::any_started()
        || crate::sys::debugger::profiling()
        || crate::gui::session_end::in_progress()
        || crate::sched::process::PROCESSOR.try_lock().is_none_or(|p| p.programs_run())
        || (now.saturating_sub(crate::net::mesh_sleep::touched()) < AFTER_WORK_MS || crate::net::mesh_kernel::working())
            && crate::net::distributed::NODE_MESH.try_lock().is_none_or(|m| m.peer_count() > 0)
}

/// Until the loop's next pass. `drew`: this one drew something other than
/// what changes each half second. `desktop`: not the sign-in or lock screen,
/// which leaves what gui::damage has for the desktop.
pub async fn next_pass(drew: bool, desktop: bool) {
    let now = TICKS.load(Ordering::Relaxed);
    if STIRRED.swap(false, Ordering::AcqRel) {
        BUSY_UNTIL.fetch_max(now + AFTER_INPUT_MS, Ordering::Relaxed);
    }
    if drew && now.saturating_sub(DREW.swap(now, Ordering::Relaxed)) <= MOVING_MS {
        BUSY_UNTIL.fetch_max(now + MOVING_MS, Ordering::Relaxed);
    }
    // Woken once, it waits as when busy before it can be again: what wakes it
    // may go on and on, and not even show (a hidden window's changes).
    if CUT_SHORT.swap(false, Ordering::Relaxed) || busy(now) {
        SleepFuture::new(BUSY_MS).await;
    } else {
        let half = 500 - now % 500;
        Calm { sleep: SleepFuture::new(half.min(CALM_MS)), desktop }.await;
    }
}

struct Calm {
    sleep: SleepFuture,
    desktop: bool,
}

impl core::future::Future for Calm {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        // First the waker, then the look: nothing is missed between them.
        LOOP.register(cx.waker());
        if STIRRED.load(Ordering::Acquire)
            || TICKS.load(Ordering::Relaxed) < BUSY_UNTIL.load(Ordering::Acquire)
            || (self.desktop && crate::gui::damage::waiting())
        {
            LOOP.take();
            CUT_SHORT.store(true, Ordering::Relaxed);
            return Poll::Ready(());
        }
        let done = Pin::new(&mut self.sleep).poll(cx);
        if done.is_ready() {
            LOOP.take();
        }
        done
    }
}
