// -----| Asking before a program goes online |-----
//
// The first time a program reaches past this PC, the user is asked whether it
// may, and the answer is kept: per user, by the program's path, in
// /etc/online.txt (which programs can't change). Settings, Apps, shows the
// answers and changes them.
//
// Who is asked about what:
//
//   * What goes out: connecting, sending a datagram, looking up a name.
//     Listening is the firewall's (denied unless a rule allows it).
//   * The firewall's own rules (FIREWALL, /etc/firewall.txt), an
//     administrator's, come first: a program one of them speaks of isn't
//     asked about.
//   * A program in Performance Mode isn't checked, as with the firewall.
//   * The signed-in user's programs. With nobody signed in there's nobody to
//     ask, and a program goes as it did before there was a question.
//
// While the question is up the program is held, not refused, so that it finds
// nothing wrong once it's allowed: a call that waits, waits (`Question::wait`);
// a connection that isn't waited for goes on being made (nt/socket.rs, `ask`
// in a socket's state) and starts when the answer comes; a datagram nobody
// waits for is lost, as on a network.
//
// The question is the shell's (SHELL.VSH: `on_event ask_online`, answered with
// online_answer()); a shell without one, or none, has gui/online_dialog.rs.
// Programs can't answer it: they have no way to press a key or a button.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use spin::Mutex;

use crate::nt::socket::SocketObj;
use crate::sched::futex;
use crate::sched::process::Process;

const PATH: &str = "/etc/online.txt";
/// An answer this soon after its question came up was a click meant for what
/// was there before it.
const TOO_SOON_MS: u64 = 400;

// -----| the answers |-----

#[derive(Clone, Debug, PartialEq, Eq)]
struct Choice {
    uid: u32,
    path: String,
    allow: bool,
}

struct Book {
    choices: Vec<Choice>,
    /// Users who aren't asked: what they haven't blocked may go.
    unasked: BTreeSet<u32>,
    questions: Vec<Arc<Question>>,
}

static BOOK: Mutex<Book> = Mutex::new(Book { choices: Vec::new(), unasked: BTreeSet::new(), questions: Vec::new() });
/// Goes up with every change: what a process remembers (`Process::online`) is
/// from another one, and looked up again.
static GENERATION: AtomicU64 = AtomicU64::new(1);
/// The file is behind.
static UNSAVED: AtomicBool = AtomicBool::new(false);
/// Sockets whose question was answered (`tick`).
static ANSWERED: Mutex<Vec<Weak<SocketObj>>> = Mutex::new(Vec::new());
/// Lines for the security log (`tick`): the user, what.
static TO_LOG: Mutex<Vec<(u32, String)>> = Mutex::new(Vec::new());

/// The answers in the file's text: "allow UID PATH", "block UID PATH",
/// "unasked UID".
fn parse(text: &str) -> (Vec<Choice>, BTreeSet<u32>) {
    let (mut choices, mut unasked) = (Vec::<Choice>::new(), BTreeSet::new());
    for line in text.lines() {
        let mut words = line.trim_end_matches('\r').splitn(3, ' ');
        let (what, uid) = (words.next().unwrap_or(""), words.next().and_then(|u| u.parse().ok()));
        let Some(uid) = uid else { continue };
        match (what, words.next()) {
            ("allow" | "block", Some(path)) if path.starts_with('/') => {
                choices.retain(|c| !(c.uid == uid && c.path.eq_ignore_ascii_case(path)));
                choices.push(Choice { uid, path: String::from(path), allow: what == "allow" });
            }
            ("unasked", None) => {
                unasked.insert(uid);
            }
            _ => {}
        }
    }
    (choices, unasked)
}

fn to_text(book: &Book) -> String {
    let mut t = String::from(
        "# Which programs may go online: allow or block, the user, the program.\n\
         # Settings, Apps changes it. \"unasked\": that user isn't asked.\n");
    // The guest's aren't kept.
    let kept = |uid: u32| uid != crate::security::users::GUEST_UID;
    for uid in book.unasked.iter().filter(|u| kept(**u)) {
        t.push_str(&format!("unasked {}\n", uid));
    }
    for c in book.choices.iter().filter(|c| kept(c.uid)) {
        t.push_str(&format!("{} {} {}\n", if c.allow { "allow" } else { "block" }, c.uid, c.path));
    }
    t
}

/// As VEILOS starts, before any program.
pub fn init() {
    let text = crate::fs::vfs::VFS.read_file(PATH).unwrap_or_default();
    let (choices, unasked) = parse(&String::from_utf8_lossy(&text));
    if !choices.is_empty() {
        crate::serial_println!("[ONLINE] {} program(s) answered for", choices.len());
    }
    let mut b = BOOK.lock();
    b.choices = choices;
    b.unasked = unasked;
}

