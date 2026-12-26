// =============================================================================
// VEILOS: pipes, named and anonymous (WIN32_DESIGN.md, I/O)
// =============================================================================
//
// Windows' named pipe file system: an anonymous pipe is one with no name,
// whose server end reads and whose client end writes.
//
// An instance is a server end and, once connected, a client end, with a queue
// each way. A queue holds what has been written, write by write: a pipe made
// for messages keeps them apart, and an end in message mode reads one at a
// time. A write is finished as soon as what's unread before and in it fits
// the queue's quota; until then it waits, and so does a read of an empty
// queue. Requests that wait are nt/io.rs's, which tells their owners the end.
//
// States (as Windows names them): listening (no client yet), connected,
// disconnected (by the server: what was unread is gone, and the client's end
// is useless), closing (one end closed: the other reads what's left).

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use nt_abi::{file as nf, pipe as np, status, NtStatus};
use spin::Mutex;

use crate::nt::file::{out_ok, ptr_ok};
use crate::nt::io::{finish_all, key_of, Ended, FileIo, Request, Waiting};
use crate::nt::objects::KernelObjectRef;
use crate::sched::futex::{self, Waited};
use crate::sched::process::Process;

const SERVER: usize = 0;
const CLIENT: usize = 1;

/// The least and the most a queue takes before writes wait.
const QUOTA_MIN: usize = 4096;
const QUOTA_MAX: usize = 16 << 20;

// -----| one direction |-----

struct Chunk {
    /// Empty once it has been read whole.
    data: Vec<u8>,
    len: usize,
    /// How much of it has been read.
    at: usize,
    /// The write that waits for it to fit.
    writer: Option<Arc<Request>>,
}

impl Chunk {
    fn new(data: Vec<u8>, writer: Option<Arc<Request>>) -> Self {
        Chunk { len: data.len(), data, at: 0, writer }
    }

    fn left(&self) -> usize {
        self.len - self.at
    }
}

struct Reader {
    request: Arc<Request>,
    buffer: u64,
    length: usize,
    whole: bool,
}

struct Queue {
    chunks: VecDeque<Chunk>,
    bytes: usize,
    quota: usize,
    readers: VecDeque<Reader>,
    /// FlushFileBuffers: waiting for everything to be read.
    flushers: Vec<Arc<Request>>,
}

fn ended(request: Arc<Request>, status: NtStatus, information: u64) -> Ended {
    Ended { request, status, information, data: None }
}

impl Queue {
    fn new(quota: usize) -> Self {
        Queue { chunks: VecDeque::new(), bytes: 0, quota: quota.clamp(QUOTA_MIN, QUOTA_MAX), readers: VecDeque::new(), flushers: Vec::new() }
    }

    /// Up to `length` bytes: of one message (`whole`; BUFFER_OVERFLOW if it
    /// had more), or of all there is. Writes whose bytes are gone go to `out`.
    fn take(&mut self, length: usize, whole: bool, out: &mut Vec<Ended>) -> (NtStatus, Vec<u8>) {
        let mut data = Vec::new();
        while let Some(c) = self.chunks.front_mut() {
            let n = c.left().min(length - data.len());
            if data.is_empty() && c.at == 0 && n == c.len {
                data = core::mem::take(&mut c.data); // the usual case: no copy
            } else {
                data.extend_from_slice(&c.data[c.at..c.at + n]);
            }
            c.at += n;
            self.bytes -= n;
            if c.left() > 0 {
                return (if whole { status::BUFFER_OVERFLOW } else { status::SUCCESS }, data);
            }
            let c = self.chunks.pop_front().unwrap();
            if let Some(w) = c.writer.filter(|w| w.claim()) {
                out.push(ended(w, status::SUCCESS, c.len as u64));
            }
            if whole || (length > 0 && data.len() == length) {
                break;
            }
        }
        (status::SUCCESS, data)
    }

    /// Give waiting reads what there is, and end the writes and flushes that
    /// need wait no longer.
    fn settle(&mut self, out: &mut Vec<Ended>) {
        while !self.chunks.is_empty() {
            let Some(r) = self.readers.pop_front() else { break };
            if !r.request.claim() {
                continue;
            }
            let (st, data) = self.take(r.length, r.whole, out);
            let n = data.len() as u64;
            out.push(Ended { request: r.request, status: st, information: n, data: Some((r.buffer, data)) });
        }
        let mut before = 0;
        for c in self.chunks.iter_mut() {
            before += c.left();
            if before > self.quota {
                break;
            }
            if let Some(w) = c.writer.take().filter(|w| w.claim()) {
                out.push(ended(w, status::SUCCESS, c.len as u64));
            }
        }
        if self.chunks.is_empty() {
            for f in self.flushers.drain(..).filter(|f| f.claim()) {
                out.push(ended(f, status::SUCCESS, 0));
            }
        }
    }

    /// Nobody will read it any more: what's there goes, and every write and
    /// flush that waits ends with `st`.
    fn discard(&mut self, st: NtStatus, out: &mut Vec<Ended>) {
        for c in self.chunks.drain(..) {
            if let Some(w) = c.writer.filter(|w| w.claim()) {
                out.push(ended(w, st, 0));
            }
        }
        self.bytes = 0;
        for f in self.flushers.drain(..).filter(|f| f.claim()) {
            out.push(ended(f, st, 0));
        }
    }

    fn end_reads(&mut self, st: NtStatus, out: &mut Vec<Ended>) {
        for r in self.readers.drain(..).filter(|r| r.request.claim()) {
            out.push(ended(r.request, st, 0));
        }
    }
}

// -----| a connection |-----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Disconnected = 1,
    Listening = 2,
    Connected = 3,
    Closing = 4,
}

struct State {
    phase: Phase,
    /// By who reads it: [SERVER] is what clients wrote.
    queues: [Queue; 2],
    /// How many objects each end has (a pseudo-console has ends of its own).
    ends: [usize; 2],
    listeners: Vec<Arc<Request>>,
    /// The process that opened each end.
    pids: [u32; 2],
}

