//! The language of command lines and batch files: what %...% stands for, and
//! what a line says. It only reads: main.rs does what it says.
//!
//! Lines come from anybody's files. No calls out: it is tested and fuzzed on
//! the host (tools/hosttests).

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

/// How deep commands may be inside each other.
const DEEP: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub struct Redirect {
    /// Which handle: 0 in, 1 out, 2 errors.
    pub fd: u8,
    pub to: To,
}
#[derive(Clone, Debug, PartialEq)]
pub enum To {
    Read(String),
    Write(String),
    Append(String),
    /// Where another one goes: "2>&1".
    Same(u8),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Test {
    Exists(String),
    Defined(String),
    Level(String),
    /// Left, EQU and so on or "==", right.
    Compare(String, String, String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Nothing,
    /// A command and what follows it, as written but for the carets.
    Simple(String, Vec<Redirect>),
    /// "@": it isn't shown.
    Quiet(Box<Node>),
    Group(Box<Node>, Vec<Redirect>),
    /// a & b & c
    All(Vec<Node>),
    /// a && b, a || b
    And(Box<Node>, Box<Node>),
    Or(Box<Node>, Box<Node>),
    /// a | b, as they are written: each runs in a process of its own.
    Pipe(String, String),
    If { not: bool, fold: bool, test: Test, yes: Box<Node>, no: Box<Node> },
    /// The switch ("", "/D", "/R", "/L", "/F"), what follows it, the
    /// variable, what's in the brackets, and what to do.
    For { kind: String, options: String, var: char, set: String, body: Box<Node> },
}

#[derive(Debug, PartialEq)]
pub enum Wrong {
    /// A bracket is open: the next line goes on.
    More,
    /// It makes no sense from here on.
    Here(String),
}

// -----| %...% |-----

/// What a line's %s are looked up in.
pub trait Names {
    fn get(&self, name: &str) -> Option<String>;
    /// %0 to %9; None outside a batch file.
    fn argument(&self, n: usize) -> Option<String>;
    /// %*
    fn all(&self) -> String;
    /// %~dp0 and so on: the modifiers, and the argument.
    fn modified(&self, how: &str, value: &str) -> String;
    /// In a batch file "%%" is a "%", and a name that isn't set is nothing.
    fn batch(&self) -> bool;
}

pub fn expand(line: &str, names: &dyn Names) -> String {
    let c: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        if c[i] != '%' {
            out.push(c[i]);
            i += 1;
            continue;
        }
        if names.batch() {
            match c.get(i + 1) {
                Some('%') => {
                    out.push('%');
                    i += 2;
                    continue;
                }
                Some('*') => {
                    out.push_str(&names.all());
                    i += 2;
                    continue;
                }
                Some(d) if d.is_ascii_digit() => {
                    out.push_str(&names.argument(*d as usize - '0' as usize).unwrap_or_default());
                    i += 2;
                    continue;
                }
                Some('~') => {
                    let n = c[i + 2..].iter().take_while(|c| c.is_ascii_alphabetic()).count();
                    if let Some(d) = c.get(i + 2 + n).and_then(|d| d.to_digit(10)) {
                        let how: String = c[i + 2..i + 2 + n].iter().collect();
                        let value = names.argument(d as usize).unwrap_or_default();
                        out.push_str(&names.modified(&how, &value));
                        i += 3 + n;
                        continue;
                    }
                }
                _ => {}
            }
        }
        let Some(n) = c[i + 1..].iter().position(|&c| c == '%') else {
            if !names.batch() {
                out.push('%');
            }
            i += 1;
            continue;
        };
        let inside: String = c[i + 1..i + 1 + n].iter().collect();
        match variable(&inside, names) {
            Some(v) => out.push_str(&v),
            None if names.batch() => {}
            None => {
                // It stays, and its second "%" may start another.
                out.push('%');
                out.push_str(&inside);
                i += 1 + n;
                continue;
            }
        }
        i += 2 + n;
    }
    out
}

/// NAME, NAME:~from,count or NAME:this=that.
pub fn variable(inside: &str, names: &dyn Names) -> Option<String> {
    if inside.is_empty() {
        return None;
    }
    let Some((name, how)) = inside.split_once(':') else { return names.get(inside) };
    let value = names.get(name)?;
    if let Some(part) = how.strip_prefix('~') {
        let c: Vec<char> = value.chars().collect();
        let (from, count) = part.split_once(',').map_or((part, None), |(a, b)| (a, Some(b)));
        let len = c.len() as i64;
        let from = from.trim().parse::<i64>().unwrap_or(0).clamp(-len, len);
        let from = if from < 0 { len + from } else { from };
        let end = match count.map(|n| n.trim().parse::<i64>().unwrap_or(0).clamp(-len, len)) {
            None => len,
            Some(n) if n < 0 => len + n,
            Some(n) => (from + n).min(len),
        };
        return Some(if end > from { c[from as usize..end as usize].iter().collect() } else { String::new() });
    }
    let (this, that) = how.split_once('=')?;
    let (upto, this) = this.strip_prefix('*').map_or((false, this), |t| (true, t));
    if this.is_empty() {
        return Some(value);
    }
    let mut out = String::new();
    let mut rest = value.as_str();
    while let Some(at) = find_fold(rest, this) {
        if !upto {
            out.push_str(&rest[..at.0]);
        }
        out.push_str(that);
        rest = &rest[at.1..];
        if upto {
            break;
        }
    }
    out.push_str(rest);
    Some(out)
}

/// Where `what` is in `s`, whichever case it's in: from and to.
fn find_fold(s: &str, what: &str) -> Option<(usize, usize)> {
    let same = |a: char, b: char| a.to_lowercase().eq(b.to_lowercase());
    s.char_indices().find_map(|(at, _)| {
        let mut it = s[at..].char_indices();
        for w in what.chars() {
            if !it.next().is_some_and(|(_, c)| same(c, w)) {
                return None;
            }
        }
        Some((at, it.next().map_or(s.len(), |(n, _)| at + n)))
    })
}

/// A FOR's variable put in a command: "%i", "%~nxi".
pub fn put(node: &Node, vars: &[(char, String)], modified: &dyn Fn(&str, &str) -> String) -> Node {
    let t = |s: &str| put_text(s, vars, modified);
    let r = |list: &[Redirect]| {
        list.iter()
            .map(|r| Redirect {
                fd: r.fd,
                to: match &r.to {
                    To::Read(s) => To::Read(t(s)),
                    To::Write(s) => To::Write(t(s)),
                    To::Append(s) => To::Append(t(s)),
                    To::Same(n) => To::Same(*n),
                },
            })
            .collect::<Vec<_>>()
    };
    let n = |n: &Node| Box::new(put(n, vars, modified));
    match node {
        Node::Nothing => Node::Nothing,
        Node::Simple(s, l) => Node::Simple(t(s), r(l)),
        Node::Quiet(a) => Node::Quiet(n(a)),
        Node::Group(a, l) => Node::Group(n(a), r(l)),
        Node::All(l) => Node::All(l.iter().map(|n| put(n, vars, modified)).collect()),
        Node::And(a, b) => Node::And(n(a), n(b)),
        Node::Or(a, b) => Node::Or(n(a), n(b)),
        Node::Pipe(a, b) => Node::Pipe(t(a), t(b)),
        Node::If { not, fold, test, yes, no } => Node::If {
            not: *not,
            fold: *fold,
            test: match test {
                Test::Exists(s) => Test::Exists(t(s)),
                Test::Defined(s) => Test::Defined(t(s)),
                Test::Level(s) => Test::Level(t(s)),
                Test::Compare(a, o, b) => Test::Compare(t(a), o.clone(), t(b)),
            },
            yes: n(yes),
            no: n(no),
        },
        Node::For { kind, options, var, set, body } => Node::For { kind: kind.clone(), options: t(options), var: *var, set: t(set), body: n(body) },
    }
}

fn put_text(s: &str, vars: &[(char, String)], modified: &dyn Fn(&str, &str) -> String) -> String {
    let c: Vec<char> = s.chars().collect();
    let value = |v: Option<&char>| v.and_then(|v| vars.iter().find(|x| x.0 == *v)).map(|x| x.1.as_str());
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        if c[i] == '%' {
            if let Some(v) = value(c.get(i + 1)) {
                out.push_str(v);
                i += 2;
                continue;
            }
            if c.get(i + 1) == Some(&'~') {
                // The variable is the last letter that is one: "%~nxi".
                let n = c[i + 2..].iter().take_while(|c| c.is_ascii_alphabetic()).count();
                if let Some(k) = (0..n).rev().find(|&k| value(c.get(i + 2 + k)).is_some() && c[i + 2..i + 2 + k].iter().all(|m| "fdpnxsatz".contains(m.to_ascii_lowercase()))) {
                    let how: String = c[i + 2..i + 2 + k].iter().collect();
                    out.push_str(&modified(&how, value(c.get(i + 2 + k)).unwrap_or("")));
                    i += 3 + k;
                    continue;
                }
            }
        }
        out.push(c[i]);
        i += 1;
    }
    out
}

