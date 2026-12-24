// =============================================================================
// VEILOS: watching folders (WIN32_DESIGN.md, I/O)
// =============================================================================
//
// NtNotifyChangeDirectoryFile. A folder's handle starts watching with its
// first such call, which also says what for; from then on changes are kept for
// it until the next call takes them, so none is missed in between. If more
// comes than the first call's buffer would hold, all of it is dropped and
// the program told to look for itself (STATUS_NOTIFY_ENUM_DIR), as on
// Windows.
//
// The changes come from the VFS and the open files (`changed`, `renamed`), so
// they're seen whoever makes them: another program, the desktop, a native app.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};
use nt_abi::{status, NtStatus};
use spin::Mutex;

use crate::nt::io::{Ended, Request, Waiting};
use crate::security::access::{may_list, Actor};

// What happened (FILE_ACTION_*).
pub const ADDED: u32 = 1;
pub const REMOVED: u32 = 2;
pub const MODIFIED: u32 = 3;
const RENAMED_FROM: u32 = 4;
const RENAMED_TO: u32 = 5;

// What to look for (FILE_NOTIFY_CHANGE_*).
const FILE_NAME: u32 = 0x01;
const DIR_NAME: u32 = 0x02;
pub const SIZE: u32 = 0x08;
pub const LAST_WRITE: u32 = 0x10;
const ALL: u32 = 0xFFF;

struct State {
    events: VecDeque<(u32, String)>,
    /// What they take in a program's buffer.
    bytes: usize,
    /// More came than there was room for.
    lost: bool,
    /// The folder is gone.
    gone: bool,
    /// Requests for changes: each with its buffer and that one's size.
    waiting: VecDeque<(Arc<Request>, u64, usize)>,
}

pub struct Watch {
    /// The folder's VFS path (its file object's: it follows a rename).
    dir: Arc<Mutex<String>>,
    /// Whose program it is. What's in a folder they may not open isn't told.
    who: Actor,
    tree: bool,
    filter: u32,
    room: usize,
    state: Mutex<State>,
}

static WATCHES: Mutex<Vec<Weak<Watch>>> = Mutex::new(Vec::new());
/// How many there are, so changes nobody watches for cost nothing.
static COUNT: AtomicUsize = AtomicUsize::new(0);

/// A FILE_NOTIFY_INFORMATION with this name.
fn size_of(name: &str) -> usize {
    (12 + name.encode_utf16().count() * 2 + 3) & !3
}

/// Several, one after another.
fn encode(events: &VecDeque<(u32, String)>) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, (action, name)) in events.iter().enumerate() {
        let next = if i + 1 == events.len() { 0 } else { size_of(name) as u32 };
        let units: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        out.extend_from_slice(&next.to_le_bytes());
        out.extend_from_slice(&action.to_le_bytes());
        out.extend_from_slice(&(units.len() as u32).to_le_bytes());
        out.extend_from_slice(&units);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}

impl State {
    fn take(&mut self, buffer: u64, len: usize) -> Option<(NtStatus, u64, Option<(u64, Vec<u8>)>)> {
        if self.gone {
            return Some((status::DELETE_PENDING, 0, None));
        }
        if self.events.is_empty() && !self.lost {
            return None;
        }
        let lost = core::mem::take(&mut self.lost) || self.bytes > len;
        let events = core::mem::take(&mut self.events);
        self.bytes = 0;
        if lost {
            return Some((status::NOTIFY_ENUM_DIR, 0, None));
        }
        let data = encode(&events);
        Some((status::SUCCESS, data.len() as u64, Some((buffer, data))))
    }

    /// Give what there is to the first request that still wants it.
    fn hand_over(&mut self) -> Option<Ended> {
        while self.gone || self.lost || !self.events.is_empty() {
            let (request, buffer, len) = self.waiting.pop_front()?;
            if request.claim() {
                let (status, information, data) = self.take(buffer, len)?;
                return Some(Ended { request, status, information, data });
            }
        }
        None
    }
}

impl Watch {
    pub fn new(dir: Arc<Mutex<String>>, who: Actor, tree: bool, filter: u32, room: usize) -> Result<Arc<Self>, NtStatus> {
        if filter == 0 || filter & !ALL != 0 {
            return Err(status::INVALID_PARAMETER);
        }
        let state = State { events: VecDeque::new(), bytes: 0, lost: false, gone: false, waiting: VecDeque::new() };
        let w = Arc::new(Watch { dir, who, tree, filter, room, state: Mutex::new(state) });
        let mut all = WATCHES.lock();
        all.push(Arc::downgrade(&w));
        COUNT.store(all.len(), Ordering::Release);
        Ok(w)
    }