/// One connection of an instance: made listening; a server that disconnects
/// its client starts another.
struct Conn {
    /// Made for messages (PIPE_TYPE_MESSAGE).
    messages: bool,
    state: Mutex<State>,
}

impl Conn {
    fn new(messages: bool, quotas: [usize; 2], server_pid: u32) -> Arc<Self> {
        Arc::new(Conn {
            messages,
            state: Mutex::new(State {
                phase: Phase::Listening,
                queues: [Queue::new(quotas[SERVER]), Queue::new(quotas[CLIENT])],
                ends: [0, 0],
                listeners: Vec::new(),
                pids: [server_pid, 0],
            }),
        })
    }

    /// Do `f` with the state, then finish what it ended.
    fn with<R>(&self, f: impl FnOnce(&mut State, &mut Vec<Ended>) -> R) -> R {
        let mut out = Vec::new();
        let r = f(&mut self.state.lock(), &mut out);
        finish_all(out);
        r
    }

    /// `request` begins with `f`, which puts it in a queue; if that ended it
    /// at once, its end is the answer, else None: it waits.
    fn start(self: &Arc<Self>, request: &Arc<Request>, f: impl FnOnce(&mut State, &mut Vec<Ended>) -> Result<(), NtStatus>) -> Begun {
        let place: Weak<Conn> = Arc::downgrade(self);
        request.waits_at(place);
        let mut out = Vec::new();
        let begun = f(&mut self.state.lock(), &mut out);
        let own = out.iter().position(|e| Arc::ptr_eq(&e.request, request)).map(|i| out.swap_remove(i));
        // Others' ends first: what this one's caller does next may count on them.
        finish_all(out);
        match (begun, own) {
            (Err(s), _) => {
                // Unless a cancel came first.
                if request.claim() {
                    request.ended_in_call();
                }
                Begun::Ended(s, 0, None)
            }
            (_, Some(e)) => {
                request.ended_in_call();
                Begun::Ended(e.status, e.information, e.data.map(|d| d.1))
            }
            (Ok(()), None) => Begun::Waits,
        }
    }
}

impl Waiting for Conn {
    fn forget(&self, request: &Arc<Request>) {
        self.with(|s, out| {
            s.listeners.retain(|r| !Arc::ptr_eq(r, request));
            for q in s.queues.iter_mut() {
                q.readers.retain(|r| !Arc::ptr_eq(&r.request, request));
                q.flushers.retain(|r| !Arc::ptr_eq(r, request));
                // A write that's taken back takes back what's unread of it.
                if let Some(i) = q.chunks.iter().position(|c| c.writer.as_ref().is_some_and(|w| Arc::ptr_eq(w, request))) {
                    let c = q.chunks.remove(i).unwrap();
                    q.bytes -= c.left();
                    q.settle(out);
                }
            }
        });
    }
}

/// How a request began.
pub enum Begun {
    /// It's over: status, information, and what was read.
    Ended(NtStatus, u64, Option<Vec<u8>>),
    Waits,
}

// -----| names |-----

/// What every instance of a named pipe has in common, set by its first.
struct Named {
    name: String,
    messages: bool,
    /// (Clients may write: the server reads; clients may read.)
    inbound: bool,
    outbound: bool,
    max_instances: u32,
    quotas: [usize; 2],
    /// WaitNamedPipe's default, in milliseconds.
    timeout_ms: u64,
    /// Who may connect to it, or make another instance (a sandbox is held to
    /// it: security/token.rs).
    security: crate::security::token::Descriptor,
    instances: Mutex<Vec<Weak<Instance>>>,
}

struct Instance {
    conn: Mutex<Arc<Conn>>,
}

static PIPES: Mutex<Vec<Arc<Named>>> = Mutex::new(Vec::new());

/// Named pipes there are (sys/counters.rs).
pub fn count() -> usize { PIPES.lock().len() }
/// Moves each time an instance starts listening or goes: what WaitNamedPipe
/// sleeps on.
static LISTENING: AtomicU32 = AtomicU32::new(0);

fn listening_changed() {
    LISTENING.fetch_add(1, Ordering::AcqRel);
    futex::wake(key_of(&LISTENING), u32::MAX);
}

/// The pipe called `name`, if any instance of it is open.
fn find(name: &str) -> Option<Arc<Named>> {
    let mut pipes = PIPES.lock();
    pipes.retain(|p| {
        let mut i = p.instances.lock();
        i.retain(|w| w.strong_count() != 0);
        !i.is_empty()
    });
    pipes.iter().find(|p| p.name.eq_ignore_ascii_case(name)).cloned()
}

impl Named {
    fn configuration(&self) -> u32 {
        match (self.inbound, self.outbound) {
            (true, false) => 0,
            (false, true) => 1,
            _ => 2,
        }
    }

    fn count(&self) -> u32 {
        self.instances.lock().iter().filter(|w| w.strong_count() != 0).count() as u32
    }

    fn all(&self) -> Vec<Arc<Instance>> {
        self.instances.lock().iter().filter_map(|w| w.upgrade()).collect()
    }
}

// -----| ends |-----

/// A pipe's end: what its handles refer to. It closes with the last of them.
pub struct PipeEnd {
    side: usize,
    pub readable: bool,
    pub writable: bool,
    named: Arc<Named>,
    /// The server's: the instance, whose connection it replaces.
    instance: Option<Arc<Instance>>,
    /// The client's.
    client: Option<Arc<Conn>>,
    /// This end reads whole messages / its calls don't wait.
    whole: AtomicU8,
    no_wait: AtomicU8,
    pub file: Arc<FileIo>,
}

impl PipeEnd {
    /// The pipe's name (none if it's an anonymous one).
    pub fn name(&self) -> &str {
        &self.named.name
    }

    fn conn(&self) -> Arc<Conn> {
        match (&self.client, &self.instance) {
            (Some(c), _) => c.clone(),
            (None, Some(i)) => i.conn.lock().clone(),
            (None, None) => unreachable!("a pipe end with no pipe"),
        }
    }

    pub fn is_server(&self) -> bool {
        self.side == SERVER
    }

