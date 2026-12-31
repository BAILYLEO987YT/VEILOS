// =============================================================================
// VEILOS: windows for Windows programs (WIN32_DESIGN.md, G1)
// =============================================================================
//
// The kernel half of user32. A Windows program's top-level window is a
// desktop window whose content is a pixel surface: user32 and gdi32 draw
// in user mode and present finished pixels here, and the desktop copies
// them to the screen when it paints. Child windows (controls) exist only in
// user32, drawn into their top-level window's pixels.
//
// HWNDs are global, as on Windows. Each thread that owns windows has a
// message queue here, fed by the desktop (clicks, keys, closing, moving and
// resizing) and by PostMessage from any thread; timers add WM_TIMER when
// the queue is otherwise empty. user32 reads the queue with
// VEIL_USER_GET_MESSAGE, which waits (giving the CPU away) when it's empty.
//
// The desktop reports each window's content rectangle as it paints it
// (`set_content_rect`); a change is reported to user32 (VEIL_GEOMETRY), and a new
// size gives the window a new surface for user32 to fill.
//
// Whose window: user32 passes the calls here only its own windows, but a
// program can call ntdll directly with any HWND. Destroying, retitling,
// presenting into and timers are for the window's own process only (as
// DestroyWindow and SetTimer are on Windows); moving, showing and posting
// are open to all, as on Windows, except to a program taking a password
// (sec.input, security/secure_input.rs).

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use nt_abi::{status, Msg, NtStatus, SurfaceRef, WindowInfo, WindowLook, WindowParams, WindowPlace};
use spin::Mutex;

use crate::arch::interrupts::syscall_stack_arg as stack;
use crate::nt::file::{out_ok, ptr_ok};
use crate::sched::futex::{self, Key};

pub const WM_CLOSE: u32 = 0x0010;
pub const WM_TIMER: u32 = 0x0113;
pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_KEYUP: u32 = 0x0101;
pub const WM_CHAR: u32 = 0x0102;
pub const WM_SYSKEYDOWN: u32 = 0x0104;
pub const WM_SYSKEYUP: u32 = 0x0105;
pub const WM_SYSCHAR: u32 = 0x0106;
pub const WM_MOUSEMOVE: u32 = 0x0200;
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;
pub const WM_RBUTTONDOWN: u32 = 0x0204;
pub const WM_RBUTTONUP: u32 = 0x0205;

/// A window's client-area pixels (0x00RRGGBB, `w` per row).
pub struct Surface {
    pub w: u32,
    pub h: u32,
    pub pixels: Vec<u32>,
}

impl Surface {
    fn new(w: u32, h: u32) -> Self {
        Surface { w, h, pixels: alloc::vec![0x00FF_FFFF; w as usize * h as usize] }
    }

    /// Change size keeping the picture, so a resize doesn't blank the window
    /// until the program has repainted.
    fn resize(&mut self, w: u32, h: u32) {
        let mut new = Surface::new(w, h);
        let (cw, ch) = (self.w.min(w) as usize, self.h.min(h) as usize);
        for y in 0..ch {
            let from = y * self.w as usize;
            new.pixels[y * w as usize..][..cw].copy_from_slice(&self.pixels[from..from + cw]);
        }
        *self = new;
    }
}

pub struct UserWindow {
    pub hwnd: u32,
    pub pid: u32,
    /// The thread whose queue gets its messages.
    pub tid: u32,
    /// Its desktop window.
    pub vid: u32,
    pub surface: Mutex<Surface>,
    /// The content rectangle as the desktop last painted it.
    content: [AtomicI32; 4],
    /// ... and as last reported to user32.
    reported: Mutex<WindowPlace>,
    /// Whether it was minimized (or hidden) or maximized when user32 was last
    /// told, and desktop::STATE_CHANGES when that was looked at.
    state_told: AtomicU32,
    state_seen: AtomicU32,
    pub alive: AtomicBool,
    /// No desktop frame (WINDOW_POPUP).
    pub popup: bool,
    /// Made on a desktop that isn't the one on the screen (nt/winsta.rs):
    /// never shown. Or something else is shown in its place
    /// (set_off_screen).
    off_screen: AtomicBool,
    /// A password edit in it has user32's keyboard focus (VEIL_USER_SECURE).
    secure: AtomicBool,
    /// What user32 says of it (VEIL_USER_LOOK).
    look: Mutex<WindowLook>,
    /// The section user32 draws it in, for the programs its own started to
    /// draw in too, and its layout.
    shared: Mutex<Option<(Arc<crate::nt::objects::SectionObject>, SurfaceRef)>>,
    /// How it's blended with what's under it: LAYER_* flags, alpha, and the
    /// transparent colour.
    layer: Mutex<(u32, u8, u32)>,
    /// The parts of it that show and take the mouse, if not all.
    shape: Mutex<Option<Vec<[i32; 4]>>>,
}

impl UserWindow {
    /// Its pixels at (x, y), `cw` x `ch` of them at most, within the clip.
    fn draw(&self, x: i32, y: i32, cw: u32, ch: u32) {
        // Wait out a present that's copying: skipping would show what's
        // behind the window for a frame, and the window would flash.
        let s = self.surface.lock();
        let (cw, ch) = (cw.min(s.w), ch.min(s.h));
        let (flags, alpha, key) = *self.layer.lock();
        if flags == 0 {
            crate::gui::ui::draw_pixels_atomic(&s.pixels, s.w, s.h, x, y, cw, ch);
            return;
        }
        let alpha = if flags & (nt_abi::LAYER_ALPHA | nt_abi::LAYER_PIXELS) != 0 { alpha as u32 } else { 255 };
        crate::gui::ui::draw_pixels_over(&s.pixels, s.w, s.h, x, y, cw, ch, |src, under| {
            if flags & nt_abi::LAYER_KEY != 0 && src & 0xFF_FFFF == key {
                return under;
            }
            // (Premultiplied where the pixels have their own alpha.)
            let a = if flags & nt_abi::LAYER_PIXELS != 0 { (src >> 24) * alpha / 255 } else { alpha };
            let mix = |shift: u32| (((src >> shift & 0xFF) * alpha + (under >> shift & 0xFF) * (255 - a)) / 255).min(255) << shift;
            mix(16) | mix(8) | mix(0)
        });
    }
}

static WINDOWS: Mutex<Vec<Arc<UserWindow>>> = Mutex::new(Vec::new());
static NEXT_HWND: AtomicU32 = AtomicU32::new(0x0001_0010);

/// Windows and message queues there are (sys/counters.rs).
pub fn counts() -> (usize, usize) {
    let windows = WINDOWS.lock().len();
    (windows, QUEUES.lock().len())
}

/// A window handle nobody has had.
pub fn new_hwnd() -> u32 {
    NEXT_HWND.fetch_add(4, Ordering::Relaxed)
}

/// The process and thread of top-level window `hwnd`.
pub fn owner_of(hwnd: u64) -> Option<(u32, u32)> {
    by_hwnd(hwnd).filter(|w| w.alive.load(Ordering::Acquire)).map(|w| (w.pid, w.tid))
}

fn by_hwnd(hwnd: u64) -> Option<Arc<UserWindow>> {
    WINDOWS.lock().iter().find(|w| w.hwnd as u64 == hwnd).cloned()
}

fn by_vid(vid: u32) -> Option<Arc<UserWindow>> {
    WINDOWS.lock().iter().find(|w| w.vid == vid).cloned()
}

/// The displays changed (Settings): every program's windows get
/// WM_DISPLAYCHANGE, with the bits per pixel and the main display's size,
/// as Windows sends it.
pub fn display_changed(w: u32, h: u32) {
    const WM_DISPLAYCHANGE: u32 = 0x007E;
    let wins: Vec<Arc<UserWindow>> = WINDOWS.lock().iter().filter(|w| w.alive.load(Ordering::Relaxed)).cloned().collect();
    for win in wins {
        post_to(win.tid, win.hwnd as u64, WM_DISPLAYCHANGE, 32, ((h as u64 & 0xFFFF) << 16) | (w as u64 & 0xFFFF));
    }
}

/// The system colours changed (a high-contrast theme put on or taken
/// off): every window is told, as Windows tells top-level windows.
pub fn colours_changed() {
    const WM_SYSCOLORCHANGE: u32 = 0x0015;
    const WM_SETTINGCHANGE: u32 = 0x001A;
    const SPI_SETHIGHCONTRAST: u64 = 0x0043;
    let wins: Vec<Arc<UserWindow>> = WINDOWS.lock().iter().filter(|w| w.alive.load(Ordering::Relaxed)).cloned().collect();
    for win in wins {
        post_to(win.tid, win.hwnd as u64, WM_SYSCOLORCHANGE, 0, 0);
        post_to(win.tid, win.hwnd as u64, WM_SETTINGCHANGE, SPI_SETHIGHCONTRAST, 0);
    }
}

/// The text size changed (Settings, accessibility): the fonts
/// SystemParametersInfo gives (SPI_GETNONCLIENTMETRICS,
/// SPI_GETICONTITLELOGFONT) follow it, and every window is told, as
/// Windows does.
pub fn metrics_changed() {
    const WM_SETTINGCHANGE: u32 = 0x001A;
    const SPI_SETNONCLIENTMETRICS: u64 = 0x002A;
    let wins: Vec<Arc<UserWindow>> = WINDOWS.lock().iter().filter(|w| w.alive.load(Ordering::Relaxed)).cloned().collect();
    for win in wins {
        post_to(win.tid, win.hwnd as u64, WM_SETTINGCHANGE, SPI_SETNONCLIENTMETRICS, 0);
    }
}

/// Is desktop window `vid` a Windows program's?
pub fn owns(vid: u32) -> bool {
    WINDOWS.lock().iter().any(|w| w.vid == vid)
}

/// Has process `pid` a window still? (Yes if the table is busy: the caller
/// only acts on a no.)
pub fn has_windows(pid: u32) -> bool {
    WINDOWS.try_lock().map_or(true, |ws| ws.iter().any(|w| w.pid == pid && w.alive.load(Ordering::Acquire)))
}

/// Has thread `tid` a window?
pub fn thread_has_windows(tid: u32) -> bool {
    WINDOWS.lock().iter().any(|w| w.tid == tid && w.alive.load(Ordering::Acquire))
}

// -----| message queues |-----

struct Timer {
    hwnd: u64,
    id: u64,
    interval: u64,
    due: u64,
}

struct Queue {
    tid: u32,
    messages: VecDeque<Msg>,
    timers: Vec<Timer>,
    /// When the thread last asked for a message (GetMessage, PeekMessage):
    /// with messages waiting and none asked for in 5 s, its windows are
    /// "not responding" (`update_hung`), as Windows has it.
    fetched: u64,
    /// It's asleep until there's one: however long, it isn't stuck.
    waiting: bool,
    /// The pointer over its windows (SetCursor).
    pointer: crate::gui::pointer::Look,
}

static QUEUES: Mutex<Vec<Queue>> = Mutex::new(Vec::new());

/// How long a thread with messages waiting may not ask for one before its
/// windows aren't responding (Windows' IsHungAppWindow: 5 s).
const HUNG_MS: u64 = 5000;

/// The windows not responding now: (process, desktop window). Worked out
/// once a second by the GUI loop (`update_hung`), so drawing a title bar
/// never waits on the queues.
static HUNG: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());

/// Work out which windows aren't responding. True if that changed.
pub fn update_hung() -> bool {
    let t = now();
    let stuck: Vec<u32> = QUEUES.lock().iter()
        .filter(|q| !q.messages.is_empty() && !q.waiting && t.saturating_sub(q.fetched) >= HUNG_MS)
        .map(|q| q.tid)
        .collect();
    let list: Vec<(u32, u32)> = if stuck.is_empty() {
        Vec::new()
    } else {
        WINDOWS.lock().iter()
            .filter(|w| w.alive.load(Ordering::Relaxed) && stuck.contains(&w.tid))
            .map(|w| (w.pid, w.vid))
            .collect()
    };
    let mut h = HUNG.lock();
    if *h == list {
        return false;
    }
    for &(pid, vid) in list.iter().filter(|x| !h.contains(x)) {
        crate::serial_println!("[USER] pid {} window {} isn't responding", pid, vid);
    }
    *h = list;
    true
}

/// Is desktop window `vid` a program's that isn't responding?
pub fn is_hung_window(vid: u32) -> bool {
    HUNG.try_lock().is_some_and(|h| h.iter().any(|x| x.1 == vid))
}

/// Has process `pid` a window that isn't responding?
pub fn is_hung_process(pid: u32) -> bool {
    HUNG.try_lock().is_some_and(|h| h.iter().any(|x| x.0 == pid))
}

fn now() -> u64 {
    crate::arch::interrupts::TICKS.load(Ordering::Relaxed)
}

fn with_queue<R>(tid: u32, f: impl FnOnce(&mut Queue) -> R) -> R {
    let mut queues = QUEUES.lock();
    if let Some(q) = queues.iter_mut().find(|q| q.tid == tid) {
        return f(q);
    }
    queues.push(Queue { tid, messages: VecDeque::new(), timers: Vec::new(), fetched: now(), waiting: false, pointer: arrow() });
    let q = queues.last_mut().unwrap();
    f(q)
}

/// What thread `tid` sleeps on while it waits for a message.
fn queue_key(tid: u32) -> Key {
    Key { space: u32::MAX, addr: tid as u64 }
}