// -----| what a line says |-----

struct Parser {
    c: Vec<char>,
    at: usize,
    /// Open brackets.
    open: usize,
    deep: usize,
}

pub fn parse(text: &str) -> Result<Node, Wrong> {
    let mut p = Parser { c: text.chars().collect(), at: 0, open: 0, deep: 0 };
    let n = p.sequence()?;
    if p.at < p.c.len() { Err(p.here()) } else { Ok(n) }
}

fn space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | ',' | ';' | '=')
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.c.get(self.at).copied()
    }
    fn starts(&self, s: &str) -> bool {
        s.chars().enumerate().all(|(i, x)| self.c.get(self.at + i) == Some(&x))
    }
    fn skip(&mut self) {
        while self.peek().is_some_and(|c| space(c) || (c == '\n' && self.open > 0)) {
            self.at += 1;
        }
    }
    fn blanks(&mut self) {
        while self.peek().is_some_and(space) {
            self.at += 1;
        }
    }
    fn here(&self) -> Wrong {
        if self.at >= self.c.len() && self.open > 0 {
            return Wrong::More;
        }
        Wrong::Here(self.c[self.at.min(self.c.len())..].iter().take_while(|&&c| c != '\n').take(40).collect())
    }
    /// The keyword `w` is next.
    fn word(&self, w: &str) -> bool {
        let n = w.chars().count();
        self.c.len() >= self.at + n
            && self.c[self.at..self.at + n].iter().zip(w.chars()).all(|(a, b)| a.eq_ignore_ascii_case(&b))
            && self.c.get(self.at + n).is_none_or(|&c| space(c) || matches!(c, '\n' | '(' | ')' | '/' | '&' | '|' | '<' | '>'))
    }

    /// Commands with "&" (or, in brackets, line ends) between them.
    fn sequence(&mut self) -> Result<Node, Wrong> {
        self.deep += 1;
        if self.deep > DEEP {
            return Err(Wrong::Here(String::from("(")));
        }
        let mut all: Vec<Node> = Vec::new();
        loop {
            self.skip();
            match self.peek() {
                None | Some(')') => break,
                Some('&') if !self.starts("&&") && !all.is_empty() => {
                    self.at += 1;
                    continue;
                }
                Some('\n') => {
                    self.at += 1;
                    continue;
                }
                _ => all.push(self.either()?),
            }
        }
        self.deep -= 1;
        Ok(joined(all))
    }
    fn either(&mut self) -> Result<Node, Wrong> {
        let mut a = self.both()?;
        let mut n = 0;
        while self.starts("||") {
            n += 1;
            if n > DEEP {
                return Err(self.here());
            }
            self.at += 2;
            a = Node::Or(Box::new(a), Box::new(self.both()?));
        }
        Ok(a)
    }
    fn both(&mut self) -> Result<Node, Wrong> {
        let mut a = self.pipe()?;
        let mut n = 0;
        while self.starts("&&") {
            n += 1;
            if n > DEEP {
                return Err(self.here());
            }
            self.at += 2;
            a = Node::And(Box::new(a), Box::new(self.pipe()?));
        }
        Ok(a)
    }
    fn pipe(&mut self) -> Result<Node, Wrong> {
        self.skip();
        let start = self.at;
        let a = self.command()?;
        self.blanks();
        if self.peek() != Some('|') || self.starts("||") {
            return Ok(a);
        }
        let left: String = self.c[start..self.at].iter().collect();
        self.at += 1;
        self.skip();
        let from = self.at;
        self.deep += 1;
        if self.deep > DEEP {
            return Err(self.here());
        }
        self.pipe()?;
        self.deep -= 1;
        Ok(Node::Pipe(left, self.c[from..self.at].iter().collect()))
    }

    fn command(&mut self) -> Result<Node, Wrong> {
        self.skip();
        match self.peek() {
            None | Some('&' | '|' | ')') => return Err(self.here()),
            _ => {}
        }
        self.deep += 1;
        if self.deep > DEEP {
            return Err(self.here());
        }
        let n = if self.peek() == Some('@') {
            self.at += 1;
            self.blanks();
            if self.peek().is_none_or(|c| c == '\n') { Node::Nothing } else { Node::Quiet(Box::new(self.command()?)) }
        } else if self.peek() == Some('(') {
            self.at += 1;
            self.open += 1;
            let inside = self.sequence()?;
            if self.peek() != Some(')') {
                return Err(self.here());
            }
            self.at += 1;
            self.open -= 1;
            let mut to = Vec::new();
            loop {
                self.blanks();
                if !self.redirect(&mut to)? {
                    break;
                }
            }
            Node::Group(Box::new(inside), to)
        } else if self.word("rem") {
            while self.peek().is_some_and(|c| c != '\n') {
                self.at += 1;
            }
            Node::Nothing
        } else if self.word("if") {
            self.at += 2;
            self.condition()?
        } else if self.word("for") {
            self.at += 3;
            self.each()?
        } else {
            self.simple()?
        };
        self.deep -= 1;
        Ok(n)
    }

    /// A redirection, if one is next.
    fn redirect(&mut self, to: &mut Vec<Redirect>) -> Result<bool, Wrong> {
        let mut at = self.at;
        let digit = self.c.get(at).and_then(|c| c.to_digit(10)).filter(|_| matches!(self.c.get(at + 1), Some('<' | '>')));
        if digit.is_some() {
            at += 1;
        }
        let Some(&way @ ('<' | '>')) = self.c.get(at) else { return Ok(false) };
        self.at = at + 1;
        let fd = digit.unwrap_or((way == '>') as u32) as u8;
        let append = way == '>' && self.peek() == Some('>');
        if append {
            self.at += 1;
        }
        if self.peek() == Some('&') {
            self.at += 1;
            let Some(n) = self.peek().and_then(|c| c.to_digit(10)) else { return Err(self.here()) };
            self.at += 1;
            to.push(Redirect { fd, to: To::Same(n as u8) });
            return Ok(true);
        }
        self.blanks();
        let name = self.text(false);
        if name.is_empty() {
            return Err(self.here());
        }
        to.push(Redirect { fd, to: if way == '<' { To::Read(name) } else if append { To::Append(name) } else { To::Write(name) } });
        Ok(true)
    }

    /// One word: up to a space outside quotes, or (`equals`) an "=".
    fn text(&mut self, equals: bool) -> String {
        let mut out = String::new();
        let mut quoted = false;
        while let Some(c) = self.peek() {
            if c == '\n' || (!quoted && (matches!(c, ' ' | '\t' | '\r' | '&' | '|' | '<' | '>') || (matches!(c, ',' | ';' | '=') && !equals) || (c == ')' && self.open > 0) || (equals && self.starts("==")))) {
                break;
            }
            self.at += 1;
            if c == '"' {
                quoted = !quoted;
            } else if c == '^' && !quoted {
                if let Some(next) = self.peek().filter(|&c| c != '\n') {
                    out.push(next);
                    self.at += 1;
                }
                continue;
            }
            out.push(c);
        }
        out
    }

    fn simple(&mut self) -> Result<Node, Wrong> {
        let mut out = String::new();
        let mut to = Vec::new();
        let mut quoted = false;
        while let Some(c) = self.peek() {
            if c == '\n' {
                break;
            }
            if !quoted {
                if matches!(c, '&' | '|') || (c == ')' && self.open > 0) {
                    break;
                }
                // (A digit is a handle's only as a word of its own.)
                if matches!(c, '<' | '>') || (c.is_ascii_digit() && out.chars().last().is_none_or(space)) {
                    if self.redirect(&mut to)? {
                        continue;
                    }
                }
                if c == '^' {
                    self.at += 1;
                    match self.peek() {
                        // The line goes on in the next one.
                        Some('\n') => self.at += 1,
                        Some(next) => {
                            out.push(next);
                            self.at += 1;
                        }
                        None => {}
                    }
                    continue;
                }
            }
            if c == '"' {
                quoted = !quoted;
            }
            out.push(c);
            self.at += 1;
        }
        if out.ends_with('\r') {
            out.pop();
        }
        Ok(Node::Simple(out, to))
    }

    fn condition(&mut self) -> Result<Node, Wrong> {
        let (mut not, mut fold) = (false, false);
        loop {
            self.skip();
            if self.word("/i") {
                fold = true;
                self.at += 2;
            } else if self.word("not") {
                not = !not;
                self.at += 3;
            } else {
                break;
            }
        }
        let test = if self.c.len() > self.at && self.word("exist") {
            Test::Exists({ self.at += 5; self.blanks(); self.text(false) })
        } else if self.word("defined") {
            Test::Defined({ self.at += 7; self.blanks(); self.text(false) })
        } else if self.word("errorlevel") {
            Test::Level({ self.at += 10; self.blanks(); self.text(false) })
        } else {
            let a = self.text(true);
            while self.peek().is_some_and(|c| matches!(c, ' ' | '\t')) {
                self.at += 1;
            }
            let how = if self.starts("==") {
                self.at += 2;
                String::from("==")
            } else {
                self.text(false).to_ascii_uppercase()
            };
            if !matches!(how.as_str(), "==" | "EQU" | "NEQ" | "LSS" | "LEQ" | "GTR" | "GEQ") {
                return Err(self.here());
            }
            while self.peek().is_some_and(|c| matches!(c, ' ' | '\t')) {
                self.at += 1;
            }
            Test::Compare(a, how, self.text(false))
        };
        let yes = self.command_of_line()?;
        // An ELSE comes after a bracket: without one, the command has it.
        let after = self.at;
        self.blanks();
        let no = if self.word("else") {
            self.at += 4;
            self.command_of_line()?
        } else {
            self.at = after;
            Node::Nothing
        };
        Ok(Node::If { not, fold, test, yes: Box::new(yes), no: Box::new(no) })
    }

    /// The command of an IF, ELSE or FOR, on the same line, with all that's
    /// joined to it.
    fn command_of_line(&mut self) -> Result<Node, Wrong> {
        self.blanks();
        if self.peek() == Some('(') {
            return self.command();
        }
        let first = self.either()?;
        let mut all = alloc::vec![first];
        while self.peek() == Some('&') {
            self.at += 1;
            self.blanks();
            if self.peek().is_none_or(|c| matches!(c, '\n' | ')')) {
                break;
            }
            all.push(self.either()?);
        }
        Ok(joined(all))
    }

    fn each(&mut self) -> Result<Node, Wrong> {
        let (mut kind, mut options) = (String::new(), String::new());
        self.blanks();
        if self.peek() == Some('/') {
            kind = self.text(false).to_ascii_uppercase();
            if !matches!(kind.as_str(), "/D" | "/R" | "/L" | "/F") {
                return Err(self.here());
            }
            self.blanks();
            if self.peek() != Some('%') {
                options = self.text(false);
                self.blanks();
            }
        }
        let var = match (self.peek(), self.c.get(self.at + 1)) {
            (Some('%'), Some(&v)) if !space(v) && v != '\n' => v,
            _ => return Err(self.here()),
        };
        self.at += 2;
        self.blanks();
        if !self.word("in") {
            return Err(self.here());
        }
        self.at += 2;
        self.blanks();
        if self.peek() != Some('(') {
            return Err(self.here());
        }
        self.at += 1;
        let (mut set, mut quoted) = (String::new(), None);
        loop {
            let Some(c) = self.peek() else {
                self.open += 1; // The bracket goes on in the next line.
                return Err(self.here());
            };
            self.at += 1;
            match (c, quoted) {
                (')', None) => break,
                ('"', None) => quoted = Some(c),
                ('\'' | '`', None) if kind == "/F" => quoted = Some(c),
                (_, Some(q)) if q == c => quoted = None,
                ('^', None | Some('\'' | '`')) if self.peek().is_some() => {
                    set.push(self.c[self.at]);
                    self.at += 1;
                    continue;
                }
                _ => {}
            }
            set.push(if c == '\n' { ' ' } else { c });
        }
        self.blanks();
        if !self.word("do") {
            return Err(self.here());
        }
        self.at += 2;
        let body = self.command_of_line()?;
        Ok(Node::For { kind, options, var, set, body: Box::new(body) })
    }
}

