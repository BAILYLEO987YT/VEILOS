//! cmd.exe: the part of VEILOS's Terminal that knows Windows' commands and
//! batch files (WIN32_DESIGN.md, "The Terminal and cmd.exe"). The Terminal's
//! window has it run a line at a time; programs that want a shell (VS Code)
//! start it and get the Terminal's commands from it. Written from what
//! Microsoft's documentation says of the commands; what a line means is in
//! lang.rs, the commands are in commands.rs and Windows' calls in sys.rs.

#![no_std]
#![no_main]

extern crate alloc;

mod commands;
#[path = "../../dllrt.rs"]
#[allow(dead_code)]
mod dllrt;
mod lang;
mod sys;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use lang::{Node, Redirect, Test, To, Wrong};

/// Where one line of the Terminal's leaves PUSHD's folders for the next (a
/// name that SET doesn't show; "|" can't be in a folder's).
const PUSHED: &str = "=Pushed";

/// Where the owner may put Windows' cmd.exe (src/gui/open_with.rs, own_cmd).
const ADDED: &str = "C:\\cmd.exe";

/// A batch file that calls itself for ever is stopped here.
const DEEP: usize = 200;

/// A batch file being run.
struct Batch {
    text: Vec<String>,
    at: usize,
    /// %0, %1, ...
    args: Vec<String>,
    /// Its whole path.
    path: String,
    /// What SETLOCAL kept: the variables, the folder, whether !x! counts.
    kept: Vec<(Vec<String>, String, bool)>,
    /// It has ended, by a GOTO to a label that isn't there.
    over: bool,
}

pub struct Shell {
    batch: Vec<Batch>,
    echo: bool,
    /// !NAME! is looked up as a command runs.
    late: bool,
    pub level: i32,
    /// Handles for input, output and errors.
    pub std: [u64; 3],
    pushed: Vec<String>,
    interactive: bool,
    /// It runs one line, typed in the Terminal's window.
    line: bool,
    deep: usize,
}

/// What happens after a command.
#[derive(PartialEq)]
pub enum Next {
    On,
    /// The batch file goes on at a label.
    Jump,
    /// The batch file, or a CALLed part of it, ends.
    Return,
    /// cmd.exe does.
    Exit,
}

struct Lookup<'a>(&'a Shell);
impl lang::Names for Lookup<'_> {
    fn get(&self, name: &str) -> Option<String> {
        self.0.variable(name)
    }
    fn argument(&self, n: usize) -> Option<String> {
        self.0.batch.last()?.args.get(n).cloned()
    }
    fn all(&self) -> String {
        self.0.batch.last().map(|b| b.args.iter().skip(1).cloned().collect::<Vec<_>>().join(" ")).unwrap_or_default()
    }
    fn modified(&self, how: &str, value: &str) -> String {
        // %~dp0 is the batch file's place, however it was called.
        let own = self.0.batch.last().filter(|b| b.args.first().is_some_and(|a| a == value) && !how.is_empty());
        sys::modified(how, own.map_or(value, |b| &b.path))
    }
    fn batch(&self) -> bool {
        !self.0.batch.is_empty()
    }
}

impl Shell {
    pub fn variable(&self, name: &str) -> Option<String> {
        if let Some(v) = sys::get(name) {
            return Some(v);
        }
        Some(match name.to_ascii_uppercase().as_str() {
            "CD" => sys::folder(),
            "ERRORLEVEL" => self.level.to_string(),
            "DATE" => sys::date(sys::now()),
            "TIME" => format!("{}.00", sys::time(sys::now(), true)),
            "RANDOM" => (sys::random() & 0x7FFF).to_string(),
            "CMDEXTVERSION" => String::from("2"),
            _ => return None,
        })
    }

    pub fn out(&self, s: &str) {
        sys::write(self.std[1], s);
    }
    pub fn line(&self, s: &str) {
        sys::write(self.std[1], &format!("{s}\r\n"));
    }
    /// Say what's wrong; the errorlevel.
    pub fn wrong(&mut self, s: &str) -> i32 {
        sys::write(self.std[2], &format!("{s}\r\n"));
        1
    }