/// There's something new for thread `tid` to look at: a message, a timer, or
/// a window of its that the desktop moved. (Call holding none of the locks
/// here.)
fn notify(tid: u32) {
    futex::wake(queue_key(tid), u32::MAX);
}

/// Everything a thread waiting for a message is woken by: its own key, and
/// the desktop minimizing, maximizing or bringing back some window.
pub fn message_keys(tid: u32) -> [Key; 2] {
    [queue_key(tid), crate::nt::io::key_of(&crate::gui::desktop::STATE_CHANGES)]
}

/// For a thread about to sleep: is anything in its queue, or due? If not,
/// when the next thing it knows of is.
pub fn anything(tid: u32) -> (bool, Option<u64>) {
    let again = report_changes(tid);
    with_queue(tid, |q| {
        let t = now();
        q.waiting = true;
        let due = q.timers.iter().map(|t| t.due).chain(again.then_some(t + 1)).min();
        (!q.messages.is_empty() || q.timers.iter().any(|x| t >= x.due), due)
    })
}

/// It has stopped waiting.
pub fn awake(tid: u32) {
    with_queue(tid, |q| {
        q.waiting = false;
        q.fetched = now();
    });
}

fn arrow() -> crate::gui::pointer::Look {
    crate::gui::pointer::Look::Standard(nt_abi::cursors::ARROW_ID)
}

/// VEIL_USER_CURSOR(id, image*).
pub fn set_pointer(id: u64, image: u64) -> NtStatus {
    use crate::gui::pointer::{Image, Look};
    use nt_abi::cursors::{CursorImage, Picture, MAX_SIDE};
    let look = if image != 0 {
        if !ptr_ok(image, core::mem::size_of::<CursorImage>()) {
            return status::ACCESS_VIOLATION;
        }
        let i = unsafe { core::ptr::read_unaligned(image as *const CursorImage) };
        if i.w == 0 || i.h == 0 || i.w > MAX_SIDE || i.h > MAX_SIDE {
            return status::INVALID_PARAMETER;
        }
        let n = (i.w * i.h) as usize;
        if !ptr_ok(i.argb, n * 4) {
            return status::ACCESS_VIOLATION;
        }
        let mut argb = Vec::with_capacity(n);
        for k in 0..n {
            argb.push(unsafe { core::ptr::read_unaligned((i.argb as *const u32).add(k)) });
        }
        let hot = (i.hot_x.clamp(0, i.w as i32 - 1), i.hot_y.clamp(0, i.h as i32 - 1));
        Look::Image(Arc::new(Image { w: i.w as i32, h: i.h as i32, hot, argb }))
    } else if id == 0 {
        Look::Hidden
    } else if id <= u16::MAX as u64 && Picture::of(id as u16).is_some() {
        Look::Standard(id as u16)
    } else {
        return status::INVALID_PARAMETER;
    };
    with_queue(current_tid(), |q| q.pointer = look);
    crate::gui::pointer::chosen();
    status::SUCCESS
}

/// The pointer the program with desktop window `vid` chose; Some(None) if
/// it isn't a program's, None if that can't be told right now.
pub fn pointer_over(vid: u32) -> Option<Option<crate::gui::pointer::Look>> {
    let tid = WINDOWS.try_lock()?.iter().find(|w| w.vid == vid).map(|w| w.tid);
    let Some(tid) = tid else { return Some(None) };
    Some(Some(QUEUES.try_lock()?.iter().find(|q| q.tid == tid).map_or_else(arrow, |q| q.pointer.clone())))
}

/// The same, of the window a mouse button is held down in.
pub fn pointer_held() -> Option<Option<crate::gui::pointer::Look>> {
    let held = TRACK.try_lock()?.capture;
    match held {
        Some((vid, _)) => pointer_over(vid),
        None => Some(None),
    }
}

fn cursor() -> (i32, i32) {
    let m = crate::task::mouse::MOUSE_STATE.lock();
    (m.x as i32, m.y as i32)
}

pub fn post_to(tid: u32, hwnd: u64, message: u32, wparam: u64, lparam: u64) {
    let (x, y) = cursor();
    let msg = Msg { hwnd, message, wparam, lparam, time: now() as u32, pt_x: x, pt_y: y, private: 0 };
    with_queue(tid, |q| {
        // Keep a runaway poster from eating the heap.
        if q.messages.len() < 10_000 {
            q.messages.push_back(msg);
        }
    });
    notify(tid);
}

// -----| questions the kernel asks (the end of a session) |-----
//
// Windows *sends* WM_QUERYENDSESSION and WM_ENDSESSION and reads what the
// window procedure returns (FALSE to WM_QUERYENDSESSION: don't end the
// session). Here the message is posted with a token in MSG's `private`
// field, and user32's DispatchMessage reports the result with
// VEIL_USER_REPLY; the desktop (gui::session_end) waits for it.

struct Question {
    token: u32,
    pid: u32,
    answer: Option<i64>,
}

static QUESTIONS: Mutex<Vec<Question>> = Mutex::new(Vec::new());
static NEXT_TOKEN: AtomicU32 = AtomicU32::new(1);

/// A top-level window of a Windows program: (hwnd, pid, its desktop window).
pub fn top_windows() -> Vec<(u32, u32, u32)> {
    WINDOWS.lock().iter()
        .filter(|w| w.alive.load(Ordering::Acquire))
        .map(|w| (w.hwnd, w.pid, w.vid))
        .collect()
}

/// Is window `hwnd` still there?
pub fn window_alive(hwnd: u32) -> bool {
    by_hwnd(hwnd as u64).is_some_and(|w| w.alive.load(Ordering::Acquire))
}

/// Post `message` to window `hwnd` as a question: the token to read the
/// answer with (`answer`), or None if the window is gone.
pub fn ask(hwnd: u32, message: u32, wparam: u64, lparam: u64) -> Option<u32> {
    let win = by_hwnd(hwnd as u64).filter(|w| w.alive.load(Ordering::Acquire))?;
    let mut token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    if token == 0 {
        token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    }
    QUESTIONS.lock().push(Question { token, pid: win.pid, answer: None });
    let (x, y) = cursor();
    let msg = Msg { hwnd: hwnd as u64, message, wparam, lparam, time: now() as u32, pt_x: x, pt_y: y, private: token };
    with_queue(win.tid, |q| q.messages.push_back(msg));
    notify(win.tid);
    Some(token)
}

/// `ask`, with the message's point at (x, y) (a drag's, not the pointer's
/// as last seen).
pub fn ask_at(hwnd: u32, message: u32, wparam: u64, lparam: u64, x: i32, y: i32) -> Option<u32> {
    let win = by_hwnd(hwnd as u64).filter(|w| w.alive.load(Ordering::Acquire))?;
    let mut token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    if token == 0 {
        token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    }
    QUESTIONS.lock().push(Question { token, pid: win.pid, answer: None });
    let msg = Msg { hwnd: hwnd as u64, message, wparam, lparam, time: now() as u32, pt_x: x, pt_y: y, private: token };
    with_queue(win.tid, |q| q.messages.push_back(msg));
    notify(win.tid);
    Some(token)
}

/// Is question `token` still waiting for its answer (not given up on)?
pub fn question_pending(token: u32) -> bool {
    QUESTIONS.lock().iter().any(|q| q.token == token && q.answer.is_none())
}

/// A Windows program's desktop window `vid`: its top-level hwnd and pid.
pub fn window_of(vid: u32) -> Option<(u32, u32)> {
    by_vid(vid).filter(|w| w.alive.load(Ordering::Acquire)).map(|w| (w.hwnd, w.pid))
}

/// The answer to question `token`, once the program has given it.
pub fn answer(token: u32) -> Option<i64> {
    QUESTIONS.lock().iter().find(|q| q.token == token).and_then(|q| q.answer)
}

/// Question `token` no longer matters (answered, or given up on).
pub fn forget(token: u32) {
    QUESTIONS.lock().retain(|q| q.token != token);
}

/// VEIL_USER_REPLY(token, result): from the process the question went to.
pub fn reply(pid: u32, token: u64, result: u64) -> NtStatus {
    let mut qs = QUESTIONS.lock();
    match qs.iter_mut().find(|q| q.token as u64 == token && q.pid == pid) {
        Some(q) => {
            q.answer = Some(result as i64);
            status::SUCCESS
        }
        // Given up on already, or not this process's.
        None => status::INVALID_PARAMETER,
    }
}

// -----| files dropped on a window (WM_DROPFILES) |-----
//
// The desktop posts VEIL_DROP with a token to the window the files were
// dropped on; user32 takes the files with VEIL_USER_DROP, finds the window
// under the point that accepts files (WS_EX_ACCEPTFILES, DragAcceptFiles)
// and gives it WM_DROPFILES with a DROPFILES block of its own, as Windows'
// shell does. user32 has the windows' styles, so it decides; the kernel
// keeps a drop only until it's taken.

/// Files dropped on a window (wParam: the token; lParam: where, in the
/// window's pixels, as a mouse message's).
const VEIL_DROP: u32 = 0x7FFF_0004;

struct Dropped {
    token: u32,
    pid: u32,
    /// When, to forget one a program never takes.
    at: u64,
    /// The paths (C:\...), each ended by a NUL, then another NUL.
    files: Vec<u16>,
}

static DROPS: Mutex<Vec<Dropped>> = Mutex::new(Vec::new());
static NEXT_DROP: AtomicU32 = AtomicU32::new(1);
/// A drop not taken in this long (ms) is forgotten: its program isn't
/// reading its messages.
const DROP_KEPT_MS: u64 = 60_000;

/// The desktop dropped the files at `paths` (VEILOS paths) on desktop window
/// `vid`, at (x, y) on the screen. False if it isn't a Windows program's.
pub fn drop_files(vid: u32, x: i32, y: i32, paths: &[String]) -> bool {
    let Some(win) = by_vid(vid) else { return false };
    let mut files: Vec<u16> = Vec::new();
    for p in paths {
        files.extend(alloc::format!("C:{}", p.replace('/', "\\")).encode_utf16());
        files.push(0);
    }
    files.push(0);
    let token = NEXT_DROP.fetch_add(1, Ordering::Relaxed).max(1);
    {
        let mut drops = DROPS.lock();
        let t = now();
        drops.retain(|d| t.saturating_sub(d.at) < DROP_KEPT_MS);
        drops.push(Dropped { token, pid: win.pid, at: t, files });
    }
    post_to(win.tid, win.hwnd as u64, VEIL_DROP, token as u64, client_lparam(&win, x, y));
    true
}

/// VEIL_USER_DROP(token, buf, cap, chars_out*): from the process the files
/// were dropped on.
pub fn take_drop(pid: u32, token: u64, buf: u64, cap: u64, chars_out: u64) -> NtStatus {
    let mut drops = DROPS.lock();
    let Some(i) = drops.iter().position(|d| d.token as u64 == token && d.pid == pid) else {
        return status::INVALID_PARAMETER;
    };
    let n = drops[i].files.len();
    if out_ok(chars_out, 4) {
        unsafe { (chars_out as *mut u32).write_unaligned(n as u32) };
    }
    if buf == 0 {
        return status::SUCCESS;
    }
    if (cap as usize) < n {
        return status::BUFFER_TOO_SMALL;
    }
    if !out_ok(buf, n * 2) {
        return status::ACCESS_VIOLATION;
    }
    unsafe { crate::arch::usercopy::put_list(buf, &drops[i].files[..n]) };
    drops.remove(i);
    status::SUCCESS
}

/// The thread is gone: so is its queue.
pub fn thread_exited(tid: u32) {
    QUEUES.lock().retain(|q| q.tid != tid);
}

/// The process is gone: close its windows.
pub fn process_exited(pid: u32) {
    DROPS.lock().retain(|d| d.pid != pid);
    RAW.lock().retain(|r| r.pid != pid);
    let gone: Vec<Arc<UserWindow>> = {
        let mut windows = WINDOWS.lock();
        let (gone, keep) = core::mem::take(&mut *windows).into_iter().partition(|w| w.pid == pid);
        *windows = keep;
        gone
    };
    for w in gone {
        w.alive.store(false, Ordering::Release);
        close_desktop_window(w.vid);
        crate::userland::file_picker::dialog_gone(w.hwnd as u64);
    }
    QUESTIONS.lock().retain(|q| q.pid != pid);
    crate::nt::sent::process_exited(pid);
}

fn close_desktop_window(vid: u32) {
    if let Some(mut wm) = crate::gui::desktop::DESKTOP_WM.try_lock() {
        wm.close_silent(vid);
    } else {
        crate::gui::desktop::schedule_close_silent(vid);
    }
    crate::gui::damage::all();
}

// -----| from the desktop |-----

/// The desktop is painting window `vid`'s content at this rectangle.
pub fn set_content_rect(vid: u32, x: i32, y: i32, w: u32, h: u32) {
    if let Some(win) = WINDOWS.try_lock().and_then(|ws| ws.iter().find(|w| w.vid == vid).cloned()) {
        let mut moved = false;
        for (slot, v) in win.content.iter().zip([x, y, w as i32, h as i32]) {
            moved |= slot.swap(v, Ordering::Relaxed) != v;
        }
        if moved {
            notify(win.tid);
        }
    }
}