    /// Changes for `request`: Some if there are any already (it has been
    /// claimed), else it waits for them.
    pub fn next(&self, request: &Arc<Request>, buffer: u64, len: usize) -> Option<(NtStatus, u64, Option<Vec<u8>>)> {
        let mut s = self.state.lock();
        // Older requests come first.
        if s.waiting.is_empty() && (s.gone || s.lost || !s.events.is_empty()) {
            if !request.claim() {
                return None; // (Cancelled already, which has ended it.)
            }
            return s.take(buffer, len).map(|(st, n, data)| (st, n, data.map(|d| d.1)));
        }
        s.waiting.push_back((request.clone(), buffer, len));
        None
    }

    /// Its last handle has closed.
    pub fn closed(&self) {
        let waiting = core::mem::take(&mut self.state.lock().waiting);
        for (request, _, _) in waiting {
            if request.claim() {
                request.finish(status::NOTIFY_CLEANUP, 0, None);
            }
        }
    }

    /// `path` as named from the folder, if it's in there and looked at.
    fn name_of(&self, path: &str) -> Option<String> {
        let dir = self.dir.lock().clone();
        let dir = dir.trim_end_matches('/');
        let head = path.get(..dir.len())?;
        let name = path[dir.len()..].strip_prefix('/')?;
        if !head.eq_ignore_ascii_case(dir) || name.is_empty() || !self.tree && name.contains('/') {
            return None;
        }
        // Whoever may list the folder it's in may know its name.
        let folder = &path[..path.len() - name.rsplit('/').next().map_or(0, str::len)];
        if !may_list(self.who, folder) {
            return None;
        }
        Some(name.replace('/', "\\"))
    }

    /// Changes that belong together (a rename's two names), so one request
    /// gets them all.
    fn add(&self, events: impl Iterator<Item = (u32, String)>) {
        let mut s = self.state.lock();
        for (action, name) in events {
            // A program writing a file in pieces has changed it once.
            if s.lost || action == MODIFIED && s.events.back().is_some_and(|e| e.0 == MODIFIED && e.1 == name) {
                continue;
            }
            s.bytes += size_of(&name);
            s.events.push_back((action, name));
        }
        if s.bytes > self.room {
            s.events.clear();
            s.bytes = 0;
            s.lost = true;
        }
        let ended = s.hand_over();
        drop(s);
        crate::nt::io::finish_all(ended.into_iter().collect());
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let mut all = WATCHES.lock();
        all.retain(|w| w.strong_count() != 0);
        COUNT.store(all.len(), Ordering::Release);
    }
}

impl Waiting for Watch {
    fn forget(&self, request: &Arc<Request>) {
        self.state.lock().waiting.retain(|w| !Arc::ptr_eq(&w.0, request));
    }
}

pub fn any() -> bool {
    COUNT.load(Ordering::Acquire) != 0
}

fn watches() -> Vec<Arc<Watch>> {
    WATCHES.lock().iter().filter_map(Weak::upgrade).collect()
}

fn kind(is_dir: bool) -> u32 {
    if is_dir { DIR_NAME } else { FILE_NAME }
}

fn tell(action: u32, path: &str, what: u32) {
    for w in watches() {
        if w.filter & what != 0 {
            if let Some(name) = w.name_of(path) {
                w.add(core::iter::once((action, name)));
            }
        }
    }
}

/// VFS path `path` was made (ADDED) or deleted (REMOVED).
pub fn named(action: u32, path: &str, is_dir: bool) {
    if !any() {
        return;
    }
    tell(action, path, kind(is_dir));
    if action == REMOVED && is_dir {
        for w in watches() {
            if w.dir.lock().trim_end_matches('/').eq_ignore_ascii_case(path.trim_end_matches('/')) {
                let mut ended = Vec::new();
                let mut s = w.state.lock();
                s.gone = true;
                ended.extend(core::iter::from_fn(|| s.hand_over()));
                drop(s);
                crate::nt::io::finish_all(ended);
            }
        }
    }
}

/// The file at `path` was written to: `what` of it changed (SIZE, LAST_WRITE).
pub fn modified(path: &str, what: u32) {
    if any() {
        tell(MODIFIED, path, what);
    }
}

/// `from` is `to` now. In one folder that's a rename; between two, it left one
/// and came into the other.
pub fn renamed(from: &str, to: &str, is_dir: bool) {
    if !any() {
        return;
    }
    let folder = |p: &str| p.rsplit_once('/').map_or(String::new(), |(d, _)| d.to_ascii_lowercase());
    let same = folder(from) == folder(to);
    for w in watches() {
        if w.filter & kind(is_dir) == 0 {
            continue;
        }
        let steps = [(if same { RENAMED_FROM } else { REMOVED }, from), (if same { RENAMED_TO } else { ADDED }, to)];
        w.add(steps.into_iter().filter_map(|(action, path)| Some((action, w.name_of(path)?))));
    }
}
