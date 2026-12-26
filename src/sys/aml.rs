// -----| AML: the firmware's own code |-----
//
// A PC's DSDT and SSDTs hold AML, byte code that says how this machine's
// battery, lid, embedded controller and the rest are read. `Interp` loads
// those tables into a namespace and runs their methods (ACPI 6.5, chapter
// 20). It walks the byte code directly; nothing is compiled first.
//
// This file uses nothing of the kernel's: what AML touches (memory, ports,
// PCI configuration, the embedded controller) goes through `Host`, so the
// same file runs in a program on another OS against a PC's saved tables.
// `sys/acpi.rs` is the kernel's side.
//
// One thread runs it, one method at a time, so AML's mutexes are always free
// and a Wait for an event that wasn't signalled times out at once. Not here:
// Load and LoadTable (tables added by a method), and the SMBus, serial bus
// and GPIO address spaces.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

pub type Seg = [u8; 4];
pub type NodeId = usize;
type Bytes = Rc<RefCell<Vec<u8>>>;
type Items = Rc<RefCell<Vec<Object>>>;
type Slot = Rc<RefCell<Object>>;

/// Address spaces an operation region can be in.
pub const MEMORY: u8 = 0;
pub const IO: u8 = 1;
/// The address is bus << 20 | device << 15 | function << 12 | offset.
pub const PCI: u8 = 2;
pub const EC: u8 = 3;
pub const CMOS: u8 = 5;

/// Methods inside methods, at most.
const MAX_DEPTH: usize = 32;
/// Longest one evaluation may take.
const MAX_MS: u64 = 10_000;
/// Largest buffer or package AML may ask for.
const MAX_BYTES: u64 = 1 << 20;
/// `pci_function` for one behind a bridge that isn't there.
const NO_FUNCTION: u64 = !0;

#[derive(Clone, Debug)]
pub struct Error(pub String);
pub type R<T> = Result<T, Error>;

fn err<T>(s: impl Into<String>) -> R<T> {
    Err(Error(s.into()))
}

/// What AML reaches outside itself. `bits` is 8, 16, 32 or 64.
pub trait Host {
    fn read(&mut self, space: u8, addr: u64, bits: u32) -> R<u64>;
    fn write(&mut self, space: u8, addr: u64, bits: u32, value: u64) -> R<()>;
    fn sleep_ms(&mut self, ms: u64);
    fn stall_us(&mut self, us: u64);
    fn now_us(&mut self) -> u64;
    /// The lock AML shares with the firmware (the FACS's Global Lock).
    fn global_lock(&mut self, take: bool) -> R<()>;
    fn log(&mut self, line: &str);
    /// Is there stack for another method?
    fn stack_ok(&mut self) -> bool {
        true
    }
}

#[derive(Clone)]
pub enum Object {
    Uninit,
    Int(u64),
    Str(Bytes),
    Buf(Bytes),
    Pkg(Items),
    Ref(Place),
    /// A name in a package, looked up (from the scope) when it is used.
    Path(Rc<Path>, NodeId),
    Region(Rc<Region>),
    Field(Rc<Field>),
    BufField(Rc<BufField>),
    Method(Rc<Method>),
    /// `\_OSI`, answered here.
    Osi,
    Scope,
    Device,
    Processor,
    Thermal,
    Power,
    Mutex,
    Event(Rc<Cell<u32>>),
}

/// Somewhere a value can be stored.
#[derive(Clone)]
pub enum Place {
    Null,
    Debug,
    Node(NodeId),
    Local(Slot),
    /// A method's argument: a store goes through a reference it holds.
    Arg(Slot),
    Byte(Bytes, usize),
    Item(Items, usize),
}

pub struct Path {
    root: bool,
    up: u8,
    segs: Vec<Seg>,
}

pub struct Region {
    pub space: u8,
    pub base: u64,
    pub len: u64,
    node: NodeId,
    /// For PCI configuration space: the function, once worked out.
    pci: Cell<Option<u64>>,
}

enum Unit {
    Region(Rc<Region>),
    Bank(Rc<Region>, Rc<Field>, u64),
    Index(Rc<Field>, Rc<Field>),
}

pub struct Field {
    unit: Unit,
    bit: u64,
    bits: u64,
    /// Access width in bits.
    access: u32,
    lock: bool,
    /// What the rest of a unit gets when part is written: 0 as it was, 1 ones, 2 zeros.
    update: u8,
}

pub struct BufField {
    buf: Bytes,
    bit: usize,
    bits: usize,
    /// Made by CreateField: always read as a buffer.
    raw: bool,
}

pub struct Method {
    code: Rc<[u8]>,
    start: usize,
    end: usize,
    pub args: usize,
}

struct Node {
    name: Seg,
    parent: NodeId,
    obj: Object,
}

struct Frame {
    code: Rc<[u8]>,
    pc: usize,
    end: usize,
    scope: NodeId,
    locals: Vec<Slot>,
    args: Vec<Slot>,
    /// A table being loaded, not a method.
    loading: bool,
}

enum Flow {
    Next,
    Break,
    Continue,
    Return(Object),
}

fn bytes(v: Vec<u8>) -> Bytes {
    Rc::new(RefCell::new(v))
}

impl Object {
    pub fn str(s: &str) -> Object {
        Object::Str(bytes(s.as_bytes().to_vec()))
    }

    pub fn as_int(&self) -> Option<u64> {
        if let Object::Int(v) = self { Some(*v) } else { None }
    }

    /// Text of a string (or a buffer some firmware returns in its place).
    pub fn text(&self) -> Option<String> {
        match self {
            Object::Str(b) | Object::Buf(b) => {
                Some(b.borrow().iter().take_while(|c| **c != 0).map(|c| *c as char).collect())
            }
            _ => None,
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Object::Uninit => "nothing",
            Object::Int(_) => "integer",
            Object::Str(_) => "string",
            Object::Buf(_) => "buffer",
            Object::Pkg(_) => "package",
            Object::Ref(_) => "reference",
            Object::Path(..) => "name",
            Object::Region(_) => "region",
            Object::Field(_) | Object::BufField(_) => "field",
            Object::Method(_) | Object::Osi => "method",
            Object::Scope => "scope",
            Object::Device => "device",
            Object::Processor => "processor",
            Object::Thermal => "thermal zone",
            Object::Power => "power resource",
            Object::Mutex => "mutex",
            Object::Event(_) => "event",
        }
    }

    /// A copy that shares nothing with the original.
    fn copy(&self) -> Object {
        match self {
            Object::Str(b) => Object::Str(bytes(b.borrow().clone())),
            Object::Buf(b) => Object::Buf(bytes(b.borrow().clone())),
            Object::Pkg(p) => {
                let v = p.borrow().iter().map(|o| o.copy()).collect();
                Object::Pkg(Rc::new(RefCell::new(v)))
            }
            o => o.clone(),
        }
    }
}

fn is_name_start(c: u8) -> bool {
    matches!(c, b'A'..=b'Z' | b'_' | b'\\' | b'^' | 0x2E | 0x2F)
}

impl Frame {
    fn peek(&self) -> R<u8> {
        if self.pc < self.end { Ok(self.code[self.pc]) } else { err("ran off the end of the code") }
    }

    fn byte(&mut self) -> R<u8> {
        let b = self.peek()?;
        self.pc += 1;
        Ok(b)
    }

    fn uint(&mut self, n: usize) -> R<u64> {
        let mut v = 0;
        for i in 0..n {
            v |= (self.byte()? as u64) << (8 * i);
        }
        Ok(v)
    }

    /// A PkgLength's value.
    fn length(&mut self) -> R<usize> {
        let lead = self.byte()? as usize;
        let more = lead >> 6;
        if more == 0 {
            return Ok(lead & 0x3F);
        }
        let mut v = lead & 0x0F;
        for i in 0..more {
            v |= (self.byte()? as usize) << (4 + 8 * i);
        }
        Ok(v)
    }

    /// A PkgLength here: where the package it starts ends.
    fn package(&mut self) -> R<usize> {
        let start = self.pc;
        let end = start + self.length()?;
        if end < self.pc || end > self.end {
            return err("a package runs past its parent");
        }
        Ok(end)
    }

    fn seg(&mut self) -> R<Seg> {
        Ok([self.byte()?, self.byte()?, self.byte()?, self.byte()?])
    }