/// Input for desktop window `vid` (mouse positions in screen coordinates,
/// packed y << 16 | x as the desktop does). True if it was a Windows
/// program's window.
pub fn deliver(vid: u32, message: u32, wparam: u64, lparam: u64) -> bool {
    let Some(win) = by_vid(vid) else { return false };
    let hwnd = win.hwnd as u64;
    match message {
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MOUSEMOVE => {
            // Screen to client coordinates.
            let (sx, sy) = ((lparam & 0xFFFF) as i32, ((lparam >> 16) & 0xFFFF) as i32);
            let cx = sx - win.content[0].load(Ordering::Relaxed);
            let cy = sy - win.content[1].load(Ordering::Relaxed);
            let lp = ((cy as u16 as u64) << 16) | cx as u16 as u64;
            let buttons = match message {
                WM_LBUTTONDOWN => 0x1,
                WM_RBUTTONDOWN => 0x2,
                _ => 0,
            };
            post_to(win.tid, hwnd, message, buttons | modifier_keys(), lp);
            // The window has the mouse until the button comes up.
            let (up, held) = {
                let m = crate::task::mouse::MOUSE_STATE.lock();
                if message == WM_LBUTTONDOWN { (WM_LBUTTONUP, m.left_button) } else { (WM_RBUTTONUP, m.right_button) }
            };
            if message == WM_LBUTTONDOWN || message == WM_RBUTTONDOWN {
                let mut t = TRACK.lock();
                t.pressed = (sx, sy);
                if held {
                    t.capture = Some((vid, up));
                } else {
                    t.released = t.last;
                    drop(t);
                    // Released before the click got here.
                    post_to(win.tid, hwnd, up, modifier_keys(), lp);
                }
            }
        }
        // The program reads the keyboard itself (DirectInput's exclusive level).
        WM_CHAR if crate::nt::raw_input::keys_kept(win.pid) => {}
        WM_CHAR => {
            // A typed character (its key went as WM_KEYDOWN/UP): with Ctrl a
            // control character, with Alt WM_SYSCHAR. Enter types CR. Ctrl
            // with Alt is AltGr (the character typed, which AltGr's own left
            // Ctrl comes with) where the layout has it, and types nothing
            // where it hasn't, as on Windows.
            let mut ch = if wparam == 0x0A { 0x0D } else { wparam as u32 };
            let (ctrl, alt) = (key_down(VK_CONTROL), key_down(VK_MENU));
            if ctrl && alt && !crate::sys::keyboard_layout::info().altgr {
                return true;
            }
            if ctrl && !alt && (0x40..0x80).contains(&ch) {
                ch &= 0x1F;
            }
            let msg = if alt && !ctrl { WM_SYSCHAR } else { WM_CHAR };
            post_to(win.tid, hwnd, msg, ch as u64, 1 | nt_abi::CHAR_TYPED);
        }
        _ => post_to(win.tid, hwnd, message, wparam, lparam),
    }
    true
}

// -----| the mouse beyond clicks |-----

/// What the pointer is doing to Windows programs' windows.
struct MouseTrack {
    /// A window a button went down in, and the message when it comes up.
    capture: Option<(u32, u32)>,
    /// Where on the screen it went down.
    pressed: (i32, i32),
    /// Where it was let go.
    released: (i32, i32),
    /// The window under the pointer.
    hover: u32,
    last: (i32, i32),
    /// The left and right buttons at the last look.
    buttons: (bool, bool),
}

static TRACK: Mutex<MouseTrack> = Mutex::new(MouseTrack { capture: None, pressed: (0, 0), released: (0, 0), hover: 0, last: (-1, -1), buttons: (false, false) });

const WM_MOUSEWHEEL: u32 = 0x020A;
/// The pointer left this window.
const VEIL_MOUSE_LEFT: u32 = 0x7FFF_0003;

fn modifier_keys() -> u64 {
    (key_down(VK_SHIFT) as u64) << 2 | (key_down(VK_CONTROL) as u64) << 3
}

/// Screen coordinates as the window's pixels, for lParam.
fn client_lparam(win: &UserWindow, x: i32, y: i32) -> u64 {
    let (cx, cy) = (x - win.content[0].load(Ordering::Relaxed), y - win.content[1].load(Ordering::Relaxed));
    ((cy as u16 as u64) << 16) | cx as u16 as u64
}

/// In a waiting message's `private`: it's a move from the desktop, not one a
/// program posted, which says what that program wants it to. (Others' are
/// tokens, counted up from 1.)
const DESKTOPS: u32 = u32::MAX;

/// A mouse move replaces one the program hasn't taken yet: a slow program
/// sees where the pointer is now, not everywhere it has been.
fn post_move(win: &UserWindow, wparam: u64, x: i32, y: i32) {
    let msg = Msg { hwnd: win.hwnd as u64, message: WM_MOUSEMOVE, wparam, lparam: client_lparam(win, x, y), time: now() as u32, pt_x: x, pt_y: y, private: DESKTOPS };
    with_queue(win.tid, |q| match q.messages.back_mut() {
        Some(last) if last.private == DESKTOPS && last.hwnd == msg.hwnd => *last = msg,
        _ => q.messages.push_back(msg),
    });
    notify(win.tid);
}

/// The program with the window in front, if that has the keyboard and mouse
/// (not a menu or question of the desktop's); 0 if none has. None: that
/// can't be told right now.
fn in_front() -> Option<u32> {
    let focused = crate::gui::desktop::DESKTOP_WM.try_lock()?.focused_id;
    if crate::gui::desktop::dialog_has_keys() {
        FRONT.store(0, Ordering::Relaxed);
        return Some(0);
    }
    let pid = focused.and_then(by_vid).map_or(0, |w| w.pid);
    FRONT.store(pid, Ordering::Relaxed);
    Some(pid)
}

/// Who it was, last time it could be told.
static FRONT: AtomicU32 = AtomicU32::new(0);

/// Who keeps the pointer in a rectangle (ClipCursor); 0: nobody.
static CLIPPER: AtomicU32 = AtomicU32::new(0);

/// Is the pointer kept in by the program of window `vid`, with (x, y) in the
/// window's content? Then that's the program's to the very edge: its clip
/// ends there, and the desktop's resize border isn't in its way (on Windows
/// that's outside the client area).
pub fn keeps_pointer(vid: u32, x: i32, y: i32) -> bool {
    let clipper = CLIPPER.load(Ordering::Acquire);
    clipper != 0
        && WINDOWS.try_lock().and_then(|ws| ws.iter().find(|w| w.vid == vid).cloned())
            .is_some_and(|w| w.pid == clipper && in_content(&w, x, y))
}

fn in_content(win: &UserWindow, x: i32, y: i32) -> bool {
    let [l, t, w, h] = [0, 1, 2, 3].map(|i| win.content[i].load(Ordering::Relaxed));
    x >= l && y >= t && x < l + w && y < t + h
}

/// A mouse message is taken from the queue: the program now knows where the
/// pointer is. A move says where that is now, as on Windows, not where it was
/// when the desktop last looked, unless (`old`) other mouse messages follow.
fn tell_mouse(m: &mut Msg, old: bool) {
    let desktops = m.private == DESKTOPS;
    if desktops {
        m.private = 0;
    }
    let Some(win) = by_hwnd(m.hwnd) else { return };
    let mut mouse = crate::task::mouse::MOUSE_STATE.lock();
    let (x, y) = (mouse.x, mouse.y);
    // Held down, it's the window's wherever it goes.
    if desktops && !old && (m.wparam & 3 != 0 || in_content(&win, x, y)) {
        (m.pt_x, m.pt_y) = (x, y);
        m.lparam = client_lparam(&win, x, y);
    }
    mouse.tell(win.pid, m.pt_x, m.pt_y);
    if m.message == WM_MOUSEMOVE {
        mouse.took_move(current_tid(), m.pt_x, m.pt_y);
    }
}

/// VEIL_USER_MOUSE(what, at*).
pub fn set_mouse(pid: u32, what: u64, at: u64) -> NtStatus {
    if what > 2 || what != 1 && at == 0 {
        return status::INVALID_PARAMETER;
    }
    if what == 2 {
        if !out_ok(at, 16) {
            return status::ACCESS_VIOLATION;
        }
        let all = [0, 0, crate::gui::ui::screen_w() as i32, crate::gui::ui::screen_h() as i32];
        unsafe { (at as *mut [i32; 4]).write_unaligned(crate::task::mouse::clip().unwrap_or(all)) };
        return status::SUCCESS;
    }
    let r = if at == 0 {
        None
    } else if ptr_ok(at, 16) {
        Some(unsafe { core::ptr::read_unaligned(at as *const [i32; 4]) })
    } else {
        return status::ACCESS_VIOLATION;
    };
    if r.is_none() {
        if CLIPPER.compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            crate::task::mouse::set_clip(None);
        }
        return status::SUCCESS;
    }
    let front = loop {
        match in_front() {
            Some(p) => break p,
            None => crate::nt::syscalls::wait_a_little(),
        }
    };
    if front != pid || crate::security::secure_input::owner().is_some_and(|o| o != pid) {
        return status::ACCESS_DENIED;
    }
    let r = r.unwrap();
    if what == 0 {
        crate::task::mouse::move_to(pid, r[0], r[1]);
    } else {
        if r[2] <= r[0] || r[3] <= r[1] {
            return status::INVALID_PARAMETER;
        }
        CLIPPER.store(pid, Ordering::Release);
        crate::task::mouse::set_clip(Some(r));
    }
    status::SUCCESS
}

/// A process that asked for raw input from a device.
struct Raw {
    pid: u32,
    device: u64,
    how: u64,
    hwnd: u64,
}

static RAW: Mutex<Vec<Raw>> = Mutex::new(Vec::new());

/// VEIL_USER_RAW(device, how, hwnd).
pub fn set_raw(pid: u32, device: u64, how: u64, hwnd: u64) -> NtStatus {
    use nt_abi::raw::*;
    if device > KEYBOARD || how > ALWAYS {
        return status::INVALID_PARAMETER;
    }
    if hwnd != 0 && by_hwnd(hwnd).is_none_or(|w| w.pid != pid) {
        return status::INVALID_HANDLE;
    }
    let mut raw = RAW.lock();
    raw.retain(|r| r.pid != pid || r.device != device);
    if how != OFF {
        raw.push(Raw { pid, device, how, hwnd });
    }
    status::SUCCESS
}

/// WM_INPUT for whoever asked: `input` as `nt_abi::raw` packs it.
fn post_raw(device: u64, input: u64) {
    const WM_INPUT: u32 = 0x00FF;
    let front = in_front().unwrap_or_else(|| FRONT.load(Ordering::Relaxed));
    // While a password is typed only its program hears of it.
    let secure = crate::security::secure_input::owner();
    let targets: Vec<(u64, bool)> = RAW.lock().iter()
        .filter(|r| r.device == device && (r.pid == front || r.how == nt_abi::raw::ALWAYS) && secure.is_none_or(|o| o == r.pid))
        .map(|r| (r.hwnd, r.pid == front))
        .collect();
    for (hwnd, ahead) in targets {
        let win = if hwnd != 0 {
            by_hwnd(hwnd)
        } else {
            crate::gui::desktop::DESKTOP_WM.try_lock().and_then(|wm| wm.focused_id).and_then(by_vid)
        };
        let Some(win) = win else { continue };
        let input = if ahead { input } else { input | nt_abi::raw::BEHIND };
        // Movement the program hasn't read yet adds up.
        let joined = with_queue(win.tid, |q| {
            use nt_abi::raw::{mouse, unpack, Input};
            let Some(last) = q.messages.back_mut().filter(|m| m.message == WM_INPUT && m.hwnd == win.hwnd as u64) else { return false };
            match (unpack(last.lparam), unpack(input)) {
                (Some(Input::Mouse { dx: a, dy: b, buttons: 0, .. }), Some(Input::Mouse { dx, dy, buttons: 0, .. })) => {
                    last.lparam = mouse(a + dx, b + dy, 0, 0) | last.lparam & nt_abi::raw::BEHIND;
                    true
                }
                _ => false,
            }
        });
        if !joined {
            post_to(win.tid, win.hwnd as u64, WM_INPUT, !ahead as u64, input);
        }
    }
}

fn raw_mouse(before: (bool, bool), left: bool, right: bool, wheel: i32) {
    let (dx, dy) = crate::task::mouse::take_raw();
    let change = |was: bool, is: bool, down: u16| match (was, is) {
        (false, true) => down,
        (true, false) => down << 1,
        _ => 0,
    };
    // RI_MOUSE_LEFT_BUTTON_DOWN, RI_MOUSE_RIGHT_BUTTON_DOWN, RI_MOUSE_WHEEL.
    let buttons = change(before.0, left, 1) | change(before.1, right, 4) | if wheel != 0 { 0x400 } else { 0 };
    if (dx, dy, buttons) != (0, 0, 0) && !RAW.lock().is_empty() {
        post_raw(nt_abi::raw::MOUSE, nt_abi::raw::mouse(dx, dy, buttons, -wheel));
    }
}