    /// Another end on the same side, with its own life.
    pub fn another(&self) -> Arc<PipeEnd> {
        self.conn().state.lock().ends[self.side] += 1;
        Arc::new(PipeEnd {
            side: self.side,
            readable: self.readable,
            writable: self.writable,
            named: self.named.clone(),
            instance: self.instance.clone(),
            client: self.client.clone(),
            whole: AtomicU8::new(0),
            no_wait: AtomicU8::new(0),
            file: FileIo::new(true),
        })
    }

    fn waits(&self) -> bool {
        self.no_wait.load(Ordering::Acquire) == 0
    }

    /// Begin a read of up to `length` bytes to `buffer`.
    pub fn read(&self, request: &Arc<Request>, buffer: u64, length: usize) -> Begun {
        let whole = self.whole.load(Ordering::Acquire) != 0;
        self.conn().start(request, |s, out| {
            if !self.readable {
                return Err(status::ACCESS_DENIED);
            }
            let q = &mut s.queues[self.side];
            match s.phase {
                Phase::Listening => return Err(status::PIPE_LISTENING),
                Phase::Disconnected => return Err(status::PIPE_DISCONNECTED),
                Phase::Closing if q.chunks.is_empty() => return Err(status::PIPE_BROKEN),
                Phase::Connected if q.chunks.is_empty() && !self.waits() => return Err(status::PIPE_EMPTY),
                _ => {}
            }
            if q.readers.try_reserve(1).is_err() {
                return Err(status::INSUFFICIENT_RESOURCES);
            }
            q.readers.push_back(Reader { request: request.clone(), buffer, length, whole });
            q.settle(out);
            Ok(())
        })
    }

    /// Begin a write of `data`.
    pub fn write(&self, request: &Arc<Request>, data: Vec<u8>) -> Begun {
        let conn = self.conn();
        let messages = conn.messages;
        conn.start(request, |s, out| {
            if !self.writable {
                return Err(status::ACCESS_DENIED);
            }
            match s.phase {
                Phase::Listening => return Err(status::PIPE_LISTENING),
                Phase::Disconnected => return Err(status::PIPE_DISCONNECTED),
                Phase::Closing => return Err(status::PIPE_CLOSING),
                Phase::Connected => {}
            }
            let q = &mut s.queues[1 - self.side];
            let mut data = data;
            if !self.waits() && q.readers.is_empty() {
                // What fits of a stream; a message goes whole or not at all.
                let room = q.quota.saturating_sub(q.bytes);
                if data.len() > room {
                    data.truncate(if messages { 0 } else { room });
                    if data.is_empty() {
                        if request.claim() {
                            out.push(ended(request.clone(), status::SUCCESS, 0));
                        }
                        return Ok(());
                    }
                }
            }
            if q.chunks.try_reserve(1).is_err() {
                return Err(status::INSUFFICIENT_RESOURCES);
            }
            q.bytes += data.len();
            q.chunks.push_back(Chunk::new(data, Some(request.clone())));
            q.settle(out);
            Ok(())
        })
    }

    /// Begin a wait for the other end to have read everything.
    fn flush(&self, request: &Arc<Request>) -> Begun {
        self.conn().start(request, |s, out| {
            match s.phase {
                Phase::Connected => {}
                Phase::Closing => return Err(status::PIPE_BROKEN),
                Phase::Listening => return Err(status::PIPE_LISTENING),
                Phase::Disconnected => return Err(status::PIPE_DISCONNECTED),
            }
            let q = &mut s.queues[1 - self.side];
            q.flushers.push(request.clone());
            q.settle(out);
            Ok(())
        })
    }

    /// FSCTL_PIPE_LISTEN: wait for a client.
    fn listen(&self, request: &Arc<Request>) -> Begun {
        let Some(instance) = &self.instance else { return refuse(request, status::INVALID_PARAMETER) };
        let waits = self.waits();
        let (conn, fresh) = {
            let mut c = instance.conn.lock();
            let old = c.state.lock();
            if old.phase == Phase::Disconnected {
                let (ends, pid) = (old.ends[SERVER], old.pids[SERVER]);
                drop(old);
                let new = Conn::new(c.messages, self.named.quotas, pid);
                new.state.lock().ends[SERVER] = ends;
                *c = new;
                (c.clone(), true)
            } else {
                drop(old);
                (c.clone(), false)
            }
        };
        if fresh {
            listening_changed();
        }
        conn.start(request, |s, _| match s.phase {
            // (The first ConnectNamedPipe after a disconnect of a pipe that
            // doesn't wait starts it listening, and succeeds.)
            Phase::Listening if !waits => Err(if fresh { status::SUCCESS } else { status::PIPE_LISTENING }),
            Phase::Listening => {
                s.listeners.push(request.clone());
                Ok(())
            }
            Phase::Connected => Err(status::PIPE_CONNECTED),
            Phase::Closing => Err(status::PIPE_CLOSING),
            Phase::Disconnected => Err(status::PIPE_DISCONNECTED),
        })
    }

    /// FSCTL_PIPE_DISCONNECT.
    fn disconnect(&self) -> NtStatus {
        if !self.is_server() {
            return status::INVALID_PARAMETER;
        }
        self.conn().with(|s, out| {
            if s.phase == Phase::Disconnected {
                return status::PIPE_DISCONNECTED;
            }
            s.phase = Phase::Disconnected;
            for q in s.queues.iter_mut() {
                q.end_reads(status::PIPE_DISCONNECTED, out);
                q.discard(status::PIPE_DISCONNECTED, out);
            }
            for l in s.listeners.drain(..).filter(|l| l.claim()) {
                out.push(ended(l, status::PIPE_DISCONNECTED, 0));
            }
            status::SUCCESS
        })
    }