fn changed() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
    UNSAVED.store(true, Ordering::Release);
}

// -----| a question |-----

const WAITING: u8 = 0;
const ALLOWED: u8 = 1;
const BLOCKED: u8 = 2;

pub struct Question {
    id: u32,
    uid: u32,
    path: String,
    name: String,
    /// What it first wanted to reach, in words.
    place: String,
    answer: AtomicU8,
    /// The processes it's about, and their connections that wait for it.
    pids: Mutex<Vec<u32>>,
    sockets: Mutex<Vec<Weak<SocketObj>>>,
}

impl Question {
    /// May it? None: not answered yet.
    pub fn answer(&self) -> Option<bool> {
        match self.answer.load(Ordering::Acquire) {
            WAITING => None,
            a => Some(a == ALLOWED),
        }
    }

    /// Wait for the answer, until `until` (TICKS; None: however long). None:
    /// that came first, or the thread is ending. No lock held.
    pub fn wait(&self, until: Option<u64>) -> Option<bool> {
        let _ = futex::wait(crate::nt::io::key_of(&self.answer), || Some(self.answer().is_none()), until);
        self.answer()
    }

    /// `s` goes on when the answer comes (sockio::answered). If it's here
    /// already, that is the caller's to see.
    pub fn tell(&self, s: Weak<SocketObj>) {
        self.sockets.lock().push(s);
    }
}

pub enum Say {
    Yes,
    No,
    /// The user is being asked.
    Asked(Arc<Question>),
    /// The user would be asked, but the caller didn't want that yet.
    NotAsked,
}

/// Is `proc` known to be allowed? Costs nothing: asked for every datagram.
pub fn known(proc: &Process) -> bool {
    proc.online.load(Ordering::Acquire) == GENERATION.load(Ordering::Acquire) << 2 | ALLOWED as u64
}

/// May `proc` go online? If its user hasn't said, they're asked, and told of
/// `place()` (None: they aren't asked now). No lock held.
pub fn ask(proc: &Process, place: Option<&dyn Fn() -> String>) -> Say {
    // Read before the answers are: an answer that comes between makes what's
    // remembered an old one.
    let generation = GENERATION.load(Ordering::Acquire);
    let remember = |a: u8| proc.online.store(generation << 2 | a as u64, Ordering::Release);
    let seen = proc.online.load(Ordering::Acquire);
    if seen >> 2 == generation {
        match (seen & 3) as u8 {
            ALLOWED => return Say::Yes,
            BLOCKED => return refuse(proc),
            _ => {}
        }
    }
    let uid = proc.uid.load(Ordering::Relaxed);
    let path = path_of(proc);
    let same = |u: u32, p: &str| u == uid && p.eq_ignore_ascii_case(&path);
    {
        let b = BOOK.lock();
        if let Some(c) = b.choices.iter().find(|c| same(c.uid, &c.path)) {
            let allow = c.allow;
            drop(b);
            remember(if allow { ALLOWED } else { BLOCKED });
            return if allow { Say::Yes } else { refuse(proc) };
        }
        if b.unasked.contains(&uid) {
            remember(ALLOWED);
            return Say::Yes;
        }
        if let Some(q) = b.questions.iter().find(|q| same(q.uid, &q.path)) {
            let mut pids = q.pids.lock();
            if !pids.contains(&proc.pid) {
                pids.push(proc.pid);
            }
            return Say::Asked(q.clone());
        }
    }
    // Nobody to ask (not remembered: someone may sign in).
    let signed_in = crate::security::users::SESSION.lock().logged_in;
    if !signed_in || crate::security::access::session_uid() != uid {
        return Say::Yes;
    }
    let Some(place) = place else { return Say::NotAsked };
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let q = Arc::new(Question {
        id: NEXT.fetch_add(1, Ordering::Relaxed),
        uid,
        name: name_of(&path),
        place: place(),
        path: path.clone(),
        answer: AtomicU8::new(WAITING),
        pids: Mutex::new(alloc::vec![proc.pid]),
        sockets: Mutex::new(Vec::new()),
    });
    let mut b = BOOK.lock();
    // Another thread asked, or it was answered, meanwhile.
    if GENERATION.load(Ordering::Acquire) != generation || b.questions.iter().any(|q| same(q.uid, &q.path)) {
        drop(b);
        return ask(proc, Some(place));
    }
    b.questions.push(q.clone());
    drop(b);
    crate::serial_println!("[ONLINE] pid {} ({}): asking the user", proc.pid, path);
    crate::gui::pace::stir();
    Say::Asked(q)
}