/// Every desktop poll: movement, button releases and the wheel, in
/// notches and in 120ths of one (a touchpad's are less), towards the user
/// positive.
pub fn mouse_tick(x: i32, y: i32, left: bool, right: bool, wheel: i32, scroll: i32) {
    // Another program came to the front: the pointer isn't kept in.
    let clipper = CLIPPER.load(Ordering::Acquire);
    if clipper != 0 && in_front().is_some_and(|p| p != clipper) {
        CLIPPER.store(0, Ordering::Release);
        crate::task::mouse::set_clip(None);
    }
    let Some(mut t) = TRACK.try_lock() else { return };
    let before = core::mem::replace(&mut t.buttons, (left, right));
    raw_mouse(before, left, right, wheel);
    let stirred = crate::task::mouse::MOUSE_STATE.lock().stirred();
    let moved = stirred || t.last != (x, y);
    t.last = (x, y);
    let buttons = left as u64 | (right as u64) << 1 | modifier_keys();
    if let Some((vid, up)) = t.capture {
        let held = if up == WM_LBUTTONUP { left } else { right };
        match by_vid(vid) {
            Some(win) if !held => {
                post_to(win.tid, win.hwnd as u64, up, buttons, client_lparam(&win, x, y));
                t.capture = None;
                t.released = (x, y);
            }
            Some(win) if moved => post_move(&win, buttons, x, y),
            Some(_) => {}
            None => t.capture = None,
        }
    }
    // Who's under the pointer (with the mouse held, the capture's window).
    let under = match t.capture {
        Some((vid, _)) => vid,
        None => match crate::gui::desktop::DESKTOP_WM.try_lock() {
            Some(wm) => wm.content_at(x, y).filter(|&v| owns(v)).unwrap_or(0),
            None => t.hover,
        },
    };
    if under != t.hover {
        if let Some(old) = by_vid(t.hover) {
            post_to(old.tid, old.hwnd as u64, VEIL_MOUSE_LEFT, 0, 0);
        }
        t.hover = under;
    }
    let Some(win) = by_vid(under) else { return };
    if moved && t.capture.is_none() {
        post_move(&win, buttons, x, y);
    }
    if scroll != 0 {
        // One notch is WHEEL_DELTA (120); forward, away from the user, is
        // positive. lParam carries the window's pixels here; user32 puts the
        // screen position there, having found the child.
        let delta = (-scroll).clamp(-32768, 32767);
        post_to(win.tid, win.hwnd as u64, WM_MOUSEWHEEL, ((delta as i16 as u16 as u64) << 16) | buttons, client_lparam(&win, x, y));
    }
}

// -----| keys |-----

const VK_SHIFT: u32 = 0x10;
const VK_CONTROL: u32 = 0x11;
const VK_MENU: u32 = 0x12;
const VK_F10: u32 = 0x79;

/// Each virtual key's state: bit 0 down, bit 1 toggled (Caps Lock, ...).
static KEYS: [core::sync::atomic::AtomicU8; 256] = [const { core::sync::atomic::AtomicU8::new(0) }; 256];
/// The keys as programs other than secure input's owner see them
/// (GetAsyncKeyState): KEYS, except that while secure input is on it stays
/// as it was when it came on.
static SHOWN: [core::sync::atomic::AtomicU8; 256] = [const { core::sync::atomic::AtomicU8::new(0) }; 256];

/// Secure input went off (security/secure_input.rs): other programs see the
/// keys again. A key still held shows as held; the toggles show as they
/// were, but for the lock keys', which the keyboard's lights show anyway:
/// each key's toggle flips with every press, and would tell how many times
/// it was pressed while hidden.
pub fn thaw_keys() {
    for (vk, k) in KEYS.iter().enumerate() {
        let live = k.load(Ordering::Relaxed);
        let toggle = if matches!(vk, 0x14 | 0x90 | 0x91) { live & 2 } else { SHOWN[vk].load(Ordering::Relaxed) & 2 };
        SHOWN[vk].store(toggle | (live & 1), Ordering::Relaxed);
    }
}

/// Window `vid`'s process, if it's a Windows program's window whose
/// password edit has user32's focus (security/secure_input.rs).
pub fn secure_focus(vid: u32) -> Option<u32> {
    let win = by_vid(vid)?;
    win.secure.load(Ordering::Acquire).then_some(win.pid)
}

/// VEIL_USER_SECURE(hwnd, on): from user32's edit control, for a password
/// edit's focus. Only for the caller's own window.
pub fn set_secure(pid: u32, hwnd: u64, on: u64) -> NtStatus {
    let Some(win) = by_hwnd(hwnd) else { return status::INVALID_HANDLE };
    if win.pid != pid {
        return status::ACCESS_DENIED;
    }
    win.secure.store(on != 0, Ordering::Release);
    status::SUCCESS
}

fn key_down(vk: u32) -> bool {
    KEYS[vk as usize & 0xFF].load(Ordering::Relaxed) & 1 != 0
}

/// A key's virtual-key code, the left/right one for Shift, Ctrl and Alt,
/// its set-1 scan code and whether it's an extended key.
fn vk_of(key: pc_keyboard::KeyCode) -> Option<(u32, Option<u32>, u32, bool)> {
    use pc_keyboard::KeyCode as K;
    Some(match key {
        K::Escape => (0x1B, None, 0x01, false),
        K::F1 => (0x70, None, 0x3B, false),
        K::F2 => (0x71, None, 0x3C, false),
        K::F3 => (0x72, None, 0x3D, false),
        K::F4 => (0x73, None, 0x3E, false),
        K::F5 => (0x74, None, 0x3F, false),
        K::F6 => (0x75, None, 0x40, false),
        K::F7 => (0x76, None, 0x41, false),
        K::F8 => (0x77, None, 0x42, false),
        K::F9 => (0x78, None, 0x43, false),
        K::F10 => (0x79, None, 0x44, false),
        K::F11 => (0x7A, None, 0x57, false),
        K::F12 => (0x7B, None, 0x58, false),
        K::PrintScreen | K::SysRq => (0x2C, None, 0x37, true),
        K::ScrollLock => (0x91, None, 0x46, false),
        K::PauseBreak => (0x13, None, 0x45, false),
        K::Oem8 => (0xC0, None, 0x29, false),
        K::Key1 => (0x31, None, 0x02, false),
        K::Key2 => (0x32, None, 0x03, false),
        K::Key3 => (0x33, None, 0x04, false),
        K::Key4 => (0x34, None, 0x05, false),
        K::Key5 => (0x35, None, 0x06, false),
        K::Key6 => (0x36, None, 0x07, false),
        K::Key7 => (0x37, None, 0x08, false),
        K::Key8 => (0x38, None, 0x09, false),
        K::Key9 => (0x39, None, 0x0A, false),
        K::Key0 => (0x30, None, 0x0B, false),
        K::OemMinus => (0xBD, None, 0x0C, false),
        K::OemPlus => (0xBB, None, 0x0D, false),
        K::Backspace => (0x08, None, 0x0E, false),
        K::Tab => (0x09, None, 0x0F, false),
        K::Oem4 => (0xDB, None, 0x1A, false),
        K::Oem6 => (0xDD, None, 0x1B, false),
        K::Oem7 => (0xDC, None, 0x2B, false),
        // The key left of Z on ISO keyboards (scancode 56): VK_OEM_102.
        K::Oem5 => (0xE2, None, 0x56, false),
        // Japanese keyboards' own: Muhenkan, Henkan, Katakana/Hiragana,
        // Ro (\ _) and Yen.
        K::Oem9 => (0x1D, None, 0x7B, false),
        K::Oem10 => (0x1C, None, 0x79, false),
        K::Oem11 => (0xF2, None, 0x70, false),
        K::Oem12 => (0xE2, None, 0x73, false),
        K::Oem13 => (0xDC, None, 0x7D, false),
        K::Return => (0x0D, None, 0x1C, false),
        K::CapsLock => (0x14, None, 0x3A, false),
        K::Oem1 => (0xBA, None, 0x27, false),
        K::Oem3 => (0xDE, None, 0x28, false),
        K::OemComma => (0xBC, None, 0x33, false),
        K::OemPeriod => (0xBE, None, 0x34, false),
        K::Oem2 => (0xBF, None, 0x35, false),
        K::Spacebar => (0x20, None, 0x39, false),
        K::LShift => (VK_SHIFT, Some(0xA0), 0x2A, false),
        K::RShift => (VK_SHIFT, Some(0xA1), 0x36, false),
        K::LControl => (VK_CONTROL, Some(0xA2), 0x1D, false),
        K::RControl | K::RControl2 => (VK_CONTROL, Some(0xA3), 0x1D, true),
        K::LAlt => (VK_MENU, Some(0xA4), 0x38, false),
        K::RAltGr | K::RAlt2 => (VK_MENU, Some(0xA5), 0x38, true),
        K::LWin => (0x5B, None, 0x5B, true),
        K::RWin => (0x5C, None, 0x5C, true),
        K::Apps => (0x5D, None, 0x5D, true),
        K::Insert => (0x2D, None, 0x52, true),
        K::Home => (0x24, None, 0x47, true),
        K::PageUp => (0x21, None, 0x49, true),
        K::Delete => (0x2E, None, 0x53, true),
        K::End => (0x23, None, 0x4F, true),
        K::PageDown => (0x22, None, 0x51, true),
        K::ArrowUp => (0x26, None, 0x48, true),
        K::ArrowLeft => (0x25, None, 0x4B, true),
        K::ArrowDown => (0x28, None, 0x50, true),
        K::ArrowRight => (0x27, None, 0x4D, true),
        K::NumpadLock => (0x90, None, 0x45, true),
        K::NumpadDivide => (0x6F, None, 0x35, true),
        K::NumpadMultiply => (0x6A, None, 0x37, false),
        K::NumpadSubtract => (0x6D, None, 0x4A, false),
        K::NumpadAdd => (0x6B, None, 0x4E, false),
        K::NumpadEnter => (0x0D, None, 0x1C, true),
        K::NumpadPeriod => (0x6E, None, 0x53, false),
        K::Numpad0 => (0x60, None, 0x52, false),
        K::Numpad1 => (0x61, None, 0x4F, false),
        K::Numpad2 => (0x62, None, 0x50, false),
        K::Numpad3 => (0x63, None, 0x51, false),
        K::Numpad4 => (0x64, None, 0x4B, false),
        K::Numpad5 => (0x65, None, 0x4C, false),
        K::Numpad6 => (0x66, None, 0x4D, false),
        K::Numpad7 => (0x67, None, 0x47, false),
        K::Numpad8 => (0x68, None, 0x48, false),
        K::Numpad9 => (0x69, None, 0x49, false),
        K::A => (0x41, None, 0x1E, false),
        K::B => (0x42, None, 0x30, false),
        K::C => (0x43, None, 0x2E, false),
        K::D => (0x44, None, 0x20, false),
        K::E => (0x45, None, 0x12, false),
        K::F => (0x46, None, 0x21, false),
        K::G => (0x47, None, 0x22, false),
        K::H => (0x48, None, 0x23, false),
        K::I => (0x49, None, 0x17, false),
        K::J => (0x4A, None, 0x24, false),
        K::K => (0x4B, None, 0x25, false),
        K::L => (0x4C, None, 0x26, false),
        K::M => (0x4D, None, 0x32, false),
        K::N => (0x4E, None, 0x31, false),
        K::O => (0x4F, None, 0x18, false),
        K::P => (0x50, None, 0x19, false),
        K::Q => (0x51, None, 0x10, false),
        K::R => (0x52, None, 0x13, false),
        K::S => (0x53, None, 0x1F, false),
        K::T => (0x54, None, 0x14, false),
        K::U => (0x55, None, 0x16, false),
        K::V => (0x56, None, 0x2F, false),
        K::W => (0x57, None, 0x11, false),
        K::X => (0x58, None, 0x2D, false),
        K::Y => (0x59, None, 0x15, false),
        K::Z => (0x5A, None, 0x2C, false),
        _ => return None,
    })
}

/// A key's virtual key as on a US keyboard (its place), with the left or
/// right one of Shift, Ctrl and Alt.
pub fn physical_vk(key: pc_keyboard::KeyCode) -> Option<u32> {
    vk_of(key).map(|(vk, ..)| vk)
}

/// A key's scan code, and whether it's extended (after E0).
pub fn physical_scan(key: pc_keyboard::KeyCode) -> Option<(u32, bool)> {
    vk_of(key).map(|(_, _, scan, ext)| (scan, ext))
}

/// A key's virtual key with the keyboard layout in use
/// (sys::keyboard_layout), and its left or right one.
pub fn layout_vk(key: pc_keyboard::KeyCode) -> Option<(u32, Option<u32>)> {
    let (vk, side, ..) = vk_of(key)?;
    Some((crate::sys::keyboard_layout::vk(crate::sys::keyboard_layout::active(), key, vk), side))
}

pub fn is_numpad(key: pc_keyboard::KeyCode) -> bool {
    use pc_keyboard::KeyCode as K;
    matches!(key, K::Numpad0 | K::Numpad1 | K::Numpad2 | K::Numpad3 | K::Numpad4 | K::Numpad5 | K::Numpad6
        | K::Numpad7 | K::Numpad8 | K::Numpad9 | K::NumpadPeriod | K::NumpadAdd | K::NumpadSubtract
        | K::NumpadMultiply | K::NumpadDivide | K::NumpadEnter | K::NumpadLock)
}

/// The virtual key each key held down was given (by scan code, E0 ones
/// from 0x80): its release gets the same one, if the layout changed while
/// it was held.
static DOWN_VK: [core::sync::atomic::AtomicU8; 256] = [const { core::sync::atomic::AtomicU8::new(0) }; 256];