    /// It isn't a batch file's command.
    pub fn at_prompt(&self) -> bool {
        (self.interactive || self.line) && self.batch.is_empty()
    }

    fn prompt(&self) -> String {
        let how = sys::get("PROMPT").unwrap_or(String::from("$P$G"));
        let mut out = String::new();
        let mut c = how.chars();
        while let Some(x) = c.next() {
            if x != '$' {
                out.push(x);
                continue;
            }
            match c.next().map(|c| c.to_ascii_uppercase()) {
                Some('P') => out.push_str(&sys::folder()),
                Some('G') => out.push('>'),
                Some('L') => out.push('<'),
                Some('B') => out.push('|'),
                Some('A') => out.push('&'),
                Some('Q') => out.push('='),
                Some('S') => out.push(' '),
                Some('C') => out.push('('),
                Some('F') => out.push(')'),
                Some('_') => out.push_str("\r\n"),
                Some('E') => out.push('\x1b'),
                Some('H') => out.push('\x08'),
                Some('D') => out.push_str(&sys::date(sys::now())),
                Some('T') => out.push_str(&sys::time(sys::now(), true)),
                Some('V') => out.push_str(commands::NAME),
                Some('N') => out.extend(sys::folder().chars().next()),
                Some('+') => out.extend(self.pushed.iter().map(|_| '+')),
                Some('$') => out.push('$'),
                _ => {}
            }
        }
        out
    }

    /// Read what goes together, a line or more, from `next`, and run it.
    /// None at the end.
    fn step(&mut self, next: &mut dyn FnMut(&mut Shell, bool) -> Option<String>) -> Option<Next> {
        let mut text = String::new();
        loop {
            let more = !text.is_empty();
            let Some(line) = next(self, more) else {
                if more {
                    self.level = self.wrong("A bracket is open at the end.");
                    return Some(if self.batch.is_empty() { Next::On } else { Next::Exit });
                }
                return None;
            };
            let line = line.trim_end_matches(['\r', '\n']);
            if !more && line.trim_start().starts_with(':') {
                return Some(Next::On); // A label.
            }
            let goes_on = line.chars().rev().take_while(|&c| c == '^').count() % 2 == 1;
            text.push_str(&lang::expand(line, &Lookup(self)));
            if goes_on {
                text.push('\n');
                continue;
            }
            match lang::parse(&text) {
                Err(Wrong::More) => text.push('\n'),
                Err(Wrong::Here(at)) => {
                    self.level = self.wrong(&if at.is_empty() { String::from("The command isn't complete.") } else { format!("{at} was unexpected at this time.") });
                    return Some(if self.batch.is_empty() { Next::On } else { Next::Exit });
                }
                Ok(node) => {
                    if self.echo && !self.batch.is_empty() && !matches!(node, Node::Quiet(_) | Node::Nothing) {
                        let p = self.prompt();
                        self.line(&format!("\r\n{p}{}", text.trim()));
                    }
                    return Some(self.run(&node));
                }
            }
        }
    }