/// It's blocked: said once for each process, unless its user just said so.
fn refuse(proc: &Process) -> Say {
    if told(proc.pid) {
        let name = name_of(&path_of(proc));
        crate::serial_println!("[ONLINE] pid {} ({}): blocked", proc.pid, name);
        crate::security::mode::audit(proc.pid, "blocked from going online");
        crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Info, "Blocked",
            &format!("{} isn't allowed online. You can change that in Settings, Apps", name));
    }
    Say::No
}

/// True the first time for `pid`.
fn told(pid: u32) -> bool {
    static TOLD: Mutex<BTreeSet<u32>> = Mutex::new(BTreeSet::new());
    let mut t = TOLD.lock();
    if t.len() > 1024 {
        t.clear();
    }
    t.insert(pid)
}

/// Where the program is: what an answer is about.
fn path_of(proc: &Process) -> String {
    let path = proc.linker.lock().as_ref().and_then(|l| l.exe_path());
    // (A line of the file each.)
    crate::fs::vfs::clean_path(&path.unwrap_or_else(|| format!("/{}", proc.name))).replace(|c: char| c.is_control(), "?")
}

/// What people call the program at `path`: its file's description ("Brave
/// Browser"), as Windows' own questions have it, or the file's name.
pub fn name_of(path: &str) -> String {
    static NAMES: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
    if let Some(n) = NAMES.lock().get(path) {
        return n.clone();
    }
    let name = crate::gui::thumbs::open_program(path)
        .and_then(|f| crate::gfx::icon::description(&f))
        .unwrap_or_else(|| String::from(path.rsplit('/').next().unwrap_or(path)));
    let mut names = NAMES.lock();
    if names.len() > 256 {
        names.clear();
    }
    names.insert(String::from(path), name.clone());
    name
}

/// An address in words, for the question.
pub fn place_of(ip: [u8; 4]) -> String {
    let near = matches!(ip, [10, ..] | [192, 168, ..] | [169, 254, ..] | [224..=255, ..] | [172, 16..=31, ..]);
    if near { String::from("devices on your network") } else { format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]) }
}

// -----| answering |-----

/// `uid` says program `path` may go online or not, or (None) is to be asked
/// the next time.
fn decide(uid: u32, path: &str, allow: Option<bool>) {
    let mut b = BOOK.lock();
    b.choices.retain(|c| !(c.uid == uid && c.path.eq_ignore_ascii_case(path)));
    if let Some(allow) = allow {
        b.choices.push(Choice { uid, path: String::from(path), allow });
        let mut i = 0;
        while i < b.questions.len() {
            let q = &b.questions[i];
            if q.uid == uid && q.path.eq_ignore_ascii_case(path) {
                let q = b.questions.remove(i);
                finish(&q, allow);
            } else {
                i += 1;
            }
        }
    }
    changed();
    drop(b);
    let what = match allow { Some(true) => "allowed online", Some(false) => "blocked from going online", None => "to be asked about again" };
    TO_LOG.lock().push((uid, format!("{} {}", path, what)));
}

/// What waits for `q` goes on.
fn finish(q: &Question, allow: bool) {
    if !allow {
        for &pid in q.pids.lock().iter() {
            told(pid);
        }
    }
    q.answer.store(if allow { ALLOWED } else { BLOCKED }, Ordering::Release);
    futex::wake(crate::nt::io::key_of(&q.answer), u32::MAX);
    ANSWERED.lock().extend(core::mem::take(&mut *q.sockets.lock()));
}

/// The question on the screen was answered.
pub fn answer(id: u32, allow: bool) {
    let Some(v) = current().filter(|v| v.id == id) else { return };
    if crate::arch::time::now_ms().saturating_sub(SHOWN_MS.load(Ordering::Relaxed)) < TOO_SOON_MS {
        return;
    }
    decide(v.uid, &v.path, Some(allow));
}

/// `answer` from where no lock may be taken (a press): done by `tick`.
pub fn answer_soon(id: u32, allow: bool) {
    PRESSED.store((id as u64) << 1 | allow as u64, Ordering::Release);
}
static PRESSED: AtomicU64 = AtomicU64::new(0);

/// The account is gone, or the guest's session over: so are its answers.
pub fn forget_user(uid: u32) {
    let mut b = BOOK.lock();
    let before = b.choices.len();
    b.choices.retain(|c| c.uid != uid);
    if b.unasked.remove(&uid) | (b.choices.len() != before) {
        changed();
    }
}

// -----| what's on the screen |-----

#[derive(Clone, PartialEq, Eq)]
pub struct View {
    pub id: u32,
    uid: u32,
    pub name: String,
    pub path: String,
    pub place: String,
    /// Questions after this one.
    pub more: usize,
}

static CURRENT: Mutex<Option<View>> = Mutex::new(None);
static SHOWN_MS: AtomicU64 = AtomicU64::new(0);
/// Changes with what `current` says.
pub static VIEWS: AtomicU32 = AtomicU32::new(0);