/// A key went down or up. The key state is kept for every key (for
/// GetAsyncKeyState); if a Windows program's window has the keyboard, it
/// gets WM_KEYDOWN/WM_KEYUP (WM_SYSKEYDOWN/UP with Alt, or for F10).
/// True if a program's window had the keyboard.
pub fn key_event(key: pc_keyboard::KeyCode, state: pc_keyboard::KeyState) -> bool {
    use pc_keyboard::KeyState;
    let Some((_, side, scan, ext)) = vk_of(key) else { return false };
    // AltGr: Windows sends left Ctrl with it (programs see Ctrl+Alt, and
    // the keys typed with it are characters, not Alt shortcuts).
    if matches!(key, pc_keyboard::KeyCode::RAltGr | pc_keyboard::KeyCode::RAlt2)
        && crate::sys::keyboard_layout::info().altgr
    {
        key_event(pc_keyboard::KeyCode::LControl, state);
    }
    let slot = &DOWN_VK[(scan as usize & 0x7F) | (ext as usize) << 7];
    let vk = match state {
        KeyState::Up => match slot.swap(0, Ordering::Relaxed) {
            0 => layout_vk(key).map_or(0, |v| v.0),
            v => v as u32,
        },
        _ => {
            let v = layout_vk(key).map_or(0, |v| v.0);
            slot.store(v as u8, Ordering::Relaxed);
            v
        }
    };
    let presses: &[bool] = match state {
        KeyState::Down => &[true],
        KeyState::Up => &[false],
        KeyState::SingleShot => &[true, false],
    };
    // Waits for the window list: passed over, the key would be lost.
    let focused = crate::gui::desktop::DESKTOP_WM.lock().focused_id;
    let target = focused.and_then(by_vid);
    // A context menu or a question above the windows has the keyboard: what
    // is pressed there isn't typed into the program behind it too. A release
    // still goes, for a key pressed before the menu opened.
    let dialog = target.is_some() && crate::gui::desktop::dialog_has_keys();
    let mut sent = false;
    for &down in presses {
        crate::nt::raw_input::key(scan, ext, down);
        let was = key_down(vk);
        for v in core::iter::once(vk).chain(side) {
            let k = &KEYS[v as usize];
            let old = k.load(Ordering::Relaxed);
            let toggled = if down && old & 1 == 0 { old ^ 2 } else { old };
            k.store((toggled & 2) | down as u8, Ordering::Relaxed);
            // Other programs see it too, unless a password is being typed.
            if !crate::security::secure_input::on() {
                SHOWN[v as usize].store((toggled & 2) | down as u8, Ordering::Relaxed);
            }
        }
        let message = |alt: bool| {
            let sys = (alt && !key_down(VK_CONTROL)) || vk == VK_F10 || vk == VK_MENU;
            match (down, sys) {
                (true, false) => WM_KEYDOWN,
                (false, false) => WM_KEYUP,
                (true, true) => WM_SYSKEYDOWN,
                (false, true) => WM_SYSKEYUP,
            }
        };
        if !RAW.lock().is_empty() {
            let flags = !down as u8 | (ext as u8) << 1;
            post_raw(nt_abi::raw::KEYBOARD, nt_abi::raw::key(vk as u8, scan as u8, flags, message(key_down(VK_MENU)) as u16));
        }
        let Some(win) = target.as_ref() else { continue };
        if dialog && down {
            continue;
        }
        sent = true;
        // DirectInput's exclusive level: the program reads the keyboard itself.
        if crate::nt::raw_input::keys_kept(win.pid) {
            continue;
        }
        let alt = key_down(VK_MENU);
        let message = message(alt);
        // lParam: repeat count, scan code, extended, context (Alt), previous
        // state, transition.
        let lp = 1 | (scan as u64) << 16 | (ext as u64) << 24 | ((alt && vk != VK_MENU) as u64) << 29
            | ((was || !down) as u64) << 30 | (!down as u64) << 31;
        post_to(win.tid, win.hwnd as u64, message, vk as u64, lp);
    }
    // A key the program had: the desktop doesn't also use it as a shortcut.
    sent && !dialog
}

/// Alt+Tab is over and Alt is being let go: the window now active gets a
/// key press of VK 0xFF (no key) with Alt first, as Windows sends, so that
/// to DefWindowProc the Alt release that follows isn't Alt pressed alone,
/// which opens the menu bar.
pub fn mask_alt() {
    if !key_down(VK_MENU) {
        return;
    }
    let focused = crate::gui::desktop::DESKTOP_WM.lock().focused_id;
    let target = focused.and_then(by_vid);
    let Some(win) = target else { return };
    post_to(win.tid, win.hwnd as u64, WM_SYSKEYDOWN, 0xFF, 1 | 1 << 29);
    post_to(win.tid, win.hwnd as u64, WM_SYSKEYUP, 0xFF, 1 | 1 << 29 | 1 << 30 | 1 << 31);
}

// -----| the desktop's view: drawing a window's pixels |-----

/// A desktop window's content: a Windows program's surface.
pub struct PixelWidget {
    id: u32,
    rect: crate::gui::gui_toolkit::Rect,
    flags: crate::gui::gui_toolkit::WidgetFlags,
    window: Arc<UserWindow>,
}

impl crate::gui::gui_toolkit::Widget for PixelWidget {
    fn id(&self) -> u32 {
        self.id
    }
    fn flags(&self) -> crate::gui::gui_toolkit::WidgetFlags {
        self.flags
    }
    fn flags_mut(&mut self) -> &mut crate::gui::gui_toolkit::WidgetFlags {
        &mut self.flags
    }
    fn rect(&self) -> crate::gui::gui_toolkit::Rect {
        self.rect
    }
    fn measure(&self, available: crate::gui::gui_toolkit::Size) -> crate::gui::gui_toolkit::Size {
        available
    }
    fn layout(&mut self, rect: crate::gui::gui_toolkit::Rect) {
        self.rect = rect;
    }
    fn paint(&self, _r: &crate::gui::gui_toolkit::Renderer) {
        let w = &self.window;
        let (x, y) = (w.content[0].load(Ordering::Relaxed), w.content[1].load(Ordering::Relaxed));
        let (cw, ch) = (w.content[2].load(Ordering::Relaxed).max(0) as u32, w.content[3].load(Ordering::Relaxed).max(0) as u32);
        let shape = w.shape.lock().clone();
        let Some(shape) = shape else {
            w.draw(x, y, cw, ch);
            return;
        };
        for r in shape {
            crate::gui::ui::clip_set(x + r[0], y + r[1], (r[2] - r[0]).max(0) as u32, (r[3] - r[1]).max(0) as u32);
            w.draw(x, y, cw, ch);
        }
        crate::gui::ui::clip_reset();
    }
    fn handle_event(&mut self, _ev: crate::gui::gui_toolkit::WidgetEvent) -> bool {
        false
    }
}

// -----| services for user32 |-----

/// Height of the desktop's title bar above a window's client area, and its
/// border on each side.
fn frame(popup: bool) -> (u32, u32) {
    if popup {
        return (0, 0);
    }
    (crate::gui::gui_toolkit::ACTIVE_THEME.lock().titlebar_height, 1)
}

fn read_title(p: u64) -> String {
    let mut s = String::new();
    if p == 0 {
        return s;
    }
    for i in 0..256u64 {
        let a = p + i * 2;
        if !ptr_ok(a, 2) {
            break;
        }
        let u = unsafe { core::ptr::read_unaligned(a as *const u16) };
        if u == 0 {
            break;
        }
        s.push(char::from_u32(u as u32).unwrap_or('?'));
    }
    s
}

pub fn current_tid() -> u32 {
    unsafe { (*crate::sched::kthread::current_user()).tid }
}

/// Is thread `tid` one of process `pid`'s?
fn thread_of(pid: u32, tid: u32) -> bool {
    let Some(p) = crate::sched::process::PROCESSOR.lock().find(pid) else { return false };
    let mine = p.threads.lock().iter().any(|t| t.tid == tid);
    mine
}

/// Process `pid` is acting on a window of process `win_pid`. Refused (and
/// logged, `secure_input::refused`) when that's another process and it is
/// taking a password (sec.input).
fn refuse_while_secure(pid: u32, win_pid: u32, what: &str) -> bool {
    let refuse = pid != win_pid && crate::security::secure_input::owner() == Some(win_pid);
    if refuse {
        crate::security::secure_input::refused(pid, what);
    }
    refuse
}

/// VEIL_USER_CREATE_WINDOW(params*, hwnd_out*).
pub fn create_window(proc: &crate::sched::process::Process, params: u64, out: u64) -> NtStatus {
    if !ptr_ok(params, core::mem::size_of::<WindowParams>()) || !out_ok(out, 8) {
        return status::ACCESS_VIOLATION;
    }
    let pid = proc.pid;
    let off_screen = !crate::nt::winsta::current_desktop(proc).on_screen();
    let p = unsafe { core::ptr::read_unaligned(params as *const WindowParams) };
    let (cw, ch) = (p.client_w.clamp(1, 4096), p.client_h.clamp(1, 4096));
    let title = read_title(p.title);
    let popup = p.flags & nt_abi::WINDOW_POPUP != 0;
    let (title_h, border) = frame(popup);
    let vid = {
        let mut wm = crate::gui::desktop::DESKTOP_WM.lock();
        let focused = wm.focused_id;
        let vid = wm.open(&title, p.x, p.y, cw + 2 * border, ch + title_h, pid);
        if popup {
            // Exactly where asked (no tiling), and the focus stays put.
            if let Some(dw) = wm.windows.iter_mut().find(|w| w.id == vid) {
                dw.frameless = true;
                dw.resizable = false;
                dw.rect = crate::gui::gui_toolkit::Rect::new(p.x, p.y, cw, ch);
            }
        }
        // Nor does one that isn't shown yet take it (a program could have the
        // keys unseen).
        if popup || off_screen || p.flags & nt_abi::WINDOW_VISIBLE == 0 {
            wm.focused_id = focused;
        }
        if p.flags & nt_abi::WINDOW_OWNED != 0 || off_screen {
            if let Some(dw) = wm.windows.iter_mut().find(|w| w.id == vid) {
                dw.taskbar = false;
            }
        }
        vid
    };
    let hwnd = new_hwnd();
    let win = Arc::new(UserWindow {
        hwnd,
        pid,
        tid: current_tid(),
        vid,
        surface: Mutex::new(Surface::new(cw, ch)),
        content: [AtomicI32::new(p.x + border as i32), AtomicI32::new(p.y + title_h as i32), AtomicI32::new(cw as i32), AtomicI32::new(ch as i32)],
        state_told: AtomicU32::new(0),
        state_seen: AtomicU32::new(0),
        reported: Mutex::new(WindowPlace { x: p.x + border as i32, y: p.y + title_h as i32, w: cw, h: ch }),
        alive: AtomicBool::new(true),
        popup,
        off_screen: AtomicBool::new(off_screen),
        secure: AtomicBool::new(false),
        look: Mutex::new(WindowLook::default()),
        shared: Mutex::new(None),
        layer: Mutex::new((0, 255, 0)),
        shape: Mutex::new(None),
    });
    {
        let mut wm = crate::gui::desktop::DESKTOP_WM.lock();
        if let Some(dw) = wm.windows.iter_mut().find(|w| w.id == vid) {
            dw.set_content(alloc::boxed::Box::new(PixelWidget {
                id: vid,
                rect: crate::gui::gui_toolkit::Rect::default(),
                flags: crate::gui::gui_toolkit::WidgetFlags::active(),
                window: win.clone(),
            }));
            if p.flags & nt_abi::WINDOW_VISIBLE == 0 || off_screen {
                dw.state = crate::gui::desktop::WindowState::Minimized;
            }
        }
    }
    WINDOWS.lock().push(win);
    unsafe { (out as *mut u64).write_unaligned(hwnd as u64) };
    crate::serial_println!("[USER] pid {} window {:#x} '{}' {}x{} flags {:#x}", pid, hwnd, title, cw, ch, p.flags);
    status::SUCCESS
}

/// VEIL_USER_DESTROY_WINDOW(hwnd): only the caller's own window, as
/// DestroyWindow on another thread's window fails with ERROR_ACCESS_DENIED
/// on Windows. (Windows asks for the same thread; user32 keeps one window
/// table per process, so the kernel asks for the same process.)
pub fn destroy_window(pid: u32, hwnd: u64) -> NtStatus {
    let Some(win) = by_hwnd(hwnd) else { return status::INVALID_HANDLE };
    if win.pid != pid {
        refuse_while_secure(pid, win.pid, "destroying a window of the program taking a password");
        return status::ACCESS_DENIED;
    }
    WINDOWS.lock().retain(|w| w.hwnd != win.hwnd);
    win.alive.store(false, Ordering::Release);
    close_desktop_window(win.vid);
    crate::userland::file_picker::dialog_gone(hwnd);
    // Its timers go too.
    let mut queues = QUEUES.lock();
    for q in queues.iter_mut() {
        q.timers.retain(|t| t.hwnd != hwnd);
    }
    status::SUCCESS
}