    /// FSCTL_PIPE_TRANSCEIVE: write a message and read the answer to it.
    fn transceive(&self, request: &Arc<Request>, message: Vec<u8>, buffer: u64, length: usize) -> Begun {
        self.conn().start(request, |s, out| {
            match s.phase {
                Phase::Connected => {}
                Phase::Closing => return Err(status::PIPE_CLOSING),
                Phase::Listening => return Err(status::PIPE_LISTENING),
                Phase::Disconnected => return Err(status::PIPE_DISCONNECTED),
            }
            if !self.readable || !self.writable || self.whole.load(Ordering::Acquire) == 0 {
                return Err(status::INVALID_PIPE_STATE);
            }
            let mine = &mut s.queues[self.side];
            if !mine.chunks.is_empty() || mine.readers.iter().any(|r| !r.request.is_claimed()) {
                return Err(status::PIPE_BUSY);
            }
            mine.readers.push_back(Reader { request: request.clone(), buffer, length, whole: true });
            let theirs = &mut s.queues[1 - self.side];
            theirs.bytes += message.len();
            theirs.chunks.push_back(Chunk::new(message, None));
            theirs.settle(out);
            Ok(())
        })
    }

    /// FSCTL_PIPE_PEEK: FILE_PIPE_PEEK_BUFFER (state, bytes there, messages,
    /// the first message's length, data) with up to `room` bytes of data.
    fn peek(&self, room: usize) -> Result<(NtStatus, Vec<u8>), NtStatus> {
        if !self.readable {
            return Err(status::ACCESS_DENIED);
        }
        let conn = self.conn();
        let s = conn.state.lock();
        let q = &s.queues[self.side];
        match s.phase {
            Phase::Connected => {}
            Phase::Closing if !q.chunks.is_empty() => {}
            Phase::Closing => return Err(status::PIPE_BROKEN),
            _ => return Err(status::INVALID_PIPE_STATE),
        }
        let whole = self.whole.load(Ordering::Acquire) != 0;
        let first = q.chunks.front().map_or(0, |c| c.left());
        let (messages, message) = if conn.messages { (q.chunks.len() as u32, first as u32) } else { (0, 0) };
        let there = if whole { first } else { q.bytes };
        let n = there.min(room);
        let mut out = Vec::new();
        out.try_reserve_exact(16 + n).map_err(|_| status::INSUFFICIENT_RESOURCES)?;
        for v in [s.phase as u32, q.bytes as u32, messages, message] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for c in &q.chunks {
            let k = c.left().min(16 + n - out.len());
            out.extend_from_slice(&c.data[c.at..c.at + k]);
        }
        Ok((if n < there { status::BUFFER_OVERFLOW } else { status::SUCCESS }, out))
    }

    /// Bytes waiting to be read.
    pub fn available(&self) -> usize {
        self.conn().state.lock().queues[self.side].bytes
    }

    /// The kernel reads what's there, without waiting.
    pub fn read_now(&self) -> Vec<u8> {
        let side = self.side;
        self.conn().with(|s, out| {
            let q = &mut s.queues[side];
            let (_, data) = q.take(usize::MAX, false, out);
            q.settle(out);
            data
        })
    }

    /// The kernel writes, waiting for room.
    pub fn write_all(self: Arc<Self>, data: &[u8]) {
        let request = Request::kernel();
        let begun = self.write(&request, data.to_vec());
        drop(self);
        if let Begun::Waits = begun {
            request.wait("a pipe write");
        }
    }
}

impl Drop for PipeEnd {
    fn drop(&mut self) {
        let side = self.side;
        let closed = self.conn().with(|s, out| {
            s.ends[side] = s.ends[side].saturating_sub(1);
            if s.ends[side] > 0 {
                return false;
            }
            // What this end hasn't read goes; what it wrote stays to be read.
            s.queues[side].end_reads(status::PIPE_BROKEN, out);
            s.queues[side].discard(status::PIPE_BROKEN, out);
            for l in s.listeners.drain(..).filter(|l| l.claim()) {
                out.push(ended(l, status::PIPE_BROKEN, 0));
            }
            let other = &mut s.queues[1 - side];
            if other.chunks.is_empty() {
                other.end_reads(status::PIPE_BROKEN, out);
            }
            if s.phase != Phase::Disconnected {
                s.phase = Phase::Closing;
            }
            true
        });
        if closed && side == SERVER {
            // A name with no instance left is gone: a wait for it may end.
            self.instance = None;
            listening_changed();
        }
    }
}

/// `request` can't even begin.
fn refuse(request: &Arc<Request>, st: NtStatus) -> Begun {
    if request.claim() {
        request.ended_in_call();
    }
    Begun::Ended(st, 0, None)
}

// -----| making and opening |-----

fn may(access: u32) -> (bool, bool) {
    const ALL: u32 = 0x1000_0000;
    (
        access & (nf::READ_DATA | nf::GENERIC_READ | ALL) != 0,
        access & (nf::WRITE_DATA | nf::APPEND_DATA | nf::GENERIC_WRITE | ALL) != 0,
    )
}

/// The access mask a handle to `end` says it has.
fn granted(end: &PipeEnd) -> u32 {
    0x0012_0000 | if end.readable { 0x0012_0089 } else { 0 } | if end.writable { 0x0012_0116 } else { 0 }
}

fn put_end(proc: &Process, end: Arc<PipeEnd>, out: u64) -> NtStatus {
    let access = granted(&end);
    let h = proc.handles.lock().allocate_ref(KernelObjectRef::Pipe(end), access, 0);
    if !crate::arch::usercopy::put(out, h as u64) {
        proc.close_handle(h);
        return status::ACCESS_VIOLATION;
    }
    status::SUCCESS
}

fn server_end(named: &Arc<Named>, instance: Arc<Instance>, access: u32, options: u32, whole: bool, no_wait: bool) -> Arc<PipeEnd> {
    instance.conn.lock().state.lock().ends[SERVER] += 1;
    let (readable, writable) = may(access);
    Arc::new(PipeEnd {
        side: SERVER,
        readable,
        writable,
        named: named.clone(),
        instance: Some(instance),
        client: None,
        whole: AtomicU8::new(whole as u8),
        no_wait: AtomicU8::new(no_wait as u8),
        file: FileIo::with_options(options),
    })
}