    fn path(&mut self) -> R<Path> {
        let mut p = Path { root: false, up: 0, segs: Vec::new() };
        if self.peek()? == b'\\' {
            self.pc += 1;
            p.root = true;
        }
        while self.peek()? == b'^' {
            self.pc += 1;
            p.up += 1;
        }
        let n = match self.peek()? {
            0x00 => {
                self.pc += 1;
                0
            }
            0x2E => {
                self.pc += 1;
                2
            }
            0x2F => {
                self.pc += 1;
                self.byte()? as usize
            }
            c if c == b'_' || c.is_ascii_uppercase() => 1,
            c => return err(format!("no name starts with {:#04x}", c)),
        };
        for _ in 0..n {
            let s = self.seg()?;
            p.segs.push(s);
        }
        Ok(p)
    }
}

impl Path {
    fn show(&self) -> String {
        let mut s = String::new();
        if self.root {
            s.push('\\');
        }
        for _ in 0..self.up {
            s.push('^');
        }
        for (i, seg) in self.segs.iter().enumerate() {
            if i > 0 {
                s.push('.');
            }
            s.extend(seg.iter().map(|c| *c as char));
        }
        s
    }
}

/// "\_SB.PCI0.LPCB" as a path: segments padded with underscores.
fn parse_path(s: &str) -> Path {
    let root = s.starts_with('\\');
    let segs = s
        .trim_start_matches('\\')
        .split('.')
        .filter(|t| !t.is_empty())
        .map(|t| {
            let mut seg = *b"____";
            for (d, c) in seg.iter_mut().zip(t.bytes()) {
                *d = c;
            }
            seg
        })
        .collect();
    Path { root, up: 0, segs }
}

/// The text of a numeric _HID or _CID (a compressed EISA id): "PNP0C0A".
fn eisa(v: u64) -> String {
    let v = (v as u32).swap_bytes();
    let letter = |s: u32| (b'@' + ((v >> s) & 0x1F) as u8) as char;
    format!("{}{}{}{:04X}", letter(26), letter(21), letter(16), v & 0xFFFF)
}

/// `n` (at most 64) bits of `b` from bit `at`; bits past its end are 0.
fn get_bits(b: &[u8], at: usize, n: usize) -> u64 {
    let mut v = 0u64;
    let mut got = 0;
    while got < n {
        let (i, s) = ((at + got) / 8, (at + got) % 8);
        let take = (8 - s).min(n - got);
        let part = (b.get(i).copied().unwrap_or(0) as u64 >> s) & ((1 << take) - 1);
        v |= part << got;
        got += take;
    }
    v
}

fn set_bits(b: &mut [u8], at: usize, n: usize, v: u64) {
    let mut done = 0;
    while done < n {
        let (i, s) = ((at + done) / 8, (at + done) % 8);
        let take = (8 - s).min(n - done);
        let mask = (((1u32 << take) - 1) << s) as u8;
        if let Some(x) = b.get_mut(i) {
            *x = (*x & !mask) | ((((v >> done) as u32) << s) as u8 & mask);
        }
        done += take;
    }
}

fn mask(bits: u32) -> u64 {
    if bits >= 64 { !0 } else { (1 << bits) - 1 }
}

/// What `\_OSI` says yes to: the Windows versions, as firmware expects of
/// anything that isn't very old, and the features every OS has.
const OSI: &[&str] = &[
    "Windows 2000", "Windows 2001", "Windows 2001 SP1", "Windows 2001 SP2", "Windows 2001.1", "Windows 2001.1 SP1",
    "Windows 2006", "Windows 2006.1", "Windows 2006 SP1", "Windows 2006 SP2", "Windows 2009", "Windows 2012",
    "Windows 2013", "Windows 2015", "Windows 2016", "Windows 2017", "Windows 2017.2", "Windows 2018",
    "Windows 2018.2", "Windows 2019", "Module Device", "Processor Device", "3.0 Thermal Model",
    "3.0 _SCP Extensions", "Processor Aggregator Device",
];

pub struct Interp<H: Host> {
    pub host: H,
    nodes: Vec<Node>,
    names: BTreeMap<(NodeId, Seg), NodeId>,
    /// 32 or 64: a DSDT of revision 1 has 32-bit integers.
    int_bits: u32,
    depth: usize,
    /// When the evaluation running now has taken too long (microseconds).
    deadline: u64,
    global_lock: u32,
    /// Notify's: a device and the code sent to it.
    notifies: Vec<(NodeId, u64)>,
    /// Things that went wrong while loading.
    pub problems: usize,
}

impl<H: Host> Interp<H> {
    pub fn new(host: H) -> Self {
        let mut s = Interp {
            host,
            nodes: vec![Node { name: *b"\\___", parent: 0, obj: Object::Scope }],
            names: BTreeMap::new(),
            int_bits: 64,
            depth: 0,
            deadline: 0,
            global_lock: 0,
            notifies: Vec::new(),
            problems: 0,
        };
        for n in [b"_GPE", b"_PR_", b"_SB_", b"_SI_", b"_TZ_"] {
            s.add(0, *n, Object::Scope);
        }
        s.add(0, *b"_OSI", Object::Osi);
        s.add(0, *b"_OS_", Object::str("Microsoft Windows NT"));
        s.add(0, *b"_REV", Object::Int(2));
        s.add(0, *b"_GL_", Object::Mutex);
        s
    }

    // -----| The namespace |-----