pub fn show_window(pid: u32, hwnd: u64, show: u64) -> NtStatus {
    let Some(win) = by_hwnd(hwnd) else { return status::INVALID_HANDLE };
    if win.off_screen.load(Ordering::Acquire) {
        return status::SUCCESS; // Shown, where nobody can see it.
    }
    use crate::security::secure_input;
    // While a password is typed, another program neither hides the window
    // it's typed in nor takes the focus (SetForegroundWindow).
    let owner_window = secure_input::owner().is_some_and(|o| o == win.pid) && secure_focus(win.vid).is_some();
    if owner_window && pid != win.pid && matches!(show as u32, 0 | 2) {
        secure_input::refused(pid, "hiding the window a password is typed in");
        return status::ACCESS_DENIED;
    }
    // Maximizing resizes it (set_pos refuses that too).
    if matches!(show as u32, 3 | 6) && refuse_while_secure(pid, win.pid, "maximizing a window of the program taking a password") {
        return status::ACCESS_DENIED;
    }
    let focus = show as u32 == 1 && secure_input::may_take_focus(pid);
    if show as u32 == 1 && !focus {
        secure_input::refused(pid, "taking the focus");
    }
    let mut wm = crate::gui::desktop::DESKTOP_WM.lock();
    if let Some(dw) = wm.windows.iter_mut().find(|w| w.id == win.vid) {
        match show as u32 {
            0 | 2 => dw.minimize(),
            3 => dw.maximize(),
            5 => dw.restore(),
            6 => dw.maximize_when_shown(),
            _ => dw.unminimize(),
        }
        dw.dirty = true;
        // The caller finds it at its new place already, as after ShowWindow
        // on Windows; another process's window hears of it (report_changes).
        let c = dw.content_rect();
        set_content_rect(win.vid, c.x, c.y, c.w, c.h);
        if win.pid == pid {
            let place = WindowPlace { x: c.x, y: c.y, w: c.w.max(1), h: c.h.max(1) };
            *win.reported.lock() = place;
            let mut s = win.surface.lock();
            if s.w != place.w || s.h != place.h {
                s.resize(place.w, place.h);
            }
        }
    }
    if focus {
        wm.focus(win.vid);
    }
    crate::gui::damage::all();
    status::SUCCESS
}

/// Take a window off the screen while its program still has it as shown: the
/// File Manager is in its place (userland::file_picker). Or put it there,
/// in front. False if there's no such window.
pub fn set_off_screen(hwnd: u64, off: bool) -> bool {
    let Some(win) = by_hwnd(hwnd) else { return false };
    win.off_screen.store(off, Ordering::Release);
    let mut wm = crate::gui::desktop::DESKTOP_WM.lock();
    let Some(dw) = wm.windows.iter_mut().find(|w| w.id == win.vid) else { return false };
    if off {
        dw.minimize();
        dw.taskbar = false;
    } else {
        dw.unminimize();
        dw.taskbar = true;
        wm.focus(win.vid);
    }
    drop(wm);
    crate::userland::apps::TERMINAL_OUTPUT.store(true, Ordering::Release);
    true
}

/// VEIL_USER_SET_TEXT(hwnd, text*): the desktop title of the caller's own
/// window. On Windows SetWindowText on another process's window sends it
/// WM_SETTEXT and the owner's window procedure changes the title; this call
/// changes the title directly, without the owner's user32 knowing (its
/// GetWindowText would still say the old one), so it isn't that, and it is
/// refused for anyone else's window: a program can't retitle another's.
/// user32 only calls it from its own WM_SETTEXT handling.
pub fn set_text(pid: u32, hwnd: u64, text: u64) -> NtStatus {
    let Some(win) = by_hwnd(hwnd) else { return status::INVALID_HANDLE };
    if win.pid != pid {
        refuse_while_secure(pid, win.pid, "retitling a window of the program taking a password");
        return status::ACCESS_DENIED;
    }
    let title = read_title(text);
    if let Some(dw) = crate::gui::desktop::DESKTOP_WM.lock().windows.iter_mut().find(|w| w.id == win.vid) {
        dw.title = title;
        dw.dirty = true;
    }
    crate::gui::damage::all();
    status::SUCCESS
}

/// VEIL_USER_SET_POS(hwnd, place*, flags): place is the frame's screen
/// position and the client size (flags: 1 move, 2 size; 4: only its own
/// place, which a maximized window goes back to).
///
/// Another process may move and size a window, as SetWindowPos may on
/// Windows; the owner is then told as if the user had dragged it (its
/// user32 sends WM_WINDOWPOSCHANGED, WM_SIZE and WM_MOVE). Not while the
/// owner is taking a password (sec.input): a window moved off screen or
/// shrunk to nothing is as good as hidden.
pub fn set_pos(pid: u32, hwnd: u64, place: u64, flags: u64) -> NtStatus {
    let Some(win) = by_hwnd(hwnd) else { return status::INVALID_HANDLE };
    if flags & 7 != 0 && refuse_while_secure(pid, win.pid, "moving or resizing a window of the program taking a password") {
        return status::ACCESS_DENIED;
    }
    let own = win.pid == pid;
    if !ptr_ok(place, core::mem::size_of::<WindowPlace>()) {
        return status::ACCESS_VIOLATION;
    }
    let p = unsafe { core::ptr::read_unaligned(place as *const WindowPlace) };
    let (title_h, border) = frame(win.popup || win.look.lock().bare != 0);
    if let Some(dw) = crate::gui::desktop::DESKTOP_WM.lock().windows.iter_mut().find(|w| w.id == win.vid) {
        if flags & 4 != 0 {
            dw.set_normal_rect(crate::gui::gui_toolkit::Rect::new(p.x, p.y, p.w.clamp(1, 4096) + 2 * border, p.h.clamp(1, 4096) + title_h));
            return status::SUCCESS;
        }
        if flags & 1 != 0 {
            dw.rect.x = p.x;
            dw.rect.y = p.y;
        }
        if flags & 2 != 0 {
            dw.rect.w = p.w.clamp(1, 4096) + 2 * border;
            dw.rect.h = p.h.clamp(1, 4096) + title_h;
        }
        dw.dirty = true;
        let place = WindowPlace { x: dw.rect.x + border as i32, y: dw.rect.y + title_h as i32, w: dw.rect.w - 2 * border, h: dw.rect.h - title_h };
        set_content_rect(win.vid, place.x, place.y, place.w, place.h);
        // What the program now sees: no notice for its own change. Another
        // process's change is left unreported, so the owner's next
        // GetMessage finds it (report_changes), resizes the surface and
        // tells user32 (VEIL_GEOMETRY), as for a drag.
        if own {
            *win.reported.lock() = place;
            let mut s = win.surface.lock();
            if s.w != place.w || s.h != place.h {
                s.resize(place.w, place.h);
            }
        }
    }
    crate::gui::damage::all();
    status::SUCCESS
}

pub fn get_pos(hwnd: u64, out: u64) -> NtStatus {
    let Some(win) = by_hwnd(hwnd) else { return status::INVALID_HANDLE };
    if !out_ok(out, core::mem::size_of::<WindowPlace>()) {
        return status::ACCESS_VIOLATION;
    }
    unsafe { (out as *mut WindowPlace).write_unaligned(*win.reported.lock()) };
    status::SUCCESS
}

/// May process `pid` draw in `win`? A window's pixels are its program's, and
/// another program painting over them (a fake password prompt in a real
/// window) is refused; but a program may have others do its drawing, as a
/// browser has its GPU process, so those it started (and those they did) may.
/// Not while it takes a password (sec.input).
fn may_draw(pid: u32, win: &UserWindow) -> bool {
    if pid == win.pid {
        return true;
    }
    if refuse_while_secure(pid, win.pid, "drawing in a window of the program taking a password") {
        return false;
    }
    let processes = crate::sched::process::PROCESSOR.lock();
    let mut p = pid;
    for _ in 0..16 {
        match processes.find(p).map(|p| p.parent_pid.load(Ordering::Relaxed)) {
            Some(parent) if parent == win.pid => return true,
            Some(parent) if parent != 0 => p = parent,
            _ => return false,
        }
    }
    false
}

/// VEIL_USER_SURFACE(hwnd, surface*).
pub fn set_surface(proc: &Arc<crate::sched::process::Process>, hwnd: u64, surface: u64) -> NtStatus {
    let Some(win) = by_hwnd(hwnd).filter(|w| w.pid == proc.pid) else { return status::INVALID_HANDLE };
    if !ptr_ok(surface, core::mem::size_of::<SurfaceRef>()) {
        return status::ACCESS_VIOLATION;
    }
    let mut r = unsafe { core::ptr::read_unaligned(surface as *const SurfaceRef) };
    let Some(crate::nt::objects::KernelObjectRef::Section(section)) = crate::nt::process::object(proc, r.section) else {
        return status::INVALID_HANDLE;
    };
    static SERIAL: AtomicU32 = AtomicU32::new(1);
    r.serial = SERIAL.fetch_add(1, Ordering::Relaxed);
    *win.shared.lock() = Some((section, r));
    status::SUCCESS
}

/// VEIL_USER_OPEN_SURFACE(hwnd, surface*).
pub fn open_surface(proc: &Arc<crate::sched::process::Process>, hwnd: u64, surface: u64) -> NtStatus {
    let Some(win) = by_hwnd(hwnd) else { return status::INVALID_HANDLE };
    if !out_ok(surface, core::mem::size_of::<SurfaceRef>()) {
        return status::ACCESS_VIOLATION;
    }
    if !may_draw(proc.pid, &win) {
        return status::ACCESS_DENIED;
    }
    let Some((section, mut r)) = win.shared.lock().clone() else { return status::INVALID_HANDLE };
    let out = surface as *mut SurfaceRef;
    r.section = 0;
    if unsafe { out.read_unaligned().serial } != r.serial {
        // SECTION_QUERY | SECTION_MAP_WRITE | SECTION_MAP_READ
        r.section = proc.handles.lock().allocate_ref(crate::nt::objects::KernelObjectRef::Section(section), 7, 0) as u64;
    }
    unsafe { out.write_unaligned(r) };
    status::SUCCESS
}

/// VEIL_USER_LOOK(hwnd, look*): when the window starts or stops drawing its
/// own frame, its pixels stay where they are and the desktop's comes or goes
/// around them.
pub fn set_look(pid: u32, hwnd: u64, look: u64) -> NtStatus {
    let Some(win) = by_hwnd(hwnd).filter(|w| w.pid == pid) else { return status::INVALID_HANDLE };
    if !ptr_ok(look, core::mem::size_of::<WindowLook>()) {
        return status::ACCESS_VIOLATION;
    }
    let new = unsafe { core::ptr::read_unaligned(look as *const WindowLook) };
    let old = core::mem::replace(&mut *win.look.lock(), new);
    if !win.popup && old.style != new.style {
        if let Some(dw) = crate::gui::desktop::DESKTOP_WM.lock().windows.iter_mut().find(|w| w.id == win.vid) {
            // Only what its style has: a message box has just the one to
            // close it, and a window of a fixed size keeps it.
            dw.resizable = new.style & nt_abi::WS_THICKFRAME != 0;
            dw.caps = crate::gui::look::Caps { minimize: new.style & nt_abi::WS_MINIMIZEBOX != 0, maximize: new.style & nt_abi::WS_MAXIMIZEBOX != 0 };
        }
    }
    if win.popup || (old.bare != 0) == (new.bare != 0) {
        return status::SUCCESS;
    }
    if let Some(dw) = crate::gui::desktop::DESKTOP_WM.lock().windows.iter_mut().find(|w| w.id == win.vid) {
        let bare = new.bare != 0;
        let (title_h, border) = frame(false);
        let around = |r: crate::gui::gui_toolkit::Rect| {
            let (x, y) = (border as i32, title_h as i32);
            if bare {
                crate::gui::gui_toolkit::Rect::new(r.x + x, r.y + y, r.w.saturating_sub(2 * border), r.h.saturating_sub(title_h))
            } else {
                crate::gui::gui_toolkit::Rect::new(r.x - x, r.y - y, r.w + 2 * border, r.h + title_h)
            }
        };
        dw.scripted_frame = bare;
        dw.saved_rect = around(dw.saved_rect);
        // A maximized one fills the same room, frame or not.
        if dw.state != crate::gui::desktop::WindowState::Maximized {
            dw.rect = around(dw.rect);
        }
        dw.dirty = true;
        let c = dw.content_rect();
        set_content_rect(win.vid, c.x, c.y, c.w, c.h);
    }
    status::SUCCESS
}

/// VEIL_USER_INFO(hwnd, info*).
pub fn info(hwnd: u64, out: u64) -> NtStatus {
    let Some(win) = by_hwnd(hwnd) else { return status::INVALID_HANDLE };
    if !out_ok(out, core::mem::size_of::<WindowInfo>()) {
        return status::ACCESS_VIOLATION;
    }
    use crate::gui::desktop::WindowState;
    let place = *win.reported.lock();
    let (state, normal, order) = match crate::gui::desktop::DESKTOP_WM.lock().windows.iter().find(|w| w.id == win.vid) {
        Some(w) => {
            let state = match w.state {
                WindowState::Minimized => 1,
                WindowState::Maximized => 2,
                _ => 0,
            };
            // Its content's rectangle, at its own place.
            let (c, n) = (w.content_rect(), w.normal_rect());
            let normal = WindowPlace {
                x: n.x + c.x - w.rect.x,
                y: n.y + c.y - w.rect.y,
                w: n.w.saturating_sub(w.rect.w.saturating_sub(c.w)),
                h: n.h.saturating_sub(w.rect.h.saturating_sub(c.h)),
            };
            (state, normal, w.z_order)
        }
        None => (0, place, 0),
    };
    let i = WindowInfo { look: *win.look.lock(), place, normal, pid: win.pid, tid: win.tid, state, order };
    unsafe { (out as *mut WindowInfo).write_unaligned(i) };
    status::SUCCESS
}