/// Connect a client to `instance`, if it's listening.
fn connect(named: &Arc<Named>, instance: &Instance, pid: u32, access: u32, options: u32) -> Option<Arc<PipeEnd>> {
    let conn = instance.conn.lock().clone();
    let connected = conn.with(|s, out| {
        if s.phase != Phase::Listening {
            return false;
        }
        s.phase = Phase::Connected;
        s.ends[CLIENT] = 1;
        s.pids[CLIENT] = pid;
        for l in s.listeners.drain(..).filter(|l| l.claim()) {
            out.push(ended(l, status::SUCCESS, 0));
        }
        true
    });
    let (readable, writable) = may(access);
    connected.then(|| {
        Arc::new(PipeEnd {
            side: CLIENT,
            readable,
            writable,
            named: named.clone(),
            instance: None,
            client: Some(conn),
            whole: AtomicU8::new(0),
            no_wait: AtomicU8::new(0),
            file: FileIo::with_options(options),
        })
    })
}

/// NtCreateNamedPipeFile.
fn create(proc: &Process, args: u64, out: u64) -> NtStatus {
    if !ptr_ok(args, core::mem::size_of::<np::PipeCreate>()) || !out_ok(out, 8) {
        return status::ACCESS_VIOLATION;
    }
    let c = unsafe { (args as *const np::PipeCreate).read_unaligned() };
    let name = if c.name == 0 {
        String::new()
    } else {
        match crate::nt::ipc::read_name(c.name) {
            Some(n) => n,
            None => return status::ACCESS_VIOLATION,
        }
    };
    if c.folder != 0 && !matches!(crate::nt::process::object(proc, c.folder), Some(KernelObjectRef::PipeFolder)) {
        return status::OBJECT_TYPE_MISMATCH;
    }
    let security = match crate::security::token::descriptor_for_new(proc, c.security) {
        Ok(d) => d,
        Err(s) => return s,
    };
    let (inbound, outbound) = (c.share & 2 != 0, c.share & 1 != 0);
    let messages = c.message_type != 0;
    if c.max_instances == 0 || !(inbound || outbound) || (c.message_read != 0 && !messages) {
        return status::INVALID_PARAMETER;
    }
    let quotas = [c.in_quota as usize, c.out_quota as usize];
    let existing = if name.is_empty() { None } else { find(&name) };
    let named = match existing {
        Some(n) => {
            // FILE_FLAG_FIRST_PIPE_INSTANCE, or another kind of pipe than
            // the one there.
            if c.disposition == nf::CREATE || n.inbound != inbound || n.outbound != outbound || n.messages != messages {
                return status::ACCESS_DENIED;
            }
            // (FILE_CREATE_PIPE_INSTANCE.)
            if let Err(s) = allowed(proc, &n, 4) {
                return s;
            }
            if n.count() >= n.max_instances {
                return status::INSTANCE_NOT_AVAILABLE;
            }
            n
        }
        None if c.disposition == nf::OPEN => return status::OBJECT_NAME_NOT_FOUND,
        None => {
            let n = Arc::new(Named {
                name,
                messages,
                inbound,
                outbound,
                max_instances: c.max_instances,
                quotas,
                security,
                timeout_ms: (c.timeout as i64).unsigned_abs() / 10_000,
                instances: Mutex::new(Vec::new()),
            });
            if !n.name.is_empty() {
                PIPES.lock().push(n.clone());
            }
            n
        }
    };
    let instance = Arc::new(Instance { conn: Mutex::new(Conn::new(messages, quotas, proc.pid)) });
    named.instances.lock().push(Arc::downgrade(&instance));
    let end = server_end(&named, instance, c.access, c.options, c.message_read != 0, c.no_wait != 0);
    let r = put_end(proc, end, out);
    listening_changed();
    r
}

/// The access and options of a client's open, checked against the pipe's
/// direction.
fn client_access(named: &Named, how: u64) -> Result<(u32, u32), NtStatus> {
    let (access, options) = (how as u32, (how >> 32) as u32);
    let (reads, writes) = may(access);
    if (reads && !named.outbound) || (writes && !named.inbound) {
        return Err(status::ACCESS_DENIED);
    }
    Ok((access, options))
}

/// A sandbox's opening of a pipe by name, by the pipe's descriptor.
fn allowed(proc: &Process, named: &Named, access: u32) -> Result<(), NtStatus> {
    use crate::security::token::{may_open, Rights};
    may_open(proc, &named.security, Rights::FILE, access, &named.name)
}

/// CreateFile on a pipe's name.
fn open(proc: &Process, name: u64, out: u64, how: u64) -> NtStatus {
    match crate::nt::ipc::read_name(name) {
        Some(name) => open_named(proc, &name, out, how),
        None => status::ACCESS_VIOLATION,
    }
}

/// NtCreateFile and NtOpenFile by a name under `root` (0: none) that isn't a
/// file's: a pipe's client end, the folder all pipes are in, a nameless pipe
/// through its server's handle, or the NUL device. None: none of them.
pub fn open_by_name(proc: &Process, root: u64, name: &str, out: u64, access: u32, options: u32) -> Option<NtStatus> {
    const FOLDER: &str = "\\Device\\NamedPipe\\";
    let how = access as u64 | (options as u64) << 32;
    let give = |object, access| {
        let h = proc.handles.lock().allocate_ref(object, access, 0);
        if !crate::arch::usercopy::put(out, h as u64) {
            proc.close_handle(h);
            return status::ACCESS_VIOLATION;
        }
        status::SUCCESS
    };
    let under = |folder: &str| name.get(..folder.len()).filter(|p| p.eq_ignore_ascii_case(folder)).map(|p| &name[p.len()..]);
    if root != 0 {
        return match crate::nt::process::object(proc, root) {
            Some(KernelObjectRef::PipeFolder) if name.is_empty() => Some(give(KernelObjectRef::PipeFolder, 0x0012_0089)),
            Some(KernelObjectRef::PipeFolder) => Some(open_named(proc, &alloc::format!("{}{}", PREFIX, name), out, how)),
            Some(KernelObjectRef::Pipe(_)) if name.is_empty() => Some(open_client_of(proc, root, out, how)),
            _ => None,
        };
    }
    if name.eq_ignore_ascii_case("\\Device\\Null") {
        return Some(give(KernelObjectRef::Null, 0x0012_019F));
    }
    match under(FOLDER).or_else(|| under("\\??\\pipe\\"))? {
        "" => Some(give(KernelObjectRef::PipeFolder, 0x0012_0089)),
        pipe => Some(open_named(proc, &alloc::format!("{}{}", PREFIX, pipe), out, how)),
    }
}