    fn add(&mut self, parent: NodeId, name: Seg, obj: Object) -> NodeId {
        let id = self.nodes.len();
        self.nodes.push(Node { name, parent, obj });
        self.names.insert((parent, name), id);
        id
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn object(&self, id: NodeId) -> Object {
        self.nodes.get(id).map(|n| n.obj.clone()).unwrap_or(Object::Uninit)
    }

    pub fn path_of(&self, mut id: NodeId) -> String {
        let mut segs = Vec::new();
        while id != 0 && id < self.nodes.len() {
            segs.push(self.nodes[id].name);
            id = self.nodes[id].parent;
        }
        segs.reverse();
        Path { root: true, up: 0, segs }.show()
    }

    fn resolve(&self, scope: NodeId, p: &Path) -> Option<NodeId> {
        let mut at = if p.root { 0 } else { scope };
        for _ in 0..p.up {
            at = self.nodes.get(at)?.parent;
        }
        // One segment with no prefix is looked for in each scope outwards.
        if !p.root && p.up == 0 && p.segs.len() == 1 {
            loop {
                if let Some(&id) = self.names.get(&(at, p.segs[0])) {
                    return Some(id);
                }
                if at == 0 {
                    return None;
                }
                at = self.nodes.get(at)?.parent;
            }
        }
        for s in &p.segs {
            at = *self.names.get(&(at, *s))?;
        }
        Some(at)
    }

    /// Make a named object. A table can't take a name another has: the first
    /// stays, as Windows has it.
    fn create(&mut self, f: &Frame, p: &Path, obj: Object) -> R<NodeId> {
        let Some((last, dir)) = p.segs.split_last() else { return err("an object with no name") };
        let dir = Path { root: p.root, up: p.up, segs: dir.to_vec() };
        let parent = if dir.segs.is_empty() && !dir.root && dir.up == 0 {
            f.scope
        } else if dir.segs.len() == 1 && !dir.root && dir.up == 0 {
            // No search outwards for the place to create in.
            *self.names.get(&(f.scope, dir.segs[0])).ok_or_else(|| Error(format!("no {}", dir.show())))?
        } else {
            self.resolve(f.scope, &dir).ok_or_else(|| Error(format!("no {}", dir.show())))?
        };
        if let Some(&id) = self.names.get(&(parent, *last)) {
            if !f.loading {
                self.nodes[id].obj = obj;
            }
            return Ok(id);
        }
        Ok(self.add(parent, *last, obj))
    }

    /// The object at a full path ("\_SB.PCI0").
    pub fn find(&self, path: &str) -> Option<NodeId> {
        self.resolve(0, &parse_path(path))
    }

    /// The scope a node is in (the root's is itself).
    pub fn parent(&self, node: NodeId) -> NodeId {
        self.nodes.get(node).map_or(0, |n| n.parent)
    }

    pub fn child(&self, node: NodeId, name: &str) -> Option<NodeId> {
        self.names.get(&(node, *parse_path(name).segs.first()?)).copied()
    }

    pub fn children(&self, node: NodeId) -> Vec<(Seg, NodeId)> {
        self.names.range((node, [0; 4])..=(node, [0xFF; 4])).map(|(k, v)| (k.1, *v)).collect()
    }

    pub fn is_device(&self, node: NodeId) -> bool {
        matches!(self.object(node), Object::Device)
    }

    pub fn take_notifies(&mut self) -> Vec<(NodeId, u64)> {
        core::mem::take(&mut self.notifies)
    }

    // -----| Loading and starting |-----

    /// Load a DSDT or SSDT (the whole table, header included). The DSDT
    /// first: its revision sets how wide integers are.
    pub fn load(&mut self, table: &[u8]) -> R<()> {
        if table.len() < 36 {
            return err("not a table");
        }
        if &table[..4] == b"DSDT" {
            self.int_bits = if table[8] < 2 { 32 } else { 64 };
        }
        self.deadline = self.host.now_us() + MAX_MS * 1000;
        let mut f = Frame {
            code: Rc::from(table),
            pc: 36,
            end: table.len(),
            scope: 0,
            locals: Vec::new(),
            args: Vec::new(),
            loading: true,
        };
        self.fill_slots(&mut f, &[]);
        let end = f.end;
        self.block(&mut f, end).map(|_| ())
    }

    /// Run the firmware's start-up methods: `\_INI`, then each device's that
    /// is there (`_STA`), as the spec orders them.
    pub fn start(&mut self) {
        for p in ["\\_INI", "\\_SB._INI"] {
            if let Some(id) = self.find(p) {
                self.run_logged(id, &[]);
            }
        }
        let sb = self.find("\\_SB").unwrap_or(0);
        self.start_under(sb);
    }

    fn start_under(&mut self, node: NodeId) {
        for (_, id) in self.children(node) {
            if !matches!(self.object(id), Object::Device | Object::Processor | Object::Thermal | Object::Scope) {
                continue;
            }
            let sta = self.status(id);
            // Present, or working though not present: its children count.
            if sta & 1 != 0 {
                if let Some(ini) = self.child(id, "_INI") {
                    self.run_logged(ini, &[]);
                }
            }
            if sta & 9 != 0 {
                self.start_under(id);
            }
        }
    }

    fn run_logged(&mut self, id: NodeId, args: &[Object]) {
        if let Err(e) = self.run(id, args) {
            let p = self.path_of(id);
            self.host.log(&format!("{}: {}", p, e.0));
        }
    }

    /// `_STA`, or "present and working" without one.
    pub fn status(&mut self, dev: NodeId) -> u64 {
        match self.child(dev, "_STA") {
            Some(id) => self.run(id, &[]).ok().and_then(|o| o.as_int()).unwrap_or(0),
            None => 0xF,
        }
    }

    /// Does this device's `_HID` or `_CID` say it is `id`?
    pub fn has_id(&mut self, dev: NodeId, id: &str) -> bool {
        self.deadline = self.host.now_us() + MAX_MS * 1000;
        self.depth = 0;
        self.is_a(dev, id)
    }

    /// `has_id`, from inside an evaluation.
    fn is_a(&mut self, dev: NodeId, id: &str) -> bool {
        for n in ["_HID", "_CID"] {
            let Some(node) = self.child(dev, n) else { continue };
            let Ok(v) = self.value_of_node(node, &[]).map(|o| self.settle(o)) else { continue };
            let list = match &v {
                Object::Pkg(p) => p.borrow().clone(),
                o => vec![o.clone()],
            };
            for o in list {
                let s = o.as_int().map(eisa).or_else(|| o.text());
                if s.is_some_and(|s| s.eq_ignore_ascii_case(id)) {
                    return true;
                }
            }
        }
        false
    }

    /// Every device with this id that `_STA` says is there.
    pub fn devices(&mut self, id: &str) -> Vec<NodeId> {
        let all: Vec<NodeId> = (0..self.nodes.len()).filter(|&n| self.is_device(n)).collect();
        all.into_iter().filter(|&n| self.has_id(n, id) && self.status(n) & 1 != 0).collect()
    }

    /// Evaluate an object: run a method, read a field, or take a value.
    /// Names inside a package it gives are looked up.
    pub fn run(&mut self, id: NodeId, args: &[Object]) -> R<Object> {
        self.deadline = self.host.now_us() + MAX_MS * 1000;
        self.depth = 0;
        let r = self.value_of_node(id, args);
        while self.global_lock > 0 {
            self.global_lock = 1;
            let _ = self.lock_global(false);
        }
        let o = r?;
        Ok(self.settle(o))
    }

    /// `run` a child of `dev` by name; None if there is no such child.
    pub fn call(&mut self, dev: NodeId, name: &str, args: &[Object]) -> Option<R<Object>> {
        let id = self.child(dev, name)?;
        Some(self.run(id, args))
    }

    fn settle(&mut self, o: Object) -> Object {
        match o {
            Object::Pkg(p) => {
                let v: Vec<Object> = p.borrow().clone();
                let v = v.into_iter().map(|o| self.settle(o)).collect();
                Object::Pkg(Rc::new(RefCell::new(v)))
            }
            Object::Path(..) => self.look_up(o),
            o => o,
        }
    }

    /// A package's name: the value it names, or a reference to a device.
    fn look_up(&mut self, o: Object) -> Object {
        let Object::Path(p, scope) = &o else { return o };
        let Some(id) = self.resolve(*scope, p) else { return Object::str(&p.show()) };
        match self.object(id) {
            v @ (Object::Int(_) | Object::Str(_) | Object::Buf(_) | Object::Pkg(_)) => v,
            Object::Field(f) => self.read_field(&f).unwrap_or(Object::Uninit),
            _ => Object::Ref(Place::Node(id)),
        }
    }

    // -----| Running |-----

    fn fill_slots(&self, f: &mut Frame, args: &[Object]) {
        let slot = |o: Object| Rc::new(RefCell::new(o));
        f.locals = (0..8).map(|_| slot(Object::Uninit)).collect();
        f.args = (0..7).map(|i| slot(args.get(i).cloned().unwrap_or(Object::Uninit))).collect();
    }

    fn check_time(&mut self) -> R<()> {
        if self.host.now_us() > self.deadline { err("took too long") } else { Ok(()) }
    }

    #[inline(never)]
    fn invoke(&mut self, id: NodeId, m: Rc<Method>, args: &[Object]) -> R<Object> {
        if self.depth >= MAX_DEPTH || !self.host.stack_ok() {
            return err("methods nested too deep");
        }
        self.check_time()?;
        let mut f = Frame {
            code: m.code.clone(),
            pc: m.start,
            end: m.end,
            scope: id,
            locals: Vec::new(),
            args: Vec::new(),
            loading: false,
        };
        self.fill_slots(&mut f, args);
        let before = self.nodes.len();
        self.depth += 1;
        let r = self.block(&mut f, m.end);
        self.depth -= 1;
        // What the method named goes with it.
        while self.nodes.len() > before {
            if let Some(n) = self.nodes.pop() {
                self.names.remove(&(n.parent, n.name));
            }
        }
        match r {
            Ok(Flow::Return(o)) => Ok(o),
            Ok(_) => Ok(Object::Uninit),
            Err(e) if e.0.contains(" at ") => Err(e),
            Err(e) => err(format!("{} at {}+{:#x} (table offset {:#x})", e.0, self.path_of(id), f.pc - m.start, f.pc)),
        }
    }

    fn value_of_node(&mut self, id: NodeId, args: &[Object]) -> R<Object> {
        match self.object(id) {
            Object::Method(m) => self.invoke(id, m, args),
            Object::Osi => {
                let s = args.first().and_then(|a| a.text()).unwrap_or_default();
                Ok(Object::Int(if OSI.contains(&s.as_str()) { mask(self.int_bits) } else { 0 }))
            }
            Object::Field(f) => self.read_field(&f),
            Object::BufField(f) => Ok(self.read_buf_field(&f)),
            o @ (Object::Int(_) | Object::Str(_) | Object::Buf(_) | Object::Pkg(_) | Object::Uninit) => Ok(o),
            Object::Ref(p) => Ok(Object::Ref(p)),
            _ => Ok(Object::Ref(Place::Node(id))),
        }
    }

    /// Run statements up to `end`. While loading a table, one that fails
    /// ends only the block it is in.
    fn block(&mut self, f: &mut Frame, end: usize) -> R<Flow> {
        while f.pc < end {
            match self.statement(f, end) {
                Ok(Flow::Next) => {}
                Ok(flow) => return Ok(flow),
                Err(e) if f.loading => {
                    self.problems += 1;
                    let p = self.path_of(f.scope);
                    self.host.log(&format!("loading {}: {} (table offset {:#x})", p, e.0, f.pc));
                    f.pc = end;
                }
                Err(e) => return Err(e),
            }
        }
        f.pc = end;
        Ok(Flow::Next)
    }

    fn statement(&mut self, f: &mut Frame, block_end: usize) -> R<Flow> {
        match f.peek()? {
            0xA0 => self.if_else(f, block_end),
            0xA2 => {
                let start = f.pc + 1;
                f.pc = start;
                let end = f.package()?;
                loop {
                    self.check_time()?;
                    f.pc = start;
                    f.length()?;
                    if self.int_term(f)? == 0 {
                        break;
                    }
                    match self.block(f, end)? {
                        Flow::Break => break,
                        Flow::Return(o) => return Ok(Flow::Return(o)),
                        _ => {}
                    }
                }
                f.pc = end;
                Ok(Flow::Next)
            }
            0x9F => {
                f.pc += 1;
                Ok(Flow::Continue)
            }
            0xA5 => {
                f.pc += 1;
                Ok(Flow::Break)
            }
            0xA4 => {
                f.pc += 1;
                let v = self.term(f)?;
                Ok(Flow::Return(v))
            }
            0xA3 | 0xCC => {
                f.pc += 1;
                Ok(Flow::Next)
            }
            0x06 | 0x08 | 0x10 | 0x14 | 0x15 | 0x8A..=0x8D | 0x8F => self.declare(f),
            0x5B => match f.code.get(f.pc + 1).copied().unwrap_or(0) {
                0x01 | 0x02 | 0x13 | 0x80..=0x87 => self.declare_ext(f),
                _ => self.term(f).map(|_| Flow::Next),
            },
            _ => self.term(f).map(|_| Flow::Next),
        }
    }

    fn if_else(&mut self, f: &mut Frame, block_end: usize) -> R<Flow> {
        f.pc += 1;
        let end = f.package()?;
        let yes = self.int_term(f)? != 0;
        if yes {
            let flow = self.block(f, end)?;
            if !matches!(flow, Flow::Next) {
                return Ok(flow);
            }
        }
        f.pc = end;
        if f.pc < block_end && f.code[f.pc] == 0xA1 {
            f.pc += 1;
            let end = f.package()?;
            if !yes {
                return self.block(f, end);
            }
            f.pc = end;
        }
        Ok(Flow::Next)
    }

    /// Statements that name something (one-byte opcodes).
    #[inline(never)]
    fn declare(&mut self, f: &mut Frame) -> R<Flow> {
        let op = f.byte()?;
        match op {
            // Alias(source, name)
            0x06 => {
                let from = f.path()?;
                let to = f.path()?;
                let id = self.resolve(f.scope, &from).ok_or_else(|| Error(format!("no {}", from.show())))?;
                let o = match self.object(id) {
                    // A value is shared through a reference; the rest are the same object.
                    Object::Int(_) => Object::Ref(Place::Node(id)),
                    o => o,
                };
                self.create(f, &to, o)?;
            }
            0x08 => {
                let p = f.path()?;
                let v = self.term(f)?;
                self.create(f, &p, v.copy())?;
            }
            0x10 => {
                let end = f.package()?;
                let p = f.path()?;
                match self.resolve(f.scope, &p) {
                    Some(id) => return self.inside(f, id, end),
                    None => {
                        self.host.log(&format!("no scope {}: skipped", p.show()));
                        f.pc = end;
                    }
                }
            }
            0x14 => {
                let end = f.package()?;
                let p = f.path()?;
                let flags = f.byte()?;
                let m = Method { code: f.code.clone(), start: f.pc, end, args: (flags & 7) as usize };
                f.pc = end;
                self.create(f, &p, Object::Method(Rc::new(m)))?;
            }
            // External: for a disassembler.
            0x15 => {
                f.path()?;
                f.uint(2)?;
            }
            // CreateDWord/Word/Byte/Bit/QWordField(source, index, name)
            _ => {
                let buf = self.buf_shared(f)?;
                let at = self.int_term(f)? as usize;
                let p = f.path()?;
                let (scale, bits) = match op {
                    0x8A => (8, 32),
                    0x8B => (8, 16),
                    0x8C => (8, 8),
                    0x8D => (1, 1),
                    _ => (8, 64),
                };
                self.make_buf_field(f, &p, buf, at.saturating_mul(scale), bits, false)?;
            }
        }
        Ok(Flow::Next)
    }

    fn make_buf_field(&mut self, f: &Frame, p: &Path, buf: Bytes, bit: usize, bits: usize, raw: bool) -> R<()> {
        if bits == 0 || bit.saturating_add(bits) > buf.borrow().len() * 8 {
            return err(format!("field {} is outside its buffer", p.show()));
        }
        self.create(f, p, Object::BufField(Rc::new(BufField { buf, bit, bits, raw })))?;
        Ok(())
    }

    /// Run a block with another scope.
    fn inside(&mut self, f: &mut Frame, scope: NodeId, end: usize) -> R<Flow> {
        let was = core::mem::replace(&mut f.scope, scope);
        let r = self.block(f, end);
        f.scope = was;
        r
    }

    /// Statements that name something (0x5B opcodes).
    #[inline(never)]
    fn declare_ext(&mut self, f: &mut Frame) -> R<Flow> {
        f.pc += 1;
        let op = f.byte()?;
        match op {
            0x01 => {
                let p = f.path()?;
                f.byte()?;
                self.create(f, &p, Object::Mutex)?;
            }
            0x02 => {
                let p = f.path()?;
                self.create(f, &p, Object::Event(Rc::new(Cell::new(0))))?;
            }
            // CreateField(source, bit, bits, name)
            0x13 => {
                let buf = self.buf_shared(f)?;
                let at = self.int_term(f)? as usize;
                let n = self.int_term(f)? as usize;
                let p = f.path()?;
                self.make_buf_field(f, &p, buf, at, n, true)?;
            }
            0x80 => {
                let p = f.path()?;
                let space = f.byte()?;
                let base = self.int_term(f)?;
                let len = self.int_term(f)?;
                let node = f.scope;
                self.create(f, &p, Object::Region(Rc::new(Region { space, base, len, node, pci: Cell::new(None) })))?;
            }
            0x81 | 0x86 | 0x87 => self.fields(f, op)?,
            // Device, Processor, PowerResource, ThermalZone
            _ => {
                let end = f.package()?;
                let p = f.path()?;
                let (skip, o) = match op {
                    0x82 => (0, Object::Device),
                    0x83 => (6, Object::Processor),
                    0x84 => (3, Object::Power),
                    _ => (0, Object::Thermal),
                };
                f.uint(skip)?;
                let id = match self.create(f, &p, o) {
                    Ok(id) => id,
                    Err(e) => {
                        f.pc = end;
                        return Err(e);
                    }
                };
                return self.inside(f, id, end);
            }
        }
        Ok(Flow::Next)
    }

    fn named_field(&self, f: &Frame, p: &Path) -> R<Rc<Field>> {
        match self.resolve(f.scope, p).map(|id| self.object(id)) {
            Some(Object::Field(x)) => Ok(x),
            _ => err(format!("no field {}", p.show())),
        }
    }

    /// Field, IndexField and BankField, with their lists of names.
    fn fields(&mut self, f: &mut Frame, op: u8) -> R<()> {
        let end = f.package()?;
        let first = f.path()?;
        let region = |s: &Self, f: &Frame| match s.resolve(f.scope, &first).map(|id| s.object(id)) {
            Some(Object::Region(r)) => Ok(r),
            _ => err(format!("no region {}", first.show())),
        };
        let unit: R<Unit> = match op {
            0x81 => region(self, f).map(Unit::Region),
            0x86 => {
                let data = f.path()?;
                self.named_field(f, &first).and_then(|i| Ok(Unit::Index(i, self.named_field(f, &data)?)))
            }
            _ => {
                let bank = f.path()?;
                let v = self.int_term(f)?;
                region(self, f).and_then(|r| Ok(Unit::Bank(r, self.named_field(f, &bank)?, v)))
            }
        };
        let unit = match unit {
            Ok(u) => u,
            Err(e) => {
                f.pc = end;
                return Err(e);
            }
        };
        let flags = f.byte()?;
        let mut access = flags & 0xF;
        let mut bit = 0u64;
        while f.pc < end {
            match f.peek()? {
                0x00 => {
                    f.pc += 1;
                    bit += f.length()? as u64;
                }
                0x01 => {
                    f.pc += 1;
                    access = f.byte()? & 0xF;
                    f.byte()?;
                }
                0x02 => {
                    f.pc += 1;
                    // Connection: a name or a buffer. Only for buses not here.
                    if f.peek()? == 0x11 { self.term(f).map(|_| ())? } else { f.path().map(|_| ())? }
                }
                0x03 => {
                    f.pc += 1;
                    access = f.byte()? & 0xF;
                    f.uint(2)?;
                }
                _ => {
                    let name = f.seg()?;
                    let bits = f.length()? as u64;
                    let unit = match &unit {
                        Unit::Region(r) => Unit::Region(r.clone()),
                        Unit::Bank(r, b, v) => Unit::Bank(r.clone(), b.clone(), *v),
                        Unit::Index(i, d) => Unit::Index(i.clone(), d.clone()),
                    };
                    let field = Field {
                        unit,
                        bit,
                        bits,
                        access: match access {
                            2 => 16,
                            3 => 32,
                            4 => 64,
                            _ => 8,
                        },
                        lock: flags & 0x10 != 0,
                        update: (flags >> 5) & 3,
                    };
                    bit += bits;
                    let p = Path { root: false, up: 0, segs: vec![name] };
                    self.create(f, &p, Object::Field(Rc::new(field)))?;
                }
            }
        }
        f.pc = end;
        Ok(())
    }

    // -----| Terms |-----

    /// Evaluate what is next: a constant, a name (running it if it is a
    /// method), a local or argument, or an operator.
    fn term(&mut self, f: &mut Frame) -> R<Object> {
        let op = f.peek()?;
        if is_name_start(op) {
            return self.name_term(f);
        }
        f.pc += 1;
        Ok(match op {
            0x00 => Object::Int(0),
            0x01 => Object::Int(1),
            0xFF => Object::Int(mask(self.int_bits)),
            0x0A => Object::Int(f.uint(1)?),
            0x0B => Object::Int(f.uint(2)?),
            0x0C => Object::Int(f.uint(4)?),
            0x0E => Object::Int(f.uint(8)?),
            0x0D => {
                let mut s = Vec::new();
                loop {
                    match f.byte()? {
                        0 => break,
                        c => s.push(c),
                    }
                }
                Object::Str(bytes(s))
            }
            0x60..=0x67 => f.locals[(op - 0x60) as usize].borrow().clone(),
            0x68..=0x6E => f.args[(op - 0x68) as usize].borrow().clone(),
            0x11..=0x13 => return self.aggregate(f, op),
            0x5B => {
                let op = f.byte()?;
                return self.ext_op(f, op);
            }
            0x72..=0x85 | 0x90..=0x95 => return self.math(f, op),
            _ => return self.operator(f, op),
        })
    }

    #[inline(never)]
    fn name_term(&mut self, f: &mut Frame) -> R<Object> {
        let p = f.path()?;
        let Some(id) = self.resolve(f.scope, &p) else { return err(format!("no {}", p.show())) };
        let n = match self.object(id) {
            Object::Method(m) => m.args,
            Object::Osi => 1,
            // An alias of a value.
            Object::Ref(Place::Node(to)) => return self.value_of_node(to, &[]),
            _ => 0,
        };
        let mut args = Vec::with_capacity(n);
        for _ in 0..n {
            args.push(self.term(f)?);
        }
        self.value_of_node(id, &args)
    }

    /// Buffer, Package and VarPackage.
    #[inline(never)]
    fn aggregate(&mut self, f: &mut Frame, op: u8) -> R<Object> {
        let end = f.package()?;
        let n = if op == 0x12 { f.byte()? as u64 } else { self.int_term(f)? };
        if n > MAX_BYTES {
            return err("a buffer or package too large");
        }
        if op == 0x11 {
            let mut v = f.code.get(f.pc..end).unwrap_or(&[]).to_vec();
            v.resize((n as usize).max(v.len()), 0);
            f.pc = end;
            return Ok(Object::Buf(bytes(v)));
        }
        let mut v = Vec::new();
        while f.pc < end {
            if is_name_start(f.peek()?) {
                v.push(Object::Path(Rc::new(f.path()?), f.scope));
            } else {
                let o = self.term(f)?;
                v.push(o.copy());
            }
        }
        v.resize((n as usize).max(v.len()), Object::Uninit);
        Ok(Object::Pkg(Rc::new(RefCell::new(v))))
    }

    /// A term's value, with references followed.
    fn value(&mut self, f: &mut Frame) -> R<Object> {
        let o = self.term(f)?;
        self.follow(o)
    }

    fn follow(&mut self, mut o: Object) -> R<Object> {
        for _ in 0..8 {
            o = match o {
                Object::Ref(p) => {
                    let v = self.load_place(&p)?;
                    if let (Place::Node(_), Object::Ref(Place::Node(_))) = (&p, &v) {
                        return Ok(v);
                    }
                    v
                }
                Object::Path(..) => {
                    let v = self.look_up(o);
                    if matches!(v, Object::Ref(_)) {
                        return Ok(v);
                    }
                    v
                }
                o => return Ok(o),
            };
        }
        err("references in a circle")
    }

    /// What is stored at a place (a method is not run).
    fn load_place(&mut self, p: &Place) -> R<Object> {
        match p {
            Place::Node(id) => match self.object(*id) {
                Object::Method(_) | Object::Osi => Ok(Object::Ref(Place::Node(*id))),
                _ => self.value_of_node(*id, &[]),
            },
            Place::Local(s) | Place::Arg(s) => Ok(s.borrow().clone()),
            Place::Byte(b, i) => Ok(Object::Int(b.borrow().get(*i).copied().unwrap_or(0) as u64)),
            Place::Item(v, i) => {
                let o = v.borrow().get(*i).cloned().unwrap_or(Object::Uninit);
                Ok(self.look_up(o))
            }
            Place::Null | Place::Debug => Ok(Object::Uninit),
        }
    }

    fn int_term(&mut self, f: &mut Frame) -> R<u64> {
        let v = self.value(f)?;
        self.to_int(&v)
    }

    /// A buffer operand itself, not a copy: fields are made on it.
    fn buf_shared(&mut self, f: &mut Frame) -> R<Bytes> {
        match self.value(f)? {
            Object::Buf(b) | Object::Str(b) => Ok(b),
            o => err(format!("a {} where a buffer belongs", o.kind())),
        }
    }

    // -----| Conversions |-----

    fn to_int(&self, o: &Object) -> R<u64> {
        let v = match o {
            Object::Int(v) => *v,
            Object::Buf(b) => get_bits(&b.borrow(), 0, self.int_bits as usize),
            Object::Str(s) => {
                let s = s.borrow();
                let s = s.strip_prefix(b"0x").or(s.strip_prefix(b"0X")).unwrap_or(&s);
                s.iter().map_while(|c| (*c as char).to_digit(16)).fold(0u64, |v, d| v << 4 | d as u64)
            }
            o => return err(format!("a {} where a number belongs", o.kind())),
        };
        Ok(v & mask(self.int_bits))
    }

    fn to_buf(&self, o: &Object) -> R<Vec<u8>> {
        match o {
            Object::Int(v) => Ok(v.to_le_bytes()[..self.int_bits as usize / 8].to_vec()),
            Object::Buf(b) => Ok(b.borrow().clone()),
            Object::Str(s) => {
                let mut v = s.borrow().clone();
                v.push(0);
                Ok(v)
            }
            o => err(format!("a {} where a buffer belongs", o.kind())),
        }
    }

    fn to_str(&self, o: &Object) -> R<Vec<u8>> {
        match o {
            Object::Int(v) => Ok(format!("{:0w$X}", v, w = self.int_bits as usize / 4).into_bytes()),
            Object::Str(s) => Ok(s.borrow().clone()),
            Object::Buf(b) => {
                let v: Vec<String> = b.borrow().iter().map(|x| format!("{:02X}", x)).collect();
                Ok(v.join(" ").into_bytes())
            }
            o => err(format!("a {} where a string belongs", o.kind())),
        }
    }

    // -----| Storing |-----

    /// A store's target, or what RefOf, SizeOf and the like name. None if it
    /// is a name that doesn't exist.
    #[inline(never)]
    fn place(&mut self, f: &mut Frame) -> R<Option<Place>> {
        let op = f.peek()?;
        if is_name_start(op) {
            let p = f.path()?;
            let Some(id) = self.resolve(f.scope, &p) else { return Ok(None) };
            return Ok(Some(match self.object(id) {
                Object::Ref(Place::Node(to)) => Place::Node(to),
                _ => Place::Node(id),
            }));
        }
        Ok(Some(match op {
            0x00 => {
                f.pc += 1;
                Place::Null
            }
            0x60..=0x67 => {
                f.pc += 1;
                Place::Local(f.locals[(op - 0x60) as usize].clone())
            }
            0x68..=0x6E => {
                f.pc += 1;
                Place::Arg(f.args[(op - 0x68) as usize].clone())
            }
            0x5B if f.code.get(f.pc + 1) == Some(&0x31) => {
                f.pc += 2;
                Place::Debug
            }
            _ => match self.term(f)? {
                Object::Ref(p) => p,
                o => Place::Local(Rc::new(RefCell::new(o))),
            },
        }))
    }

    fn target(&mut self, f: &mut Frame) -> R<Place> {
        let at = f.pc;
        match self.place(f)? {
            Some(p) => Ok(p),
            None => {
                f.pc = at;
                let p = f.path()?;
                err(format!("no {} to store to", p.show()))
            }
        }
    }

    fn store(&mut self, to: &Place, v: &Object) -> R<()> {
        match to {
            Place::Null => Ok(()),
            Place::Debug => {
                let s = match v {
                    Object::Str(_) => v.text().unwrap_or_default(),
                    Object::Int(n) => format!("{:#x}", n),
                    o => String::from(o.kind()),
                };
                self.host.log(&format!("debug: {}", s));
                Ok(())
            }
            Place::Local(s) => {
                let v = v.copy();
                *s.borrow_mut() = v;
                Ok(())
            }
            Place::Arg(s) => {
                let held = s.borrow().clone();
                if let Object::Ref(p) = held {
                    if !matches!(p, Place::Arg(_)) {
                        return self.store(&p, v);
                    }
                }
                let v = v.copy();
                *s.borrow_mut() = v;
                Ok(())
            }
            Place::Byte(b, i) => {
                let n = self.to_int(v)? as u8;
                if let Some(x) = b.borrow_mut().get_mut(*i) {
                    *x = n;
                }
                Ok(())
            }
            Place::Item(p, i) => {
                let v = v.copy();
                if let Some(x) = p.borrow_mut().get_mut(*i) {
                    *x = v;
                }
                Ok(())
            }
            Place::Node(id) => self.store_node(*id, v),
        }
    }

    /// A store to a named object keeps its type.
    #[inline(never)]
    fn store_node(&mut self, id: NodeId, v: &Object) -> R<()> {
        let new = match self.object(id) {
            Object::Field(f) => return self.write_field(&f, v),
            Object::BufField(f) => {
                let src = if f.bits <= 64 && !matches!(v, Object::Buf(_)) { self.to_int(v)?.to_le_bytes().to_vec() } else { self.to_buf(v)? };
                let mut b = f.buf.borrow_mut();
                let mut at = 0;
                while at < f.bits {
                    let n = (f.bits - at).min(64);
                    set_bits(&mut b, f.bit + at, n, get_bits(&src, at, n));
                    at += n;
                }
                return Ok(());
            }
            Object::Int(_) => Object::Int(self.to_int(v)?),
            Object::Str(_) => Object::Str(bytes(self.to_str(v)?)),
            Object::Buf(b) => {
                // In place: fields may be on it. An empty one takes the size.
                let src = self.to_buf(v)?;
                let mut b = b.borrow_mut();
                let n = if b.is_empty() { src.len() } else { b.len() };
                b.clear();
                b.extend(src.iter().take(n));
                b.resize(n, 0);
                return Ok(());
            }
            Object::Pkg(_) | Object::Uninit | Object::Ref(_) => v.copy(),
            o => return err(format!("a store to a {} ({})", o.kind(), self.path_of(id))),
        };
        self.nodes[id].obj = new;
        Ok(())
    }

    // -----| Fields |-----

    fn lock_global(&mut self, take: bool) -> R<()> {
        if take {
            if self.global_lock == 0 {
                self.host.global_lock(true)?;
            }
            self.global_lock += 1;
        } else if self.global_lock > 0 {
            self.global_lock -= 1;
            if self.global_lock == 0 {
                self.host.global_lock(false)?;
            }
        }
        Ok(())
    }

    /// The function a PCI configuration region belongs to, from the `_ADR`s
    /// between it and the host bridge (whose bus is `_BBN`).
    fn pci_function(&mut self, r: &Region) -> R<u64> {
        if let Some(a) = r.pci.get() {
            return Ok(a);
        }
        let mut path = Vec::new();
        let mut at = r.node;
        let mut bus = 0;
        while at != 0 {
            if self.is_device(at) {
                if self.is_a(at, "PNP0A03") || self.is_a(at, "PNP0A08") {
                    if let Some(id) = self.child(at, "_BBN") {
                        let v = self.value_of_node(id, &[])?;
                        bus = self.to_int(&v)?;
                    }
                    break;
                }
                let Some(id) = self.child(at, "_ADR") else { return err(format!("{} has no _ADR", self.path_of(at))) };
                let v = self.value_of_node(id, &[])?;
                path.push(self.to_int(&v)?);
            }
            at = self.nodes[at].parent;
        }
        let mut addr = bus << 20;
        while let Some(a) = path.pop() {
            addr = bus << 20 | ((a >> 16) & 0x1F) << 15 | (a & 7) << 12;
            if !path.is_empty() {
                // A bridge: the bus behind it.
                bus = self.host.read(PCI, addr | 0x19, 8)?;
                if bus == 0 || bus == 0xFF {
                    // No bridge there, or nothing behind it. Asked again
                    // next time: it may be set up by then.
                    return Ok(NO_FUNCTION);
                }
            }
        }
        r.pci.set(Some(addr));
        Ok(addr)
    }

    fn region_access(&mut self, r: &Region, at: u64, bits: u32, write: Option<u64>) -> R<u64> {
        if at >= r.len {
            return err(format!("offset {:#x} outside a region of {:#x} bytes", at, r.len));
        }
        let addr = match r.space {
            PCI => match self.pci_function(r)? {
                // As the hardware answers for a function that isn't there.
                NO_FUNCTION => return Ok(mask(bits)),
                a => a | ((r.base + at) & 0xFFF),
            },
            _ => r.base.wrapping_add(at),
        };
        match write {
            Some(v) => self.host.write(r.space, addr, bits, v).map(|_| 0),
            None => self.host.read(r.space, addr, bits),
        }
    }

    fn unit_access(&mut self, x: &Field, at: u64, write: Option<u64>) -> R<u64> {
        match &x.unit {
            Unit::Region(r) => self.region_access(r, at, x.access, write),
            Unit::Bank(r, bank, v) => {
                self.write_field(bank, &Object::Int(*v))?;
                self.region_access(r, at, x.access, write)
            }
            Unit::Index(index, data) => {
                self.write_field(index, &Object::Int(at))?;
                match write {
                    Some(v) => self.write_field(data, &Object::Int(v)).map(|_| 0),
                    None => {
                        let v = self.read_field(data)?;
                        self.to_int(&v)
                    }
                }
            }
        }
    }

    #[inline(never)]
    fn read_field(&mut self, x: &Field) -> R<Object> {
        if x.lock {
            self.lock_global(true)?;
        }
        let r = self.read_units(x);
        if x.lock {
            self.lock_global(false)?;
        }
        let v = r?;
        Ok(if x.bits <= self.int_bits as u64 { Object::Int(get_bits(&v, 0, x.bits as usize)) } else { Object::Buf(bytes(v)) })
    }

    fn read_units(&mut self, x: &Field) -> R<Vec<u8>> {
        let mut out = vec![0u8; x.bits.div_ceil(8) as usize];
        let a = x.access as u64;
        let mut done = 0;
        while done < x.bits {
            let bit = x.bit + done;
            let (unit, skip) = (bit / a, bit % a);
            let n = (a - skip).min(x.bits - done);
            let v = self.unit_access(x, unit * a / 8, None)?;
            set_bits(&mut out, done as usize, n as usize, v >> skip);
            done += n;
        }
        Ok(out)
    }

    #[inline(never)]
    fn write_field(&mut self, x: &Field, v: &Object) -> R<()> {
        let src = match v {
            Object::Buf(_) | Object::Str(_) => self.to_buf(v)?,
            o => self.to_int(o)?.to_le_bytes().to_vec(),
        };
        if x.lock {
            self.lock_global(true)?;
        }
        let r = self.write_units(x, &src);
        if x.lock {
            self.lock_global(false)?;
        }
        r
    }

    fn write_units(&mut self, x: &Field, src: &[u8]) -> R<()> {
        let a = x.access as u64;
        let mut done = 0;
        while done < x.bits {
            let bit = x.bit + done;
            let (unit, skip) = (bit / a, bit % a);
            let n = (a - skip).min(x.bits - done);
            let mut v = get_bits(src, done as usize, n as usize) << skip;
            if n < a {
                let ours = mask(n as u32) << skip;
                let rest = match x.update {
                    1 => mask(a as u32),
                    2 => 0,
                    _ => self.unit_access(x, unit * a / 8, None)?,
                };
                v |= rest & !ours;
            }
            self.unit_access(x, unit * a / 8, Some(v))?;
            done += n;
        }
        Ok(())
    }

    fn read_buf_field(&self, x: &BufField) -> Object {
        let b = x.buf.borrow();
        if !x.raw || x.bits <= self.int_bits as usize {
            return Object::Int(get_bits(&b, x.bit, x.bits.min(64)) & mask(self.int_bits));
        }
        let mut out = vec![0u8; x.bits.div_ceil(8)];
        let mut at = 0;
        while at < x.bits {
            let n = (x.bits - at).min(64);
            set_bits(&mut out, at, n, get_bits(&b, x.bit + at, n));
            at += n;
        }
        Object::Buf(bytes(out))
    }

    // -----| Operators |-----

    /// Arithmetic, logic and comparisons.
    #[inline(never)]
    fn math(&mut self, f: &mut Frame, op: u8) -> R<Object> {
        let width = self.int_bits;
        let all = mask(width);
        let truth = |b: bool| Object::Int(if b { all } else { 0 });
        match op {
            // Concatenate, and of resource templates
            0x73 | 0x84 => {
                let (a, b) = (self.value(f)?, self.value(f)?);
                let to = self.target(f)?;
                let r = if op == 0x84 {
                    // Each without its end tag (2 bytes), then one end tag.
                    let mut v = Vec::new();
                    for o in [&a, &b] {
                        let x = self.to_buf(o)?;
                        v.extend_from_slice(&x[..x.len().saturating_sub(2)]);
                    }
                    v.extend_from_slice(&[0x79, 0]);
                    Object::Buf(bytes(v))
                } else {
                    match &a {
                        Object::Str(_) => {
                            let mut v = self.to_str(&a)?;
                            v.extend(self.to_str(&b)?);
                            Object::Str(bytes(v))
                        }
                        _ => {
                            let mut v = self.to_buf(&a)?;
                            v.extend(match &a {
                                Object::Int(_) => self.to_buf(&Object::Int(self.to_int(&b)?))?,
                                _ => self.to_buf(&b)?,
                            });
                            Object::Buf(bytes(v))
                        }
                    }
                };
                self.store(&to, &r)?;
                Ok(r)
            }
            // Increment, Decrement
            0x75 | 0x76 => {
                let to = self.target(f)?;
                let v = self.load_place(&to)?;
                let v = self.follow(v)?;
                let v = self.to_int(&v)?;
                let r = Object::Int(if op == 0x75 { v.wrapping_add(1) } else { v.wrapping_sub(1) } & all);
                self.store(&to, &r)?;
                Ok(r)
            }
            0x78 => {
                let (a, b) = (self.int_term(f)?, self.int_term(f)?);
                let (rem, quot) = (self.target(f)?, self.target(f)?);
                if b == 0 {
                    return err("a division by zero");
                }
                self.store(&rem, &Object::Int(a % b))?;
                let q = Object::Int(a / b);
                self.store(&quot, &q)?;
                Ok(q)
            }
            // Not, FindSetLeftBit, FindSetRightBit
            0x80..=0x82 => {
                let a = self.int_term(f)?;
                let to = self.target(f)?;
                let r = Object::Int(match op {
                    0x80 => !a & all,
                    0x81 => 64 - a.leading_zeros() as u64,
                    _ if a == 0 => 0,
                    _ => a.trailing_zeros() as u64 + 1,
                });
                self.store(&to, &r)?;
                Ok(r)
            }
            0x83 => {
                let o = match self.term(f)? {
                    // A string names an object.
                    Object::Str(s) => {
                        let name: String = s.borrow().iter().map(|c| *c as char).collect();
                        match self.resolve(f.scope, &parse_path(&name)) {
                            Some(id) => Object::Ref(Place::Node(id)),
                            None => return err(format!("no {}", name)),
                        }
                    }
                    o => o,
                };
                match o {
                    Object::Ref(p) => self.load_place(&p),
                    o => self.follow(o),
                }
            }
            0x90 | 0x91 => {
                let (a, b) = (self.int_term(f)?, self.int_term(f)?);
                Ok(truth(if op == 0x90 { a != 0 && b != 0 } else { a != 0 || b != 0 }))
            }
            0x92 => {
                let a = self.int_term(f)?;
                Ok(truth(a == 0))
            }
            0x93..=0x95 => {
                let (a, b) = (self.value(f)?, self.value(f)?);
                let o = self.compare(&a, &b)?;
                Ok(truth(match op {
                    0x93 => o.is_eq(),
                    0x94 => o.is_gt(),
                    _ => o.is_lt(),
                }))
            }
            // Two numbers and a target
            _ => {
                let (a, b) = (self.int_term(f)?, self.int_term(f)?);
                let to = self.target(f)?;
                let r = match op {
                    0x72 => a.wrapping_add(b),
                    0x74 => a.wrapping_sub(b),
                    0x77 => a.wrapping_mul(b),
                    0x79 => if b >= width as u64 { 0 } else { a << b },
                    0x7A => if b >= width as u64 { 0 } else { a >> b },
                    0x7B => a & b,
                    0x7C => !(a & b),
                    0x7D => a | b,
                    0x7E => !(a | b),
                    0x7F => a ^ b,
                    0x85 if b == 0 => return err("a division by zero"),
                    0x85 => a % b,
                    _ => return err(format!("unknown operator {:#04x}", op)),
                };
                let r = Object::Int(r & all);
                self.store(&to, &r)?;
                Ok(r)
            }
        }
    }

    fn compare(&self, a: &Object, b: &Object) -> R<core::cmp::Ordering> {
        Ok(match a {
            Object::Str(x) => x.borrow().as_slice().cmp(&self.to_str(b)?),
            Object::Buf(x) => x.borrow().as_slice().cmp(&self.to_buf(b)?),
            _ => self.to_int(a)?.cmp(&self.to_int(b)?),
        })
    }

    #[inline(never)]
    fn operator(&mut self, f: &mut Frame, op: u8) -> R<Object> {
        match op {
            // Store, CopyObject
            0x70 | 0x9D => {
                let v = self.term(f)?;
                let to = self.target(f)?;
                if let (0x9D, Place::Node(id)) = (op, &to) {
                    if !matches!(self.object(*id), Object::Field(_) | Object::BufField(_)) {
                        self.nodes[*id].obj = v.copy();
                        return Ok(v);
                    }
                }
                self.store(&to, &v)?;
                Ok(v)
            }
            0x71 => {
                let at = self.target(f)?;
                Ok(Object::Ref(at))
            }
            0x86 => {
                let to = self.target(f)?;
                let code = self.int_term(f)?;
                let mut o = Object::Ref(to);
                // Through a local or argument that holds the device.
                for _ in 0..4 {
                    match &o {
                        Object::Ref(Place::Node(id)) => {
                            if self.notifies.len() < 256 {
                                self.notifies.push((*id, code));
                            }
                            break;
                        }
                        Object::Ref(p) => o = self.load_place(&p.clone())?,
                        _ => break,
                    }
                }
                Ok(Object::Uninit)
            }
            // SizeOf, ObjectType
            0x87 | 0x8E => {
                let at = self.target(f)?;
                if let (0x8E, Place::Node(id)) = (op, &at) {
                    let n = match self.object(*id) {
                        Object::Field(_) => 5,
                        Object::BufField(_) => 14,
                        Object::Device => 6,
                        Object::Event(_) => 7,
                        Object::Method(_) | Object::Osi => 8,
                        Object::Mutex => 9,
                        Object::Region(_) => 10,
                        Object::Power => 11,
                        Object::Processor => 12,
                        Object::Thermal => 13,
                        _ => 0,
                    };
                    if n != 0 {
                        return Ok(Object::Int(n));
                    }
                }
                let v = self.load_place(&at)?;
                let v = self.follow(v)?;
                Ok(Object::Int(match (op, &v) {
                    (0x87, Object::Str(b) | Object::Buf(b)) => b.borrow().len() as u64,
                    (0x87, Object::Pkg(p)) => p.borrow().len() as u64,
                    (0x87, o) => return err(format!("the size of a {}", o.kind())),
                    (_, Object::Int(_)) => 1,
                    (_, Object::Str(_)) => 2,
                    (_, Object::Buf(_)) => 3,
                    (_, Object::Pkg(_)) => 4,
                    _ => 0,
                }))
            }
            0x88 => {
                let v = self.value(f)?;
                let i = self.int_term(f)? as usize;
                let to = self.target(f)?;
                let (len, at) = match v {
                    Object::Buf(b) | Object::Str(b) => (b.borrow().len(), Place::Byte(b.clone(), i)),
                    Object::Pkg(p) => (p.borrow().len(), Place::Item(p.clone(), i)),
                    o => return err(format!("an index into a {}", o.kind())),
                };
                if i >= len {
                    return err(format!("index {} of {}", i, len));
                }
                let r = Object::Ref(at);
                self.store(&to, &r)?;
                Ok(r)
            }
            0x89 => self.match_op(f),
            0x96..=0x99 => {
                let v = self.value(f)?;
                let to = self.target(f)?;
                let list = |b: &[u8], hex: bool| {
                    let v: Vec<String> = b.iter().map(|x| if hex { format!("{:#04X}", x).replace("0X", "0x") } else { format!("{}", x) }).collect();
                    v.join(",").into_bytes()
                };
                let r = match (op, &v) {
                    (0x96, _) => Object::Buf(bytes(self.to_buf(&v)?)),
                    (0x99, Object::Str(s)) => {
                        let s = s.borrow();
                        let hex = s.starts_with(b"0x") || s.starts_with(b"0X");
                        if hex {
                            Object::Int(self.to_int(&v)?)
                        } else {
                            let n = s.iter().map_while(|c| (*c as char).to_digit(10)).fold(0u64, |v, d| v.wrapping_mul(10).wrapping_add(d as u64));
                            Object::Int(n & mask(self.int_bits))
                        }
                    }
                    (0x99, _) => Object::Int(self.to_int(&v)?),
                    (_, Object::Str(_)) => v.copy(),
                    (_, Object::Buf(b)) => Object::Str(bytes(list(&b.borrow(), op == 0x98))),
                    (0x97, _) => Object::Str(bytes(format!("{}", self.to_int(&v)?).into_bytes())),
                    _ => Object::Str(bytes(self.to_str(&v)?)),
                };
                self.store(&to, &r)?;
                Ok(r)
            }
            // ToString(buffer, length, target)
            0x9C => {
                let v = self.value(f)?;
                let n = self.int_term(f)? as usize;
                let to = self.target(f)?;
                let b = self.to_buf(&v)?;
                let r = Object::Str(bytes(b.into_iter().take(n).take_while(|c| *c != 0).collect()));
                self.store(&to, &r)?;
                Ok(r)
            }
            // Mid(source, index, length, target)
            0x9E => {
                let v = self.value(f)?;
                let (i, n) = (self.int_term(f)? as usize, self.int_term(f)? as usize);
                let to = self.target(f)?;
                let is_str = matches!(v, Object::Str(_));
                let b = if is_str { self.to_str(&v)? } else { self.to_buf(&v)? };
                let part = bytes(b.into_iter().skip(i).take(n).collect());
                let r = if is_str { Object::Str(part) } else { Object::Buf(part) };
                self.store(&to, &r)?;
                Ok(r)
            }
            _ => err(format!("unknown opcode {:#04x}", op)),
        }
    }

    /// Match(package, op, value, op, value, start)
    fn match_op(&mut self, f: &mut Frame) -> R<Object> {
        let Object::Pkg(p) = self.value(f)? else { return err("Match on something not a package") };
        let op1 = f.byte()?;
        let a = self.value(f)?;
        let op2 = f.byte()?;
        let b = self.value(f)?;
        let start = self.int_term(f)? as usize;
        let items = p.borrow().clone();
        for (i, o) in items.into_iter().enumerate().skip(start) {
            let o = self.follow(o)?;
            let test = |s: &Self, op: u8, v: &Object| -> bool {
                if op == 0 {
                    return true;
                }
                let Ok(c) = s.compare(&o, v) else { return false };
                match op {
                    1 => c.is_eq(),
                    2 => c.is_le(),
                    3 => c.is_lt(),
                    4 => c.is_ge(),
                    _ => c.is_gt(),
                }
            };
            if test(self, op1, &a) && test(self, op2, &b) {
                return Ok(Object::Int(i as u64));
            }
        }
        Ok(Object::Int(mask(self.int_bits)))
    }

    #[inline(never)]
    fn ext_op(&mut self, f: &mut Frame, op: u8) -> R<Object> {
        let is_global = |s: &Self, p: &Place| matches!(p, Place::Node(id) if s.nodes.get(*id).is_some_and(|n| n.parent == 0 && &n.name == b"_GL_"));
        match op {
            // CondRefOf
            0x12 => {
                let at = self.place(f)?;
                let to = self.target(f)?;
                match at {
                    Some(p) => {
                        self.store(&to, &Object::Ref(p))?;
                        Ok(Object::Int(mask(self.int_bits)))
                    }
                    None => Ok(Object::Int(0)),
                }
            }
            0x21 => {
                let us = self.int_term(f)?;
                self.host.stall_us(us.min(1000));
                Ok(Object::Uninit)
            }
            0x22 => {
                let ms = self.int_term(f)?;
                self.host.sleep_ms(ms.min(MAX_MS));
                Ok(Object::Uninit)
            }
            // Acquire(mutex, timeout): always had, 0.
            0x23 => {
                let m = self.target(f)?;
                f.uint(2)?;
                if is_global(self, &m) {
                    self.lock_global(true)?;
                }
                Ok(Object::Int(0))
            }
            0x27 => {
                let m = self.target(f)?;
                if is_global(self, &m) {
                    self.lock_global(false)?;
                }
                Ok(Object::Uninit)
            }
            // Signal, Reset, Wait
            0x24..=0x26 => {
                let at = self.target(f)?;
                if op == 0x25 {
                    self.int_term(f)?;
                }
                let Place::Node(id) = at else { return err("not an event") };
                let Object::Event(n) = self.object(id) else { return err("not an event") };
                match op {
                    0x24 => n.set(n.get() + 1),
                    0x26 => n.set(0),
                    _ if n.get() > 0 => {
                        n.set(n.get() - 1);
                        return Ok(Object::Int(0));
                    }
                    _ => return Ok(Object::Int(mask(self.int_bits))),
                }
                Ok(Object::Uninit)
            }
            // FromBCD, ToBCD
            0x28 | 0x29 => {
                let v = self.int_term(f)?;
                let to = self.target(f)?;
                let (from, into) = if op == 0x28 { (16, 10u64) } else { (10, 16) };
                let (mut v, mut r, mut scale) = (v, 0u64, 1u64);
                while v != 0 {
                    r = r.wrapping_add((v % from).wrapping_mul(scale));
                    v /= from;
                    scale = scale.wrapping_mul(into);
                }
                let r = Object::Int(r & mask(self.int_bits));
                self.store(&to, &r)?;
                Ok(r)
            }
            0x30 => Ok(Object::Int(2)),
            0x31 => Ok(Object::Uninit),
            0x32 => {
                let kind = f.byte()?;
                let code = f.uint(4)?;
                let arg = self.int_term(f)?;
                err(format!("the firmware reports a fatal error ({:#x}, {:#x}, {:#x})", kind, code, arg))
            }
            0x33 => {
                let t = self.host.now_us().wrapping_mul(10);
                Ok(Object::Int(t & mask(self.int_bits)))
            }
            _ => err(format!("opcode 5b {:02x} is not supported", op)),
        }
    }
}