    /// Run a batch file, or from a line of the one that's running.
    fn batch(&mut self, b: Batch) -> Next {
        if self.batch.len() >= DEEP {
            self.level = self.wrong("Too many batch files are inside each other.");
            return Next::Exit;
        }
        let mine = self.batch.len();
        self.batch.push(b);
        let end = loop {
            let mut next = |s: &mut Shell, _| {
                let b = s.batch.last_mut()?;
                b.at += 1;
                b.text.get(b.at - 1).filter(|_| !b.over).cloned()
            };
            match self.step(&mut next) {
                None | Some(Next::Return) => break Next::On,
                Some(Next::Exit) => break Next::Exit,
                Some(Next::On | Next::Jump) => {}
            }
        };
        while self.batch.last().is_some_and(|b| !b.kept.is_empty()) {
            self.end_local();
        }
        self.batch.truncate(mine);
        end
    }
    /// `path` is there. `args` as they were written.
    fn batch_file(&mut self, path: &str, name: &str, args: &str) -> Next {
        let Some(raw) = sys::read_file(path) else {
            self.level = self.wrong("The batch file can't be read.");
            return Next::On;
        };
        let text = String::from_utf8_lossy(raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&raw)).lines().map(String::from).collect();
        let mut all = alloc::vec![String::from(name)];
        all.extend(lang::words(args));
        self.batch(Batch { text, at: 0, args: all, path: String::from(path), kept: Vec::new(), over: false })
    }

    /// GOTO: the line after the label, looking on from here and then from the
    /// start.
    fn find(&self, label: &str) -> Option<usize> {
        let b = self.batch.last()?;
        let n = b.text.len();
        (0..n).map(|i| (b.at + i) % n).find(|&i| {
            let t = b.text[i].trim_start();
            t.strip_prefix(':').is_some_and(|t| t.trim_start().split([' ', '\t', ':', '&', '|', '<', '>', '=', ',', ';']).next().is_some_and(|t| t.eq_ignore_ascii_case(label)))
        })
    }
    fn end_local(&mut self) {
        let Some((vars, folder, late)) = self.batch.last_mut().and_then(|b| b.kept.pop()) else { return };
        for v in sys::variables() {
            if let Some((name, _)) = v[1..].split_once('=').filter(|_| !v.starts_with('=')) {
                sys::set(&format!("{}{name}", &v[..1]), None);
            }
        }
        for v in &vars {
            // (The first character may be a "=" of its own.)
            let first = v.chars().next().map_or(0, |c| c.len_utf8());
            if let Some((name, value)) = v[first..].split_once('=') {
                sys::set(&format!("{}{name}", &v[..first]), Some(value));
            }
        }
        sys::set_folder(&folder);
        self.late = late;
    }

    // -----| running what a line says |-----

    fn run(&mut self, node: &Node) -> Next {
        if self.deep > 100 {
            self.level = self.wrong("The commands are too deep inside each other.");
            return Next::Exit;
        }
        if sys::stopped() {
            self.level = 0xC000_013Au32 as i32; // STATUS_CONTROL_C_EXIT
            return Next::Exit;
        }
        self.deep += 1;
        let next = self.run_one(node);
        self.deep -= 1;
        next
    }
    fn run_one(&mut self, node: &Node) -> Next {
        match node {
            Node::Nothing => Next::On,
            Node::Quiet(n) => self.run(n),
            Node::Simple(text, to) => self.with(to, |s| s.simple(text)),
            Node::Group(n, to) => self.with(to, |s| s.run(n)),
            Node::All(list) => {
                for n in list {
                    let next = self.run(n);
                    if next != Next::On {
                        return next;
                    }
                }
                Next::On
            }
            Node::And(a, b) | Node::Or(a, b) => {
                let next = self.run(a);
                if next != Next::On || (self.level == 0) != matches!(node, Node::And(..)) {
                    return next;
                }
                self.run(b)
            }
            Node::Pipe(a, b) => {
                self.level = self.pipe(a, b);
                Next::On
            }
            Node::If { not, fold, test, yes, no } => {
                let is = self.holds(test, *fold);
                self.run(if is != *not { yes } else { no })
            }
            Node::For { kind, options, var, set, body } => self.each(kind, options, *var, set, body),
        }
    }

    /// Run `what` with its input and output where `to` says.
    fn with(&mut self, to: &[Redirect], what: impl FnOnce(&mut Shell) -> Next) -> Next {
        let before = self.std;
        let mut opened = Vec::new();
        for r in to {
            let h = match &r.to {
                To::Same(n) => self.std.get(*n as usize).copied(),
                To::Read(f) | To::Write(f) | To::Append(f) => {
                    let name = lang::unquote(&self.late_text(f));
                    let h = sys::open(&name, matches!(r.to, To::Read(_)), matches!(r.to, To::Append(_)));
                    opened.extend(h);
                    h
                }
            };
            let Some(h) = h else {
                self.std = before;
                self.level = self.wrong(&sys::why(sys::last()));
                opened.into_iter().for_each(sys::close);
                return Next::On;
            };
            if let Some(s) = self.std.get_mut(r.fd as usize) {
                *s = h;
            }
        }
        let next = what(self);
        self.std = before;
        opened.into_iter().for_each(sys::close);
        next
    }

    /// With each !NAME! looked up, after SETLOCAL ENABLEDELAYEDEXPANSION.
    fn late_text(&self, s: &str) -> String {
        if !self.late || !s.contains('!') {
            return String::from(s);
        }
        let mut out = String::new();
        let mut rest = s;
        while let Some(a) = rest.find('!') {
            out.push_str(&rest[..a]);
            let Some(n) = rest[a + 1..].find('!') else {
                rest = &rest[a + 1..];
                break;
            };
            out.push_str(&lang::variable(&rest[a + 1..a + 1 + n], &Lookup(self)).unwrap_or_default());
            rest = &rest[a + n + 2..];
        }
        out + rest
    }

    fn holds(&mut self, test: &Test, fold: bool) -> bool {
        match test {
            Test::Exists(f) => {
                let f = lang::unquote(&self.late_text(f));
                if f.contains(['*', '?']) { !sys::list(&f).is_empty() } else { sys::attributes(f.trim_end_matches(['\\', '/'])).or_else(|| sys::attributes(&f)).is_some() }
            }
            Test::Defined(n) => self.variable(n).is_some(),
            Test::Level(n) => lang::number(&self.late_text(n)).is_some_and(|n| self.level >= n),
            Test::Compare(a, how, b) => {
                let (a, b) = (self.late_text(a), self.late_text(b));
                let order = match (lang::number(&a), lang::number(&b)) {
                    (Some(x), Some(y)) if how != "==" => x.cmp(&y),
                    _ if fold => a.to_lowercase().cmp(&b.to_lowercase()),
                    _ => a.cmp(&b),
                };
                match how.as_str() {
                    "==" | "EQU" => order.is_eq(),
                    "NEQ" => order.is_ne(),
                    "LSS" => order.is_lt(),
                    "LEQ" => order.is_le(),
                    "GTR" => order.is_gt(),
                    _ => order.is_ge(),
                }
            }
        }
    }

    fn each(&mut self, kind: &str, options: &str, var: char, set: &str, body: &Node) -> Next {
        let set = self.late_text(set);
        let mut items: Vec<Vec<(char, String)>> = Vec::new();
        let one = |v: String| alloc::vec![(var, v)];
        match kind {
            "/L" => {
                let n: Vec<i64> = lang::words(&set).iter().map(|w| lang::number(w).unwrap_or(0) as i64).collect();
                let (from, step, to) = (n.first().copied().unwrap_or(0), n.get(1).copied().unwrap_or(0), n.get(2).copied().unwrap_or(0));
                let mut i = from;
                while if step >= 0 { i <= to } else { i >= to } {
                    match self.run(&lang::put(body, &one(i.to_string()), &sys::modified)) {
                        Next::On => {}
                        next => return next,
                    }
                    i += step;
                }
                return Next::On;
            }
            "/F" => match self.read_for(options, var, &set) {
                Ok(list) => items = list,
                Err(e) => {
                    self.level = self.wrong(&e);
                    return Next::On;
                }
            },
            _ => {
                let mut roots = alloc::vec![String::new()];
                if kind == "/R" {
                    let root = lang::unquote(options);
                    roots = commands::folders_under(&sys::full(if root.is_empty() { "." } else { &root }));
                }
                for root in &roots {
                    for w in lang::words(&set) {
                        let place = if root.is_empty() { w.clone() } else { sys::join(root, &lang::unquote(&w)) };
                        if !w.contains(['*', '?']) {
                            items.push(one(place));
                            continue;
                        }
                        let place = lang::unquote(&place);
                        let folder = place.rfind(['\\', '/', ':']).map_or("", |i| &place[..=i]);
                        items.extend(sys::list(&place).into_iter().filter(|f| f.is_folder() == (kind == "/D")).map(|f| one(format!("{folder}{}", f.name))));
                    }
                }
            }
        }
        for vars in items {
            match self.run(&lang::put(body, &vars, &sys::modified)) {
                Next::On => {}
                next => return next,
            }
        }
        Next::On
    }

    /// FOR /F: each line's words, for the variables from `var` on.
    fn read_for(&mut self, options: &str, var: char, set: &str) -> Result<Vec<Vec<(char, String)>>, String> {
        let o = options.trim_matches('"');
        let (mut delims, mut eol, mut skip, mut tokens, mut back) = (String::from(" \t"), Some(';'), 0usize, String::from("1"), false);
        let mut rest = o.trim_start();
        while !rest.is_empty() {
            let word = rest.split(' ').next().unwrap_or("");
            let mut used = word.len();
            let low = word.to_ascii_lowercase();
            if low == "usebackq" {
                back = true;
            } else if low.starts_with("delims=") {
                // Up to the next option, or the end: a space may be one.
                let after = &rest[7..];
                let end = if word.len() == 7 && after.len() > 1 && after[1..].starts_with(|c: char| c.is_ascii_alphabetic()) { 1 } else if after.trim_start_matches(|c| c != ' ').trim().is_empty() { after.len() } else { word.len() - 7 };
                delims = String::from(&after[..end]);
                used = 7 + end;
            } else if low.starts_with("eol=") {
                eol = rest[4..].chars().next();
                used = 4 + eol.map_or(0, |c| c.len_utf8());
            } else if let Some(n) = low.strip_prefix("skip=") {
                skip = n.parse().unwrap_or(0);
            } else if let Some(t) = low.strip_prefix("tokens=") {
                tokens = String::from(t);
            } else {
                return Err(format!("{word} isn't an option of FOR /F."));
            }
            rest = rest[used..].trim_start();
        }
        let s = set.trim();
        let inside = |q: char| s.strip_prefix(q).and_then(|s| s.strip_suffix(q));
        let text = if let Some(c) = inside(if back { '`' } else { '\'' }) {
            let (_, out) = self.capture(c);
            out
        } else if let Some(t) = inside(if back { '\'' } else { '"' }) {
            String::from(t)
        } else {
            let mut all = String::new();
            for f in lang::words(s) {
                let f = lang::unquote(&f);
                let raw = sys::read_file(&f).ok_or_else(|| format!("The system cannot find the file {f}."))?;
                all.push_str(&String::from_utf8_lossy(&raw));
                all.push('\n');
            }
            all
        };
        // "1,3-5*": which words, and whether the rest goes in one more.
        let (list, star) = tokens.strip_suffix('*').map_or((tokens.as_str(), false), |t| (t, true));
        let mut which: Vec<usize> = Vec::new();
        for part in list.split(',').filter(|p| !p.is_empty()) {
            let (a, b) = part.split_once('-').unwrap_or((part, part));
            let (a, b) = (a.parse().unwrap_or(0usize), b.parse().unwrap_or(0usize));
            which.extend((a..=b.min(31)).filter(|&n| n > 0));
        }
        which.sort();
        which.dedup();
        let mut out = Vec::new();
        for line in text.lines().skip(skip) {
            if line.is_empty() || (eol.is_some() && line.chars().next() == eol) {
                continue;
            }
            let (mut words, mut left) = (Vec::new(), line.trim_start_matches(|c| delims.contains(c)));
            let most = which.last().copied().unwrap_or(0);
            while !left.is_empty() && words.len() < most {
                let end = left.find(|c| delims.contains(c)).unwrap_or(left.len());
                words.push(&left[..end]);
                left = left[end..].trim_start_matches(|c| delims.contains(c));
            }
            if words.is_empty() && !(star && !left.is_empty()) {
                continue;
            }
            let mut vars = Vec::new();
            let mut name = var;
            for value in which.iter().map(|&n| words.get(n - 1).copied().unwrap_or("")).chain(star.then_some(left)) {
                vars.push((name, String::from(value)));
                name = char::from_u32(name as u32 + 1).unwrap_or(name);
            }
            out.push(vars);
        }
        Ok(out)
    }

    // -----| other programs |-----

    /// Another cmd.exe for `text`.
    fn child(&self, text: &str, std: [u64; 3]) -> Option<u64> {
        let me = sys::own_path();
        let late = if self.late { "/v:on " } else { "" };
        sys::start(&me, &format!("\"{me}\" /d {late}/s /c \"{text}\""), std, false).map(|p| p.0)
    }
    fn pipe(&mut self, a: &str, b: &str) -> i32 {
        let Some((read, write)) = sys::pipe() else { return self.wrong(&sys::why(sys::last())) };
        // (Neither is to hold the other's end: the reader would wait for ever.)
        sys::keep(read, true);
        let first = self.child(a, [self.std[0], write, self.std[2]]);
        sys::close(write);
        sys::keep(read, false);
        let second = self.child(b, [read, self.std[1], self.std[2]]);
        sys::close(read);
        first.map(sys::wait);
        match second {
            Some(p) => sys::wait(p),
            None => self.wrong(&sys::why(sys::last())),
        }
    }
    /// What a command writes.
    fn capture(&mut self, text: &str) -> (i32, String) {
        let Some((read, write)) = sys::pipe() else { return (1, String::new()) };
        sys::keep(read, true);
        let p = self.child(text, [self.std[0], write, self.std[2]]);
        sys::close(write);
        let raw = sys::read_all(read);
        sys::close(read);
        (p.map_or(1, sys::wait), String::from_utf8_lossy(&raw).into_owned())
    }

    fn simple(&mut self, text: &str) -> Next {
        let text = self.late_text(text);
        let (name, rest) = lang::split_command(&text);
        if name.is_empty() {
            return Next::On;
        }
        self.command(&name, &rest, false)
    }
    fn command(&mut self, name: &str, rest: &str, called: bool) -> Next {
        let arg = rest.trim();
        match name.to_ascii_lowercase().as_str() {
            "call" => {
                // Its %s are looked up once more.
                let text = lang::expand(rest, &Lookup(self));
                let (name, rest) = lang::split_command(&text);
                if let Some(label) = name.strip_prefix(':') {
                    let Some(at) = self.find(label) else {
                        self.level = self.wrong(&format!("The system cannot find the batch label specified - {label}"));
                        return Next::On;
                    };
                    let b = &self.batch[self.batch.len() - 1];
                    let mut args = alloc::vec![name.clone()];
                    args.extend(lang::words(&rest));
                    let part = Batch { text: b.text.clone(), at: at + 1, args, path: b.path.clone(), kept: Vec::new(), over: false };
                    return self.batch(part);
                }
                if name.is_empty() { Next::On } else { self.command(&name, &rest, true) }
            }
            "goto" if !self.batch.is_empty() => {
                let label = arg.trim_start_matches(':').split([' ', '\t', ':']).next().unwrap_or("");
                if arg.eq_ignore_ascii_case(":eof") {
                    return Next::Return;
                }
                match self.find(label) {
                    Some(at) => {
                        self.batch.last_mut().unwrap().at = at + 1;
                        Next::Jump
                    }
                    None => {
                        // The file is over, but not this line: npm's own batch
                        // files end so, with the program after a "||".
                        self.level = self.wrong(&format!("The system cannot find the batch label specified - {label}"));
                        while self.batch.last().is_some_and(|b| !b.kept.is_empty()) {
                            self.end_local();
                        }
                        self.batch.last_mut().unwrap().over = true;
                        Next::On
                    }
                }
            }
            "goto" => Next::On,
            "exit" => {
                let w = lang::words(rest);
                let part = w.first().is_some_and(|w| w.eq_ignore_ascii_case("/b"));
                if let Some(n) = w.get(part as usize).and_then(|n| lang::number(n)) {
                    self.level = n;
                }
                if part && !self.batch.is_empty() { Next::Return } else { Next::Exit }
            }
            "shift" => {
                if let Some(b) = self.batch.last_mut() {
                    let from = arg.strip_prefix('/').and_then(|n| n.parse().ok()).unwrap_or(0usize);
                    if from < b.args.len() {
                        b.args.remove(from);
                    }
                }
                Next::On
            }
            "setlocal" => {
                let now = (sys::variables(), sys::folder(), self.late);
                if let Some(b) = self.batch.last_mut() {
                    b.kept.push(now);
                    for w in lang::words(rest) {
                        match w.to_ascii_lowercase().as_str() {
                            "enabledelayedexpansion" => self.late = true,
                            "disabledelayedexpansion" => self.late = false,
                            _ => {}
                        }
                    }
                }
                self.level = 0;
                Next::On
            }
            "endlocal" => {
                self.end_local();
                Next::On
            }
            "echo" => {
                match arg.to_ascii_lowercase().as_str() {
                    "on" => self.echo = true,
                    "off" => self.echo = false,
                    "" if !rest.starts_with(['.', ':', '/', '\\', '(', '+', ',', ';', '=']) => self.line(if self.echo { "ECHO is on." } else { "ECHO is off." }),
                    // One character after the name isn't written.
                    _ => {
                        let mut c = rest.chars();
                        c.next();
                        self.line(c.as_str());
                    }
                }
                Next::On
            }
            "pushd" => {
                let was = sys::folder();
                if !arg.is_empty() {
                    if sys::set_folder(&lang::unquote(arg)) {
                        self.pushed.push(was);
                        self.level = 0;
                    } else {
                        self.level = self.wrong("The system cannot find the path specified.");
                    }
                }
                Next::On
            }
            "popd" => {
                if let Some(f) = self.pushed.pop() {
                    sys::set_folder(&f);
                }
                Next::On
            }
            low => {
                if let Some(level) = commands::run(self, low, rest) {
                    self.level = level;
                    return Next::On;
                }
                self.program(name, rest, called)
            }
        }
    }

    fn program(&mut self, name: &str, rest: &str, called: bool) -> Next {
        // "C:" goes to a drive, and there's one.
        if name.len() == 2 && name.ends_with(':') {
            self.level = if name.eq_ignore_ascii_case("c:") { 0 } else { self.wrong("The system cannot find the drive specified.") };
            return Next::On;
        }
        let Some(path) = sys::find_program(name) else {
            match sys::veilos(&format!("{name}{rest}")) {
                sys::Told::Said(s) => {
                    self.out(&s);
                    self.level = 0;
                    return Next::On;
                }
                sys::Told::NotHere => {
                    self.level = self.wrong(&format!("{name}{rest}: only in the Terminal's own window, typed by itself"));
                    return Next::On;
                }
                sys::Told::NoSuch => {}
            }
            self.level = self.wrong(&format!("'{name}' is not recognized as an internal or external command,\r\noperable program or batch file."));
            self.level = if self.batch.is_empty() { 1 } else { 9009 };
            return Next::On;
        };
        let low = path.to_ascii_lowercase();
        if low.ends_with(".bat") || low.ends_with(".cmd") {
            let inside = !self.batch.is_empty();
            let next = self.batch_file(&path, name, rest);
            // One batch file started by another without CALL doesn't come back.
            return if next == Next::On && inside && !called { Next::Return } else { next };
        }
        if !low.ends_with(".exe") && !low.ends_with(".com") {
            self.level = if sys::open_document(&path) { 0 } else { self.wrong(&sys::why(sys::last())) };
            return Next::On;
        }
        let command = if name.contains(' ') { format!("\"{name}\"{rest}") } else { format!("{name}{rest}") };
        self.level = match sys::start(&path, &command, self.std, false) {
            // At the prompt, a program with windows isn't waited for.
            Some((p, _)) if self.at_prompt() && sys::has_windows(&path) => {
                sys::close(p);
                0
            }
            Some((p, _)) => sys::wait(p),
            None => self.wrong(&sys::why(sys::last())),
        };
        Next::On
    }

    fn prompt_loop(&mut self) {
        loop {
            let mut next = |s: &mut Shell, more: bool| {
                if more {
                    s.out("More? ");
                } else {
                    let p = s.prompt();
                    s.out(&format!("\r\n{p}"));
                }
                sys::read_line(s.std[0])
            };
            sys::go_on();
            let end = if self.echo { self.step(&mut next) } else { self.step(&mut |s, _| sys::read_line(s.std[0])) };
            if matches!(end, None | Some(Next::Exit)) && !sys::stopped() {
                return;
            }
        }
    }
}