/// How every pipe's name begins, as it's kept.
const PREFIX: &str = "\\\\.\\pipe\\";

/// A client's end of the nameless pipe whose server's end is `h`.
fn open_client_of(proc: &Process, h: u64, out: u64, how: u64) -> NtStatus {
    if !out_ok(out, 8) {
        return status::ACCESS_VIOLATION;
    }
    // (INVALID_HANDLE: it's no pipe's handle.)
    let Ok(server) = end_of(proc, h) else { return status::INVALID_HANDLE };
    let Some(instance) = &server.instance else { return status::INVALID_PARAMETER };
    let (access, options) = match client_access(&server.named, how) {
        Ok(a) => a,
        Err(s) => return s,
    };
    match connect(&server.named, instance, proc.pid, access, options) {
        Some(end) => put_end(proc, end, out),
        None => status::PIPE_NOT_AVAILABLE,
    }
}

fn open_named(proc: &Process, name: &str, out: u64, how: u64) -> NtStatus {
    if !out_ok(out, 8) {
        return status::ACCESS_VIOLATION;
    }
    let Some(named) = find(name) else { return status::OBJECT_NAME_NOT_FOUND };
    let (access, options) = match client_access(&named, how) {
        Ok(a) => a,
        Err(s) => return s,
    };
    if let Err(s) = allowed(proc, &named, access) {
        return s;
    }
    for i in named.all() {
        if let Some(end) = connect(&named, &i, proc.pid, access, options) {
            return put_end(proc, end, out);
        }
    }
    status::PIPE_NOT_AVAILABLE
}

/// WaitNamedPipe: until an instance is listening.
fn wait_for_instance(name: &str, ms: u64) -> NtStatus {
    let mut until = None;
    let mut note = crate::nt::syscalls::WaitNote::new("WaitNamedPipe");
    loop {
        let seen = LISTENING.load(Ordering::Acquire);
        {
            let Some(named) = find(name) else { return status::OBJECT_NAME_NOT_FOUND };
            if named.all().iter().any(|i| i.conn.lock().state.lock().phase == Phase::Listening) {
                return status::SUCCESS;
            }
            let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
            // The first look says how long: the pipe's own time, if asked.
            let limit = *until.get_or_insert(match ms {
                0 => now + named.timeout_ms,
                u64::MAX => u64::MAX,
                ms => now.saturating_add(ms),
            });
            if now >= limit {
                return status::IO_TIMEOUT;
            }
        }
        let same = || Some(LISTENING.load(Ordering::Acquire) == seen);
        if let Ok(Waited::Stopped) = futex::wait(key_of(&LISTENING), same, Some(note.until(until))) {
            return crate::nt::process::STOPPED;
        }
        note.tick();
    }
}

/// VEIL_CREATE_PIPE(read_out*, write_out*, size): CreatePipe.
pub fn create_anonymous(proc: &Process, read_out: u64, write_out: u64, size: u64) -> NtStatus {
    if !out_ok(read_out, 8) || !out_ok(write_out, 8) {
        return status::ACCESS_VIOLATION;
    }
    let quotas = [size as u32 as usize; 2];
    let named = Arc::new(Named {
        name: String::new(),
        messages: false,
        inbound: true,
        outbound: false,
        max_instances: 1,
        quotas,
        security: Default::default(),
        timeout_ms: 0,
        instances: Mutex::new(Vec::new()),
    });
    let instance = Arc::new(Instance { conn: Mutex::new(Conn::new(false, quotas, proc.pid)) });
    named.instances.lock().push(Arc::downgrade(&instance));
    let sync = nf::SYNCHRONOUS_IO_NONALERT;
    let server = server_end(&named, instance.clone(), nf::GENERIC_READ, sync, false, false);
    let Some(client) = connect(&named, &instance, proc.pid, nf::GENERIC_WRITE, sync) else { return status::PIPE_NOT_AVAILABLE };
    match put_end(proc, server, read_out) {
        status::SUCCESS => put_end(proc, client, write_out),
        s => s,
    }
}

fn end_of(proc: &Process, h: u64) -> Result<Arc<PipeEnd>, NtStatus> {
    match crate::nt::process::object(proc, h) {
        Some(KernelObjectRef::Pipe(p)) => Ok(p),
        Some(_) => Err(status::OBJECT_TYPE_MISMATCH),
        None => Err(status::INVALID_HANDLE),
    }
}

/// VEIL_PIPE(op, a, b, c): nt_abi::pipe's operations.
pub fn call(proc: &Process, op: u64, a: u64, b: u64, c: u64) -> NtStatus {
    match op {
        np::CREATE => create(proc, a, b),
        np::OPEN => open(proc, a, b, c),
        np::WAIT => match crate::nt::ipc::read_name(a) {
            Some(name) => wait_for_instance(&name, b),
            None => status::ACCESS_VIOLATION,
        },
        np::OPEN_CLIENT_OF => open_client_of(proc, a, b, c),
        np::NUL => {
            if !out_ok(a, 8) {
                return status::ACCESS_VIOLATION;
            }
            let h = proc.handles.lock().allocate_ref(KernelObjectRef::Null, 0x0012_019F, 0);
            unsafe { (a as *mut u64).write_unaligned(h as u64) };
            status::SUCCESS
        }
        // Redirected or not: its input (CONIN$) or active screen buffer (CONOUT$).
        np::CONSOLE => {
            if !out_ok(a, 8) {
                return status::ACCESS_VIOLATION;
            }
            let Some(console) = proc.current_console() else { return status::INVALID_HANDLE };
            let object = if b == 1 { KernelObjectRef::ConsoleBuffer(console.active()) } else { KernelObjectRef::Console(console) };
            let h = proc.handles.lock().allocate_ref(object, 0x0012_019F, 0);
            unsafe { (a as *mut u64).write_unaligned(h as u64) };
            status::SUCCESS
        }
        np::PROCESS_ID => {
            if !out_ok(b, 4) {
                return status::ACCESS_VIOLATION;
            }
            match end_of(proc, a) {
                Ok(end) => {
                    let pid = end.conn().state.lock().pids[if c == 0 { CLIENT } else { SERVER }];
                    if pid == 0 {
                        return status::PIPE_DISCONNECTED;
                    }
                    unsafe { (b as *mut u32).write_unaligned(pid) };
                    status::SUCCESS
                }
                Err(s) => s,
            }
        }
        _ => status::INVALID_PARAMETER,
    }
}