/// VEIL_USER_LAYER(hwnd, flags, alpha, key).
pub fn set_layer(pid: u32, hwnd: u64, flags: u64, alpha: u64, key: u64) -> NtStatus {
    let Some(win) = by_hwnd(hwnd).filter(|w| w.pid == pid) else { return status::INVALID_HANDLE };
    *win.layer.lock() = (flags as u32, alpha as u8, key as u32 & 0xFF_FFFF);
    crate::gui::damage::all();
    status::SUCCESS
}

/// VEIL_USER_SHAPE(hwnd, rects*, count).
pub fn set_shape(pid: u32, hwnd: u64, rects: u64, count: u64) -> NtStatus {
    let Some(win) = by_hwnd(hwnd).filter(|w| w.pid == pid) else { return status::INVALID_HANDLE };
    let n = count as u32 as usize;
    if n > 65536 {
        return status::INVALID_PARAMETER;
    }
    if rects != 0 && n > 0 && !ptr_ok(rects, n * 16) {
        return status::ACCESS_VIOLATION;
    }
    let at = |i: usize| unsafe { core::ptr::read_unaligned((rects as *const [i32; 4]).add(i)) };
    *win.shape.lock() = (rects != 0).then(|| (0..n).map(at).collect());
    if let Some(dw) = crate::gui::desktop::DESKTOP_WM.lock().windows.iter_mut().find(|w| w.id == win.vid) {
        dw.cut = rects != 0;
    }
    crate::gui::damage::all();
    status::SUCCESS
}

/// Whether what's under desktop window `vid` may show through it: it has a
/// shape, or is a layered one with see-through parts (or that can't be told
/// now).
pub fn see_through(vid: u32) -> bool {
    const WS_EX_LAYERED: u32 = 0x0008_0000;
    WINDOWS.try_lock().is_none_or(|ws| ws.iter().any(|w| {
        w.vid == vid && {
            // (Asked with the window manager held: it never waits.)
            let (Some(shape), Some(look), Some(layer)) = (w.shape.try_lock(), w.look.try_lock(), w.layer.try_lock()) else { return true };
            let clear = layer.0 & (nt_abi::LAYER_PIXELS | nt_abi::LAYER_KEY) != 0 || layer.1 < 255;
            shape.is_some() || look.ex_style & WS_EX_LAYERED != 0 && clear
        }
    }))
}

/// Whether desktop window `vid` takes the mouse at (x, y) on the screen: not
/// outside its shape, nor where a layered window can't be seen, nor
/// anywhere in one that asks for that (WS_EX_TRANSPARENT).
pub fn takes_mouse(vid: u32, x: i32, y: i32) -> bool {
    const WS_EX_LAYERED: u32 = 0x0008_0000;
    const WS_EX_TRANSPARENT: u32 = 0x20;
    let Some(win) = WINDOWS.try_lock().and_then(|ws| ws.iter().find(|w| w.vid == vid).cloned()) else { return true };
    let (x, y) = (x - win.content[0].load(Ordering::Relaxed), y - win.content[1].load(Ordering::Relaxed));
    if win.shape.lock().as_ref().is_some_and(|s| !s.iter().any(|r| x >= r[0] && x < r[2] && y >= r[1] && y < r[3])) {
        return false;
    }
    let ex_style = win.look.lock().ex_style;
    if ex_style & WS_EX_LAYERED == 0 {
        return true;
    }
    if ex_style & WS_EX_TRANSPARENT != 0 {
        return false;
    }
    let (flags, _, key) = *win.layer.lock();
    let s = win.surface.lock();
    if x < 0 || y < 0 || x >= s.w as i32 || y >= s.h as i32 {
        return true;
    }
    match s.pixels.get(y as usize * s.w as usize + x as usize) {
        Some(p) => !(flags & nt_abi::LAYER_PIXELS != 0 && p >> 24 == 0 || flags & nt_abi::LAYER_KEY != 0 && p & 0xFF_FFFF == key),
        None => true,
    }
}

/// VEIL_USER_AT(x, y, hwnd*).
pub fn at(x: i32, y: i32, out: u64) -> NtStatus {
    if !out_ok(out, 8) {
        return status::ACCESS_VIOLATION;
    }
    let vid = crate::gui::desktop::DESKTOP_WM.lock().top_at(x, y);
    unsafe { (out as *mut u64).write_unaligned(vid.and_then(by_vid).map_or(0, |w| w.hwnd as u64)) };
    status::SUCCESS
}

/// VEIL_USER_DRAG(hwnd, hit).
pub fn drag(pid: u32, hwnd: u64, hit: u64) -> NtStatus {
    use crate::gui::desktop::WindowHit;
    let Some(win) = by_hwnd(hwnd).filter(|w| w.pid == pid) else { return status::INVALID_HANDLE };
    let mut wm = crate::gui::desktop::DESKTOP_WM.lock();
    let edge = match hit {
        0 => return if wm.dragging_id == Some(win.vid) || wm.resizing_id == Some(win.vid) { status::PENDING } else { status::SUCCESS },
        2 => WindowHit::TitleBar,
        10 => WindowHit::ResizeLeft,
        11 => WindowHit::ResizeRight,
        12 => WindowHit::ResizeTop,
        13 => WindowHit::ResizeTopLeft,
        14 => WindowHit::ResizeTopRight,
        15 => WindowHit::ResizeBottom,
        16 => WindowHit::ResizeBottomLeft,
        17 => WindowHit::ResizeBottomRight,
        _ => return status::INVALID_PARAMETER,
    };
    // From where the button went down: the pointer may have moved on since.
    let ((x, y), released) = {
        let t = TRACK.lock();
        (t.pressed, t.capture.is_none().then_some(t.released))
    };
    if released == Some((x, y)) {
        return status::SUCCESS; // Only a click.
    }
    if edge == WindowHit::TitleBar { wm.start_drag(win.vid, x, y) } else { wm.start_resize(win.vid, edge, x, y) }
    // Let go before the program asked: it goes as far as it was dragged.
    if let Some((x, y)) = released {
        wm.on_mouse_up(x, y);
    }
    drop(wm);
    // The pointer is the desktop's until then: the program hears no
    // release for the press that started it, as on Windows.
    TRACK.lock().capture = None;
    status::SUCCESS
}

/// VEIL_USER_PRESENT(hwnd, pixels*, stride, rect*): copy a rectangle of
/// the program's pixels into the window's surface. Only the caller's own
/// window, or one of a program that started it (`may_draw`).
pub fn present(pid: u32, hwnd: u64, pixels: u64, stride: u64, rect: u64) -> NtStatus {
    let Some(win) = by_hwnd(hwnd) else { return status::INVALID_HANDLE };
    if !may_draw(pid, &win) {
        return status::ACCESS_DENIED;
    }
    if !ptr_ok(rect, 16) {
        return status::ACCESS_VIOLATION;
    }
    let r = unsafe { core::ptr::read_unaligned(rect as *const [i32; 4]) };
    let stride = stride as u32 as usize;
    let mut s = win.surface.lock();
    let x0 = r[0].clamp(0, s.w as i32) as usize;
    let y0 = r[1].clamp(0, s.h as i32) as usize;
    let x1 = (r[0] + r[2]).clamp(0, s.w as i32) as usize;
    let y1 = (r[1] + r[3]).clamp(0, s.h as i32) as usize;
    if x0 >= x1 || y0 >= y1 {
        return status::SUCCESS;
    }
    // The source is the program's whole client-sized buffer.
    let last = (y1 - 1) * stride + x1;
    if stride < x1 || !ptr_ok(pixels, last * 4) {
        return status::ACCESS_VIOLATION;
    }
    let sw = s.w as usize;
    for y in y0..y1 {
        let to = &mut s.pixels[y * sw + x0..y * sw + x1];
        // (As bytes: the program's buffer may be at an odd address.)
        unsafe { core::ptr::copy_nonoverlapping((pixels + (y * stride + x0) as u64 * 4) as *const u8, to.as_mut_ptr() as *mut u8, to.len() * 4) };
    }
    drop(s);
    // Just what was copied is drawn again. Its content is where the desktop
    // last put it; a window moved since is drawn whole (damage::watch).
    let at = [0, 1].map(|i| win.content[i].load(Ordering::Relaxed));
    crate::gui::damage::window_part(win.vid,
        crate::gfx::render2d::IRect::new(at[0] + x0 as i32, at[1] + y0 as i32, (x1 - x0) as i32, (y1 - y0) as i32));
    status::SUCCESS
}

/// VEIL_USER_POST(hwnd, message, wparam, lparam, tid): to a window's thread,
/// or, for hwnd 0 or a window only user32 knows (a child window), to thread
/// `tid` (0: this thread). The message keeps its hwnd.
///
/// Any process may post to any other, as PostMessage and PostThreadMessage
/// may on Windows, except to the program taking a password (sec.input): a
/// posted WM_CLOSE or WM_SYSCOMMAND would have its own user32 close or
/// minimize the window (what destroy_window and show_window refuse), and a
/// WM_CHAR to the password edit would type into it.
pub fn post(pid: u32, hwnd: u64, message: u64, wparam: u64, lparam: u64) -> NtStatus {
    let (tid, to_pid) = match by_hwnd(hwnd).filter(|_| hwnd != 0) {
        Some(w) => (w.tid, Some(w.pid)),
        None => match stack(4).unwrap_or(0) as u32 {
            0 => (current_tid(), None),
            t => (t, None),
        },
    };
    if let Some(owner) = crate::security::secure_input::owner().filter(|&o| o != pid) {
        // By window: its process. By thread: whether it's one of the owner's.
        let to_owner = match to_pid {
            Some(p) => p == owner,
            None => tid != current_tid() && thread_of(owner, tid),
        };
        if to_owner {
            crate::security::secure_input::refused(pid, "posting to the program taking a password");
            return status::ACCESS_DENIED;
        }
    }
    post_to(tid, hwnd, message as u32, wparam, lparam);
    status::SUCCESS
}

/// user32's notice that the desktop moved or resized a window (it asks
/// VEIL_USER_GET_POS where to, and sends the program WM_WINDOWPOSCHANGED,
/// WM_SIZE and WM_MOVE itself).
const VEIL_GEOMETRY: u32 = 0x7FFF_0002;

/// Compare the thread's windows with what the desktop shows and tell user32
/// about changes the user made (dragging, resizing). True: the desktop
/// couldn't be asked just now, so look again soon.
fn report_changes(tid: u32) -> bool {
    let mut again = false;
    let mine: Vec<Arc<UserWindow>> = WINDOWS.lock().iter().filter(|w| w.tid == tid).cloned().collect();
    use crate::gui::desktop::{DESKTOP_WM, STATE_CHANGES};
    for w in mine {
        // Minimized, maximized or brought back by the desktop.
        let changes = STATE_CHANGES.load(Ordering::Acquire);
        let mut told = false;
        if w.state_seen.load(Ordering::Relaxed) != changes {
            if let Some(wm) = DESKTOP_WM.try_lock() {
                w.state_seen.store(changes, Ordering::Relaxed);
                if let Some(st) = wm.windows.iter().find(|d| d.id == w.vid).map(|d| d.state as u32) {
                    told = w.state_told.swap(st, Ordering::Relaxed) != st;
                }
            } else {
                again = true;
            }
        }
        let now = WindowPlace {
            x: w.content[0].load(Ordering::Relaxed),
            y: w.content[1].load(Ordering::Relaxed),
            w: w.content[2].load(Ordering::Relaxed).max(1) as u32,
            h: w.content[3].load(Ordering::Relaxed).max(1) as u32,
        };
        let mut rep = w.reported.lock();
        if (now.x, now.y, now.w, now.h) == (rep.x, rep.y, rep.w, rep.h) {
            drop(rep);
            if told {
                post_to(tid, w.hwnd as u64, VEIL_GEOMETRY, 0, 0);
            }
            continue;
        }
        let sized = (now.w, now.h) != (rep.w, rep.h);
        *rep = now;
        drop(rep);
        if sized {
            w.surface.lock().resize(now.w, now.h);
            crate::gui::damage::window(w.vid);
        }
        post_to(tid, w.hwnd as u64, VEIL_GEOMETRY, 0, 0);
    }
    again
}