#[no_mangle]
pub extern "C" fn start() -> ! {
    let mut shell = Shell { batch: Vec::new(), echo: true, late: false, level: 0, std: sys::handles(), pushed: Vec::new(), interactive: false, line: false, deep: 0 };
    let before = sys::variables();
    if let Some(level) = sys::terminals_line() {
        shell.line = true;
        shell.level = level;
        shell.pushed = sys::get(PUSHED).map(|p| p.split('|').filter(|f| !f.is_empty()).map(String::from).collect()).unwrap_or_default();
    }
    let line = sys::command_line();
    // After its own name: switches, then /C or /K and the command as it is.
    let quoted = line.starts_with('"');
    let mut rest = if quoted { line[1..].split_once('"').map_or("", |r| r.1) } else { line.split_once([' ', '\t']).map_or("", |r| r.1) }.trim_start();
    let mut command: Option<(bool, String)> = None;
    let mut strip = false;
    let powershell = sys::own_path().to_ascii_lowercase().ends_with("\\powershell.exe");
    if powershell {
        // The same program where Windows has PowerShell, which VEILOS hasn't:
        // what opens a terminal with it (VS Code) gets a command prompt, and
        // what gives it something to do hears that it can't.
        let what = |w: &String| w.starts_with(['-', '/']) && ["c", "command", "f", "file", "e", "ec", "enc", "encodedcommand"].contains(&&*w[1..].to_ascii_lowercase());
        let given = lang::words(rest);
        if given.iter().any(what) && !given.iter().any(|w| w.eq_ignore_ascii_case("-noexit")) {
            shell.wrong("PowerShell isn't part of VEILOS, so this command can't run.");
            sys::exit(1)
        }
        rest = "";
        // Windows' cmd.exe, if the owner has added it, before this.
        if let Some((p, _)) = sys::attributes(ADDED).and_then(|_| sys::start(ADDED, &format!("\"{ADDED}\""), shell.std, false)) {
            sys::mind_ctrl_c();
            sys::exit(sys::wait(p) as u32)
        }
    }
    while let Some(r) = rest.strip_prefix('/') {
        let low = r.chars().next().map(|c| c.to_ascii_lowercase());
        let end = r.find([' ', '\t', '/']).unwrap_or(r.len());
        match low {
            Some(k @ ('c' | 'k' | 'r')) => {
                command = Some((k == 'k', String::from(r[1..].trim_start())));
                break;
            }
            Some('s') => strip = true,
            Some('q') => shell.echo = false,
            Some('v') => shell.late = !r[..end].to_ascii_lowercase().ends_with(":off"),
            Some('?') => {
                commands::run(&mut shell, "help", "");
                sys::exit(0)
            }
            _ => {}
        }
        rest = r[end..].trim_start();
    }
    sys::mind_ctrl_c();
    let mut stay = true;
    if let Some((keep, mut c)) = command {
        stay = keep;
        // Quotes around it all come off, unless it's one program's name.
        if c.starts_with('"') {
            let one = !strip && c.matches('"').count() == 2 && !c.contains(['&', '<', '>', '(', ')', '@', '^', '|']) && c[1..].split_once('"').is_some_and(|(n, _)| n.contains(' ') && sys::find_program(n).is_some());
            if !one {
                if let Some(last) = c.rfind('"').filter(|&i| i > 0) {
                    c.remove(last);
                }
                c.remove(0);
            }
        }
        shell.interactive = keep;
        let mut given = Some(c);
        let next = shell.step(&mut |_, _| given.take());
        stay &= next != Some(Next::Exit);
    } else {
        shell.line(&format!("{} [version {}]", commands::NAME, env!("CARGO_PKG_VERSION")));
        shell.line(if powershell { "PowerShell isn't part of VEILOS: this is the Terminal. HELP lists its commands." } else { "Type HELP for commands" });
    }
    if stay {
        shell.interactive = sys::is_console(shell.std[0]);
        shell.prompt_loop();
    }
    if shell.line {
        let pushed = shell.pushed.join("|");
        if !pushed.is_empty() || sys::get(PUSHED).is_some() {
            sys::set(PUSHED, (!pushed.is_empty()).then_some(&pushed));
        }
        sys::leave(&before);
    }
    sys::exit(shell.level as u32)
}