// -----| system calls on a pipe's handle |-----

fn put_iosb(iosb: u64, st: NtStatus, information: u64) {
    if out_ok(iosb, 16) {
        crate::arch::usercopy::put(iosb, [st as u32 as u64, information]);
    }
}

/// What the caller said about a request: its IO_STATUS_BLOCK, event and
/// completion context.
#[derive(Clone, Copy)]
pub struct Caller {
    pub iosb: u64,
    pub event: u64,
    pub context: u64,
}

/// Begin a request on `end` with `f` and, on a file opened for synchronous
/// I/O, wait for it. `buffer` (of `room` bytes) gets what it reads.
fn run(
    proc: &Process,
    end: Arc<PipeEnd>,
    who: Caller,
    what: &'static str,
    buffer: u64,
    f: impl FnOnce(&PipeEnd, &Arc<Request>) -> Begun,
) -> NtStatus {
    let event = match crate::nt::io::begin_event(proc, who.event) {
        Ok(e) => e,
        Err(s) => return s,
    };
    let file = end.file.clone();
    if !file.sync {
        file.signaled.store(false, Ordering::Release);
    }
    let request = Request::new(proc, file.clone(), who.iosb, event.clone(), who.context);
    let begun = f(&end, &request);
    // Not kept while waiting: a thread stopped there never lets go of it, and
    // the pipe would stay open.
    drop(end);
    let (mut st, n, data) = match begun {
        Begun::Ended(st, n, data) => (st, n, data),
        Begun::Waits if !file.sync => return status::PENDING,
        Begun::Waits => {
            // (Let go of too, but for what a stopped thread leaks: memory.)
            request.wait(what)
        }
    };
    if let Some(data) = data {
        if !out_ok(buffer, data.len()) || !crate::arch::usercopy::write(buffer, &data) {
            st = status::ACCESS_VIOLATION;
        }
    }
    put_iosb(who.iosb, st, n);
    file.ended_now(event.as_deref(), who.context, st, n);
    st
}

/// The caller's `length` bytes at `buffer`.
fn copy_in(buffer: u64, length: usize) -> Result<Vec<u8>, NtStatus> {
    let mut data = Vec::new();
    data.try_reserve_exact(length).map_err(|_| status::INSUFFICIENT_RESOURCES)?;
    data.resize(length, 0);
    if !ptr_ok(buffer, length) || !crate::arch::usercopy::read(buffer, &mut data) {
        return Err(status::ACCESS_VIOLATION);
    }
    Ok(data)
}

/// NtReadFile and NtWriteFile.
pub fn read_write(proc: &Process, end: Arc<PipeEnd>, who: Caller, buffer: u64, length: usize, writing: bool) -> NtStatus {
    /// A long write that its caller waits for goes in pieces of this size
    /// (messages can't), so it needs no more kernel memory than that.
    const PIECE: usize = 1 << 20;
    if !writing {
        return run(proc, end, who, "a pipe read", buffer, |e, r| e.read(r, buffer, length));
    }
    if !end.file.sync || end.named.messages || length <= PIECE || !end.waits() {
        let data = match copy_in(buffer, length) {
            Ok(d) => d,
            Err(s) => return s,
        };
        return run(proc, end, who, "a pipe write", 0, |e, r| e.write(r, data));
    }
    let weak = Arc::downgrade(&end);
    let mut end = Some(end);
    let mut done = 0;
    while done < length {
        let n = PIECE.min(length - done);
        let data = match copy_in(buffer + done as u64, n) {
            Ok(d) => d,
            Err(s) => return s,
        };
        let Some(e) = end.take().or_else(|| weak.upgrade()) else { return status::PIPE_BROKEN };
        let last = done + n == length;
        let part = if last { who } else { Caller { iosb: who.iosb, event: 0, context: 0 } };
        let st = run(proc, e, part, "a pipe write", 0, |e, r| e.write(r, data));
        if st != status::SUCCESS {
            return st;
        }
        done += n;
    }
    put_iosb(who.iosb, status::SUCCESS, length as u64);
    status::SUCCESS
}

/// NtFlushBuffersFile: until the other end has read everything.
pub fn flush(proc: &Process, end: Arc<PipeEnd>, iosb: u64) -> NtStatus {
    run(proc, end, Caller { iosb, event: 0, context: 0 }, "a pipe flush", 0, |e, r| e.flush(r))
}

/// NtFsControlFile on any handle.
pub fn control(proc: &Process, h: u64, who: Caller, code: u32, input: (u64, usize), output: (u64, usize)) -> NtStatus {
    if (input.1 > 0 && !ptr_ok(input.0, input.1)) || (output.1 > 0 && !out_ok(output.0, output.1)) || !out_ok(who.iosb, 16) {
        return status::ACCESS_VIOLATION;
    }
    if code == np::FSCTL_WAIT {
        return control_wait(proc, h, who, input);
    }
    let end = match crate::nt::process::object(proc, h) {
        Some(KernelObjectRef::Pipe(p)) => p,
        Some(_) => return status::INVALID_DEVICE_REQUEST,
        None => return status::INVALID_HANDLE,
    };
    // Those that answer at once.
    let (st, answer) = match code {
        np::FSCTL_LISTEN => return run(proc, end, who, "ConnectNamedPipe", 0, |e, r| e.listen(r)),
        np::FSCTL_TRANSCEIVE => {
            let message = match copy_in(input.0, input.1) {
                Ok(d) => d,
                Err(s) => return s,
            };
            return run(proc, end, who, "TransactNamedPipe", output.0, |e, r| e.transceive(r, message, output.0, output.1));
        }
        np::FSCTL_DISCONNECT => (end.disconnect(), Vec::new()),
        np::FSCTL_PEEK => {
            if output.1 < 16 {
                return status::INVALID_PARAMETER;
            }
            match end.peek(output.1 - 16) {
                Ok((st, data)) => (st, data),
                Err(s) => (s, Vec::new()),
            }
        }
        _ => (status::INVALID_DEVICE_REQUEST, Vec::new()),
    };
    let event = match crate::nt::io::begin_event(proc, who.event) {
        Ok(e) => e,
        Err(s) => return s,
    };
    if !crate::arch::usercopy::write(output.0, &answer) {
        return status::ACCESS_VIOLATION;
    }
    put_iosb(who.iosb, st, answer.len() as u64);
    end.file.ended_now(event.as_deref(), who.context, st, answer.len() as u64);
    st
}