/// VEIL_USER_GET_MESSAGE(msg_out*, timeout_ms, flags, hwnd filter, min, max).
pub fn get_message(out: u64, timeout: u64, flags: u64, filter: u64) -> NtStatus {
    // Stack arguments first: the user RSP they're read through changes once
    // this thread waits.
    let (min, max) = (stack(4).unwrap_or(0) as u32, stack(5).unwrap_or(0) as u32);
    if !out_ok(out, core::mem::size_of::<Msg>()) {
        return status::ACCESS_VIOLATION;
    }
    let remove = flags & 1 != 0;
    let timers = flags & 2 == 0;
    let tid = current_tid();
    crate::task::mouse::done_with_move(tid);
    let timeout = timeout as u32;
    let until = if timeout == u32::MAX { None } else { Some(now() + timeout as u64) };
    let wanted = |m: &Msg| (filter == 0 || m.hwnd == filter) && (min == 0 && max == 0 || (m.message >= min && m.message <= max));
    // One it wants, or else when to look again by itself.
    let look = || {
        let again = report_changes(tid);
        with_queue(tid, |q| {
            let t = now();
            // Asking (and waiting) for messages: responding.
            q.fetched = t;
            q.waiting = false;
            // On Windows a key's character is made as its key-down is
            // translated, so a program that asks for characters alone never
            // finds that of a key whose key-down it hasn't taken yet.
            let mut key_waits = false;
            let first = q.messages.iter().position(|m| {
                let typed = matches!(m.message, WM_CHAR | WM_SYSCHAR) && m.lparam & nt_abi::CHAR_TYPED != 0;
                let found = wanted(m) && !(typed && key_waits);
                key_waits |= matches!(m.message, WM_KEYDOWN | WM_SYSKEYDOWN);
                found
            });
            if let Some(i) = first {
                let old = q.messages.iter().skip(i + 1).any(is_mouse);
                return Ok((if remove { q.messages.remove(i).unwrap() } else { q.messages[i] }, old));
            }
            let mut next = again.then_some(t + 1);
            if timers {
                let (x, y) = cursor();
                for timer in q.timers.iter_mut() {
                    let m = Msg { hwnd: timer.hwnd, message: WM_TIMER, wparam: timer.id, lparam: 0, time: t as u32, pt_x: x, pt_y: y, private: 0 };
                    if !wanted(&m) {
                        continue;
                    }
                    if t >= timer.due {
                        if remove {
                            timer.due = t + timer.interval;
                        }
                        return Ok((m, false));
                    }
                    next = Some(next.map_or(timer.due, |n| n.min(timer.due)));
                }
            }
            q.waiting = until.is_none_or(|u| t < u);
            Err(next)
        })
    };
    let keys = message_keys(tid);
    let (mut m, old) = loop {
        let next = match look() {
            Ok(m) => break m,
            Err(next) => next,
        };
        if until.is_some_and(|u| now() >= u) {
            awake(tid);
            return status::TIMEOUT;
        }
        let sleep = match (until, next) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        match futex::wait_any(&keys, || look().ok(), sleep) {
            Ok(m) => break m,
            Err(futex::Waited::Stopped) => return crate::nt::process::STOPPED,
            Err(_) => {}
        }
    };
    if is_mouse(&m) {
        tell_mouse(&mut m, old);
    }
    unsafe { (out as *mut Msg).write_unaligned(m) };
    status::SUCCESS
}

/// WM_MOUSEMOVE to WM_MOUSEHWHEEL.
fn is_mouse(m: &Msg) -> bool {
    (0x200..=0x20E).contains(&m.message)
}

/// VEIL_USER_TIMER(hwnd, id, interval_ms): set or reset a timer, or (interval
/// 0) kill it. A timer for hwnd 0 or a window only user32 knows is this
/// thread's. Only for the caller's own windows: SetTimer on another
/// process's window fails with ERROR_ACCESS_DENIED on Windows, and a timer
/// here would put WM_TIMER in the other program's queue.
pub fn timer(pid: u32, hwnd: u64, id: u64, interval: u64) -> NtStatus {
    let win = by_hwnd(hwnd).filter(|_| hwnd != 0);
    if win.as_ref().is_some_and(|w| w.pid != pid) {
        return status::ACCESS_DENIED;
    }
    let tid = win.map_or_else(current_tid, |w| w.tid);
    let interval = interval as u32 as u64;
    let found = with_queue(tid, |q| {
        let before = q.timers.len();
        q.timers.retain(|t| !(t.hwnd == hwnd && t.id == id));
        if interval != 0 {
            // Windows rounds tiny intervals up to USER_TIMER_MINIMUM (10 ms).
            let interval = interval.max(10);
            q.timers.push(Timer { hwnd, id, interval, due: now() + interval });
        }
        before != q.timers.len()
    });
    if interval != 0 {
        notify(tid); // (It may be asleep until a later one.)
    }
    if interval == 0 && !found { status::INVALID_PARAMETER } else { status::SUCCESS }
}

/// VEIL_CLIP_SET(text*, chars): text a Windows program copied.
pub fn clip_set(pid: u32, text: u64, chars: u64) -> NtStatus {
    let n = (chars as usize).min(1 << 20);
    if !ptr_ok(text, n * 2) {
        return status::ACCESS_VIOLATION;
    }
    let units = unsafe { crate::arch::usercopy::list::<u16>(text, n) };
    let s: String = char::decode_utf16(units).map(|c| c.unwrap_or('\u{FFFD}')).collect();
    crate::gui::clipboard::CLIPBOARD.lock().copy_text(s, pid, false);
    status::SUCCESS
}

/// VEIL_CLIP_GET(buf*, cap, chars_out*, seq_out*): the latest text.
pub fn clip_get(pid: u32, buf: u64, cap: u64, chars_out: u64) -> NtStatus {
    let seq_out = stack(4).unwrap_or(0);
    // Only the length and sequence (no buffer): a look, not a paste.
    let text = if buf == 0 {
        crate::gui::clipboard::CLIPBOARD.lock().peek_text(pid).unwrap_or_default()
    } else {
        crate::gui::clipboard::CLIPBOARD.lock().paste_text(pid).unwrap_or_default()
    };
    let units: Vec<u16> = text.encode_utf16().collect();
    if out_ok(chars_out, 4) {
        unsafe { (chars_out as *mut u32).write_unaligned(units.len() as u32) };
    }
    if out_ok(seq_out, 4) {
        unsafe { (seq_out as *mut u32).write_unaligned(crate::gui::clipboard::SEQUENCE.load(Ordering::Relaxed)) };
    }
    if buf != 0 {
        let n = units.len().min(cap as usize);
        if !out_ok(buf, n * 2) {
            return status::ACCESS_VIOLATION;
        }
        unsafe { crate::arch::usercopy::put_list(buf, &units[..n]) };
    }
    status::SUCCESS
}

/// The process of desktop window `vid`, if it's a Windows program's.
pub fn pid_of_window(vid: u32) -> Option<u32> {
    by_vid(vid).map(|w| w.pid)
}

/// VEIL_USER_QUERY(what, out*).
pub fn query(pid: u32, what: u64, out: u64) -> NtStatus {
    use nt_abi::raw_input as ri;
    if what as u32 & 0xFF == ri::READ {
        return crate::nt::raw_input::read(pid, (what >> 32) as u32, what as u32 & ri::FROM_NOW != 0, out);
    }
    if !out_ok(out, 8) {
        return status::ACCESS_VIOLATION;
    }
    let v: [i32; 2] = match what as u32 {
        0 => [crate::gui::ui::screen_w() as i32, crate::gui::ui::screen_h() as i32],
        1 => {
            let keeps = CLIPPER.load(Ordering::Acquire) == pid;
            let (x, y) = crate::task::mouse::MOUSE_STATE.lock().asked(pid, current_tid(), keeps);
            [x, y]
        }
        // What's typed elsewhere isn't a sandbox's to see.
        w if w & 0xFF == 2 && crate::sched::process::syscall_process().is_some_and(|p| crate::security::token::confined(p)) && in_front() != Some(pid) => [0, 0],
        w if w & 0xFF == 2 => {
            let vk = (w >> 8) & 0xFF;
            // While a password is typed, others see the keys as they were.
            let table = if crate::security::secure_input::may_read_keys(pid) { &KEYS } else { &SHOWN };
            let k = table[vk as usize].load(Ordering::Relaxed);
            // The mouse buttons are keys too.
            let m = crate::task::mouse::MOUSE_STATE.lock();
            let down = match vk {
                1 => m.left_button,
                2 => m.right_button,
                _ => k & 1 != 0,
            };
            [down as i32, (k >> 1 & 1) as i32]
        }
        // The keyboard layout (nt_abi::kbd::query).
        w => {
            use crate::sys::keyboard_layout as kl;
            use nt_abi::kbd::query as q;
            use nt_abi::display_query as dq;
            use nt_abi::colour_query as cq;
            match w & 0xFF {
                dq::COUNT | dq::DISPLAY | dq::WORK => {
                    let ds = crate::gui::desktop::displays();
                    let main = crate::gui::desktop::main_display();
                    let n = (w >> 8) as usize;
                    match (w & 0xFF, ds.get(n)) {
                        (dq::COUNT, _) => [ds.len() as i32, ds.iter().position(|d| d.0 == main.0).unwrap_or(0) as i32],
                        (dq::DISPLAY, Some(d)) => [d.0, ((d.1 as i32 & 0xFFFF) << 16) | (d.2 as i32 & 0xFFFF)],
                        (dq::WORK, Some(d)) => {
                            let (top, bottom) = crate::gui::desktop::work_of(*d);
                            [top, bottom]
                        }
                        _ => [0, 0],
                    }
                }
                cq::TEXT_SIZE => [crate::gui::personal::text_size() as i32, 0],
                cq::HIGH_CONTRAST => {
                    let (on, generation) = crate::gui::gui_toolkit::high_contrast();
                    [on as i32, generation as i32]
                }
                cq::SYS_COLOR => match crate::gui::gui_toolkit::high_contrast_colour((w >> 8) as usize) {
                    Some(c) => [1, c as i32],
                    None => [0, 0],
                },
                cq::LOOK => crate::gui::look::for_programs(w >> 8).map_or([0, 0], |v| [1, v as i32]),
                q::ACTIVE => [kl::active() as i32, kl::list().len() as i32],
                q::LIST => {
                    let list = kl::list();
                    match list.get((w >> 8) as usize) {
                        Some(&i) => [i as i32, list.len() as i32],
                        None => [-1, list.len() as i32],
                    }
                }
                q::MAP_VK => [kl::map_virtual_key(w >> 16, (w >> 8) & 0xFF) as i32, 0],
                q::CHAR => {
                    let on = |bit: u32| w >> 16 & bit != 0;
                    kl::char_of_vk((w >> 24) as usize, w >> 8 & 0xFF, on(q::SHIFT), on(q::ALTGR), on(q::CAPS))
                }
                q::VK_SCAN => [kl::vk_key_scan((w >> 8) as u16) as i32, 0],
                ri::GRAB => [crate::nt::raw_input::grab(pid, w >> 8) as i32, 0],
                _ => return status::INVALID_PARAMETER,
            }
        }
    };
    unsafe { (out as *mut [i32; 2]).write_unaligned(v) };
    status::SUCCESS
}

// -----| keys for consoles |-----

/// A key's virtual-key code, scan code and whether it's extended, for a
/// console's KEY_EVENT records.
pub fn console_key_code(key: pc_keyboard::KeyCode) -> Option<(u16, u16, bool)> {
    let (scan, ext) = physical_scan(key)?;
    layout_vk(key).map(|(vk, _)| (vk as u16, scan as u16, ext))
}

/// KEY_EVENT_RECORD's dwControlKeyState, from the keys held and toggled now.
pub fn control_key_state(extended: bool) -> u32 {
    let toggled = |vk: usize| KEYS[vk].load(Ordering::Relaxed) & 2 != 0;
    let mut s = 0;
    if key_down(0xA5) { s |= 0x01; } // RIGHT_ALT_PRESSED
    if key_down(0xA4) { s |= 0x02; } // LEFT_ALT_PRESSED
    if key_down(0xA3) { s |= 0x04; } // RIGHT_CTRL_PRESSED
    if key_down(0xA2) { s |= 0x08; } // LEFT_CTRL_PRESSED
    if key_down(VK_SHIFT) { s |= 0x10; } // SHIFT_PRESSED
    if toggled(0x90) { s |= 0x20; } // NUMLOCK_ON
    if toggled(0x91) { s |= 0x40; } // SCROLLLOCK_ON
    if toggled(0x14) { s |= 0x80; } // CAPSLOCK_ON
    if extended { s |= 0x100; } // ENHANCED_KEY
    s
}

// -----| ending an app whose window the user closed |-----
//
// Clicking the close button sends WM_CLOSE. A well-behaved app destroys its
// window, leaves its message loop and exits. Some never exit (gui_test.exe
// spins in `jmp $` after its loop): on Windows they linger invisibly until
// Task Manager ends them. VEILOS ends such a process itself, like an automatic
// "End task", once it has gone CLOSE_GRACE_MS with no windows left. An app
// that keeps its window (it asked to save, or hid itself) is left alone.

const CLOSE_GRACE_MS: u64 = 3000;

/// (pid, deadline) of the app the user last closed.
static CLOSE_WATCH: Mutex<Option<(u32, u64)>> = Mutex::new(None);

/// The user closed one of `pid`'s windows.
pub fn watch_close(pid: u32) {
    let now = crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed);
    *CLOSE_WATCH.lock() = Some((pid, now + CLOSE_GRACE_MS));
}

/// Call often (the GUI loop does): end the watched app if it outlived its
/// windows by CLOSE_GRACE_MS.
pub fn check_close_watch() {
    let Some((pid, deadline)) = *CLOSE_WATCH.lock() else { return };
    let now = crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed);
    if now < deadline {
        return;
    }
    *CLOSE_WATCH.lock() = None;
    let Some(proc) = crate::sched::process::PROCESSOR.lock().find(pid) else { return };
    if proc.exit_code.lock().is_some() {
        return; // already exiting
    }
    if has_windows(pid) {
        return; // it kept a window open: its choice
    }
    crate::serial_println!("[WIN32] pid {} still running {} ms after its last window closed: ending it", pid, CLOSE_GRACE_MS);
    proc.terminate(0);
    crate::exec::loader::request_kill(pid);
}