/// The question to show, if there is one.
pub fn current() -> Option<View> {
    CURRENT.lock().clone()
}

/// Every pass of the desktop's loop, with no lock held.
pub fn tick(ms: u64) {
    let pressed = PRESSED.swap(0, Ordering::AcqRel);
    if pressed != 0 {
        answer((pressed >> 1) as u32, pressed & 1 != 0);
    }
    let ready = core::mem::take(&mut *ANSWERED.lock());
    for s in ready.iter().filter_map(|s| s.upgrade()) {
        crate::nt::sockio::answered(s);
    }
    let lines = core::mem::take(&mut *TO_LOG.lock());
    for (uid, line) in lines {
        crate::serial_println!("[ONLINE] {}", line);
        crate::security::access::seclog_as(uid, &line);
    }
    if UNSAVED.swap(false, Ordering::AcqRel) {
        let text = to_text(&BOOK.lock());
        let _ = crate::fs::vfs::VFS.create_dir("/etc");
        if crate::fs::vfs::VFS.write_file(PATH, text.as_bytes()).is_err() {
            crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Going online",
                "Your choice counts for now, but couldn't be saved");
        }
    }
    show(ms);
}

fn show(ms: u64) {
    // A question whose programs have all ended is over.
    let asked = BOOK.lock().questions.clone();
    if !asked.is_empty() {
        let alive = |pid: u32| crate::sched::process::PROCESSOR.lock().find(pid).is_some_and(|p| p.is_alive());
        let over: Vec<(u32, usize)> = asked.iter().filter_map(|q| {
            let pids = q.pids.lock().clone();
            (!pids.iter().any(|&p| alive(p))).then_some((q.id, pids.len()))
        }).collect();
        if !over.is_empty() {
            // (Unless another of its processes has asked since.)
            BOOK.lock().questions.retain(|q| !over.contains(&(q.id, q.pids.lock().len())) || {
                finish(q, false);
                false
            });
        }
    }
    let mut now = None;
    if !asked.is_empty() {
        let here = {
            let s = crate::security::users::SESSION.lock();
            s.logged_in && !s.locked
        };
        let uid = crate::security::access::session_uid();
        let b = BOOK.lock();
        let mut mine = b.questions.iter().filter(|q| here && q.uid == uid);
        now = mine.next().map(|q| View {
            id: q.id, uid, name: q.name.clone(), path: q.path.clone(), place: q.place.clone(), more: 0,
        });
        let more = mine.count();
        if let Some(v) = &mut now {
            v.more = more;
        }
    }
    let mut c = CURRENT.lock();
    if *c != now {
        if c.as_ref().map(|v| v.id) != now.as_ref().map(|v| v.id) {
            SHOWN_MS.store(ms, Ordering::Relaxed);
        }
        *c = now;
        VIEWS.fetch_add(1, Ordering::Release);
    }
}

// -----| for Settings |-----

pub struct Known {
    pub name: String,
    pub path: String,
    /// None: being asked about now.
    pub allow: Option<bool>,
}

/// The signed-in user's programs, those being asked about first, then by name.
pub fn programs() -> Vec<Known> {
    let uid = crate::security::access::session_uid();
    let list: Vec<(String, Option<bool>)> = {
        let b = BOOK.lock();
        b.questions.iter().filter(|q| q.uid == uid).map(|q| (q.path.clone(), None))
            .chain(b.choices.iter().filter(|c| c.uid == uid).map(|c| (c.path.clone(), Some(c.allow)))).collect()
    };
    let mut list: Vec<Known> = list.into_iter().map(|(path, allow)| Known { name: name_of(&path), path, allow }).collect();
    list.sort_by_key(|k| (k.allow.is_some(), k.name.to_lowercase(), k.path.to_string()));
    list
}

/// Is the signed-in user asked?
pub fn asks() -> bool {
    let uid = crate::security::access::session_uid();
    !BOOK.lock().unasked.contains(&uid)
}

/// The signed-in user turns the question on or off. Off, what waits for an
/// answer may go, and isn't remembered.
pub fn set_asks(on: bool) {
    let uid = crate::security::access::session_uid();
    let mut b = BOOK.lock();
    if on {
        b.unasked.remove(&uid);
    } else {
        b.unasked.insert(uid);
        b.questions.retain(|q| q.uid != uid || {
            finish(q, true);
            false
        });
    }
    changed();
    drop(b);
    TO_LOG.lock().push((uid, String::from(if on { "asks before programs go online" } else { "stopped asking before programs go online" })));
}

/// The signed-in user's answer for a program (None: ask again).
pub fn set(path: &str, allow: Option<bool>) {
    decide(crate::security::access::session_uid(), path, allow);
}