fn joined(mut all: Vec<Node>) -> Node {
    match all.len() {
        0 => Node::Nothing,
        1 => all.remove(0),
        _ => Node::All(all),
    }
}

// -----| words |-----

/// What's written, in words: spaces (and, outside quotes, ",;=") between them,
/// quotes kept.
pub fn words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (mut now, mut quoted, mut any) = (String::new(), false, false);
    for c in s.chars() {
        if !quoted && (space(c) || c == '\n') {
            if any {
                out.push(core::mem::take(&mut now));
                any = false;
            }
            continue;
        }
        if c == '"' {
            quoted = !quoted;
        }
        any = true;
        now.push(c);
    }
    if any {
        out.push(now);
    }
    out
}

pub fn unquote(s: &str) -> String {
    s.chars().filter(|&c| c != '"').collect()
}

/// A command's name and the rest: "cd..", "echo.x" and "dir/b" are two words.
pub fn split_command(s: &str) -> (String, String) {
    let s = s.trim_start_matches(space);
    let mut quoted = false;
    let end = s
        .char_indices()
        .find(|&(_, c)| {
            if c == '"' {
                quoted = !quoted;
            }
            !quoted && (space(c) || matches!(c, '\n'))
        })
        .map_or(s.len(), |(i, _)| i);
    let first = &s[..end];
    // Built-in ones end at other signs too.
    for name in ["echo", "cd", "chdir", "dir", "md", "rd", "mkdir", "rmdir", "cls", "type", "del", "set", "call", "start", "exit", "copy", "goto"] {
        let Some(tail) = first.get(name.len()..) else { continue };
        if first[..name.len()].eq_ignore_ascii_case(name) && tail.starts_with(['.', '/', '\\', ':', '(', '+']) {
            // "dir.exe" is a file's name.
            let file = tail.starts_with('.') && !matches!(name, "echo" | "cd" | "chdir");
            if !file {
                return (String::from(name), String::from(&s[name.len()..]));
            }
        }
    }
    (unquote(first), String::from(&s[end..]))
}