/// FSCTL_PIPE_WAIT, on a handle to the pipes' folder:
/// FILE_PIPE_WAIT_FOR_BUFFER { timeout, name bytes, timeout given?, name @14 }.
fn control_wait(proc: &Process, h: u64, who: Caller, input: (u64, usize)) -> NtStatus {
    if crate::nt::process::object(proc, h).is_none() {
        return status::INVALID_HANDLE;
    }
    let data = match copy_in(input.0, input.1.min(2048)) {
        Ok(d) => d,
        Err(s) => return s,
    };
    if data.len() < 14 {
        return status::INVALID_PARAMETER;
    }
    let timeout = i64::from_le_bytes(data[0..8].try_into().unwrap());
    let bytes = u32::from_le_bytes(data[8..12].try_into().unwrap()) as usize;
    if bytes > data.len() - 14 {
        return status::INVALID_PARAMETER;
    }
    let units = data[14..14 + bytes].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
    let mut name = String::from("\\\\.\\pipe\\");
    name.extend(char::decode_utf16(units).map(|c| c.unwrap_or('?')));
    let ms = if data[12] == 0 { 0 } else if timeout == i64::MIN { u64::MAX } else { (timeout.unsigned_abs() / 10_000).max(1) };
    drop(data);
    let st = wait_for_instance(&name, ms);
    put_iosb(who.iosb, st, 0);
    st
}

/// NtQueryInformationFile on a pipe end: its modes (23), what the pipe is
/// like and holds (24), access (8), standard information (5) and the file
/// mode (16). None: not a pipe.
pub fn query(proc: &Process, h: u64, iosb: u64, out: u64, length: usize, class: u32) -> Option<NtStatus> {
    let KernelObjectRef::Pipe(end) = crate::nt::process::object(proc, h)? else { return None };
    let conn = end.conn();
    let mut info: Vec<u8> = Vec::new();
    let mut st = status::SUCCESS;
    let mut put = |v: u32| info.extend_from_slice(&v.to_le_bytes());
    match class {
        nf::PIPE_INFORMATION => {
            put(end.whole.load(Ordering::Acquire) as u32);
            put(end.no_wait.load(Ordering::Acquire) as u32);
        }
        nf::PIPE_LOCAL_INFORMATION => {
            let s = conn.state.lock();
            let out_queue = &s.queues[1 - end.side];
            put(conn.messages as u32);
            put(end.named.configuration());
            put(end.named.max_instances);
            put(end.named.count().max(1));
            put(s.queues[SERVER].quota as u32); // InboundQuota
            put(s.queues[end.side].bytes as u32); // ReadDataAvailable
            put(s.queues[CLIENT].quota as u32); // OutboundQuota
            put(out_queue.quota.saturating_sub(out_queue.bytes) as u32); // WriteQuotaAvailable
            put(s.phase as u32);
            put(end.is_server() as u32);
        }
        8 => put(proc.handles.lock().access(h as u32).unwrap_or(0)),
        nf::MODE_INFORMATION => put(if end.file.sync { nf::SYNCHRONOUS_IO_NONALERT } else { 0 }),
        nf::STANDARD_INFORMATION => {
            let s = conn.state.lock();
            let q = &s.queues[end.side];
            info.extend_from_slice(&(q.quota as u64).to_le_bytes()); // AllocationSize
            info.extend_from_slice(&(q.bytes as u64).to_le_bytes()); // EndOfFile
            info.extend_from_slice(&1u32.to_le_bytes()); // NumberOfLinks
            info.extend_from_slice(&[0, 0, 0, 0]); // DeletePending, Directory
        }
        nf::NAME_INFORMATION => {
            // FileNameLength, then the name within the pipe file system
            // ("\name"): as much as fits. One with no name has a length of 0.
            let mut units: Vec<u16> = Vec::new();
            // (Kept as programs give it, "\\.\pipe\name".)
            if let Some(name) = end.named.name.get(8..) {
                units.extend(name.encode_utf16());
            }
            put(units.len() as u32 * 2);
            for u in units {
                info.extend_from_slice(&u.to_le_bytes());
            }
            if length >= 4 && info.len() > length {
                info.truncate(length);
                st = status::BUFFER_OVERFLOW;
            }
        }
        _ => return Some(status::INVALID_INFO_CLASS),
    }
    if length < info.len() {
        return Some(status::BUFFER_TOO_SMALL);
    }
    if !out_ok(out, info.len()) || !crate::arch::usercopy::write(out, &info) {
        return Some(status::ACCESS_VIOLATION);
    }
    put_iosb(iosb, st, info.len() as u64);
    Some(st)
}

/// NtSetInformationFile(FilePipeInformation): { read mode, completion mode }.
pub fn set_modes(end: &PipeEnd, iosb: u64, info: u64, length: usize) -> NtStatus {
    if length < 8 || !ptr_ok(info, 8) {
        return status::INVALID_PARAMETER;
    }
    let (whole, no_wait) = unsafe { ((info as *const u32).read_unaligned(), ((info + 4) as *const u32).read_unaligned()) };
    if whole > 1 || no_wait > 1 || (whole == 1 && !end.named.messages) {
        return status::INVALID_PARAMETER;
    }
    end.whole.store(whole as u8, Ordering::Release);
    end.no_wait.store(no_wait as u8, Ordering::Release);
    put_iosb(iosb, status::SUCCESS, 0);
    status::SUCCESS
}