/// Does `name` fit `pattern` ("*", "?")?
pub fn fits(name: &str, pattern: &str) -> bool {
    let low = |s: &str| s.chars().flat_map(|c| c.to_lowercase()).collect::<Vec<char>>();
    let (n, p) = (low(name), low(if pattern == "*.*" { "*" } else { pattern }));
    let (mut i, mut j, mut star) = (0, 0, None);
    while i < n.len() {
        if j < p.len() && p[j] == '*' {
            star = Some((j, i));
            j += 1;
        } else if j < p.len() && (p[j] == '?' || p[j] == n[i]) {
            i += 1;
            j += 1;
        } else if let Some((sj, si)) = star {
            (j, i) = (sj + 1, si + 1);
            star = Some((sj, si + 1));
        } else {
            return false;
        }
    }
    p[j..].iter().all(|&c| c == '*')
}

/// SET /A: a sum. Names are what they're set to, or 0; assignments are told
/// to `set`. None if it isn't one.
pub fn sum(s: &str, get: &dyn Fn(&str) -> i32, set: &mut dyn FnMut(&str, i32)) -> Option<i32> {
    struct Sum<'a> {
        c: Vec<char>,
        at: usize,
        deep: usize,
        get: &'a dyn Fn(&str) -> i32,
        set: &'a mut dyn FnMut(&str, i32),
    }
    /// By how loosely they bind.
    const SIGNS: [&[&str]; 6] = [&["|"], &["^"], &["&"], &["<<", ">>"], &["+", "-"], &["*", "/", "%"]];
    fn work(sign: &str, a: i32, b: i32) -> Option<i32> {
        Some(match sign {
            "|" => a | b,
            "^" => a ^ b,
            "&" => a & b,
            "<<" => a.checked_shl(b as u32).unwrap_or(0),
            ">>" => a.checked_shr(b as u32).unwrap_or(a >> 31),
            "+" => a.wrapping_add(b),
            "-" => a.wrapping_sub(b),
            "*" => a.wrapping_mul(b),
            "/" if b != 0 => a.wrapping_div(b),
            "%" if b != 0 => a.wrapping_rem(b),
            _ => return None,
        })
    }
    impl Sum<'_> {
        fn blanks(&mut self) {
            while self.c.get(self.at).is_some_and(|c| c.is_whitespace() || *c == '"') {
                self.at += 1;
            }
        }
        fn name(&mut self) -> Option<String> {
            self.blanks();
            let n = self.c[self.at..].iter().take_while(|c| c.is_alphanumeric() || **c == '_').count();
            if n == 0 || self.c[self.at].is_ascii_digit() {
                return None;
            }
            self.at += n;
            Some(self.c[self.at - n..self.at].iter().collect())
        }
        fn whole(&mut self) -> Option<i32> {
            let start = self.at;
            if let Some(name) = self.name() {
                self.blanks();
                let sign: Option<&str> = SIGNS.iter().flat_map(|s| s.iter()).copied().find(|s| self.next(s) && self.c.get(self.at + s.len()) == Some(&'='));
                let len = sign.map_or(0, |s| s.len());
                if self.c.get(self.at + len) == Some(&'=') {
                    self.at += len + 1;
                    self.deep += 1;
                    let v = if self.deep > DEEP { None } else { self.whole() }?;
                    self.deep -= 1;
                    let v = match sign {
                        Some(s) => work(s, (self.get)(&name), v)?,
                        None => v,
                    };
                    (self.set)(&name, v);
                    return Some(v);
                }
            }
            self.at = start;
            self.level(0)
        }
        fn next(&self, s: &str) -> bool {
            s.chars().enumerate().all(|(i, x)| self.c.get(self.at + i) == Some(&x))
        }
        fn level(&mut self, k: usize) -> Option<i32> {
            let Some(signs) = SIGNS.get(k) else { return self.one() };
            let mut a = self.level(k + 1)?;
            loop {
                self.blanks();
                let Some(s) = signs.iter().find(|s| self.next(s)) else { return Some(a) };
                self.at += s.len();
                let b = self.level(k + 1)?;
                a = work(s, a, b)?;
            }
        }
        fn one(&mut self) -> Option<i32> {
            self.blanks();
            self.deep += 1;
            if self.deep > DEEP {
                return None;
            }
            let v = match self.c.get(self.at)? {
                '(' => {
                    self.at += 1;
                    let v = self.level(0)?;
                    self.blanks();
                    if self.c.get(self.at) != Some(&')') {
                        return None;
                    }
                    self.at += 1;
                    v
                }
                '-' => {
                    self.at += 1;
                    self.one()?.wrapping_neg()
                }
                '+' => {
                    self.at += 1;
                    self.one()?
                }
                '~' => {
                    self.at += 1;
                    !self.one()?
                }
                '!' => {
                    self.at += 1;
                    (self.one()? == 0) as i32
                }
                d if d.is_ascii_digit() => {
                    let n = self.c[self.at..].iter().take_while(|c| c.is_ascii_alphanumeric()).count();
                    let t: String = self.c[self.at..self.at + n].iter().collect();
                    self.at += n;
                    number(&t)?
                }
                _ => {
                    let name = self.name()?;
                    (self.get)(&name)
                }
            };
            self.deep -= 1;
            Some(v)
        }
    }
    let mut p = Sum { c: s.chars().collect(), at: 0, deep: 0, get, set };
    let mut v = p.whole()?;
    loop {
        p.blanks();
        match p.c.get(p.at) {
            None => return Some(v),
            Some(',') => {
                p.at += 1;
                v = p.whole()?;
            }
            _ => return None,
        }
    }
}

/// "12", "0x1F", "017", as SET /A and IF have numbers.
pub fn number(s: &str) -> Option<i32> {
    let (minus, t) = s.strip_prefix('-').map_or((false, s), |t| (true, t));
    let v = if let Some(h) = t.strip_prefix("0x").or(t.strip_prefix("0X")) {
        i64::from_str_radix(h, 16).ok()?
    } else if t.len() > 1 && t.starts_with('0') {
        i64::from_str_radix(t, 8).ok()?
    } else if t.starts_with(|c: char| c.is_ascii_digit()) {
        t.parse::<i64>().ok()?
    } else {
        return None;
    };
    Some(if minus { v.wrapping_neg() } else { v } as i32)
}
