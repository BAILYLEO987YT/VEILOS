//! GLSL's preprocessor and tokens.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use alloc::{format, vec};

pub type Sym = Arc<str>;

#[derive(Clone, PartialEq, Debug)]
pub enum T {
    Id(Sym),
    Int(u32),
    Uint(u32),
    Float(f32),
    P(&'static str),
    Eof,
}

#[derive(Clone, Debug)]
pub struct Tok {
    pub t: T,
    /// Source string number and line.
    pub at: (u32, u32),
}

/// An info log being written.
#[derive(Default)]
pub struct Log {
    pub text: String,
    pub errors: u32,
}

impl Log {
    pub fn error(&mut self, at: (u32, u32), msg: &str) {
        self.errors += 1;
        // A broken shader can go wrong at every line: enough is enough.
        if self.errors <= 50 {
            self.text += &format!("ERROR: {}:{}: {}\n", at.0, at.1, msg);
        }
    }
    pub fn warn(&mut self, at: (u32, u32), msg: &str) {
        if self.text.len() < 1 << 16 {
            self.text += &format!("WARNING: {}:{}: {}\n", at.0, at.1, msg);
        }
    }
}

const PUNCT: &[&str] = &[
    "<<=", ">>=", "++", "--", "<<", ">>", "<=", ">=", "==", "!=", "&&", "||", "^^", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "##", "+", "-", "*",
    "/", "%", "<", ">", "=", "!", "~", "&", "|", "^", "?", ":", ";", ",", ".", "(", ")", "[", "]", "{", "}", "#",
];

/// A preprocessing token: like `T`, but numbers keep their spelling.
#[derive(Clone, Debug, PartialEq)]
enum K {
    Id(Sym),
    Num(Sym),
    P(&'static str),
    Bad(char),
}

#[derive(Clone, Debug)]
struct Pt {
    k: K,
    line: u32,
    /// White space came before it (for `#define F (x)`).
    sp: bool,
}

#[derive(Clone)]
struct Macro {
    params: Option<Vec<Sym>>,
    body: Vec<Pt>,
}

pub struct Unit {
    pub toks: Vec<Tok>,
    pub version: u32,
    /// `#version ... compatibility` (or a version before profiles).
    pub compat: bool,
    pub fragcoord_exts: bool,
    pub explicit_attrib: bool,
}

/// Comments out, continued lines joined; lines of (number, text).
fn lines(src: &str) -> Result<Vec<(u32, String)>, u32> {
    let b: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut line, mut start) = (1u32, 1u32);
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let next = b.get(i + 1).copied().unwrap_or('\0');
        if c == '\\' && (next == '\n' || (next == '\r' && b.get(i + 2) == Some(&'\n'))) {
            i += if next == '\n' { 2 } else { 3 };
            line += 1;
            continue;
        }
        if c == '/' && next == '/' {
            while i < b.len() && b[i] != '\n' && b[i] != '\r' {
                if b[i] == '\\' && b.get(i + 1) == Some(&'\n') {
                    line += 1;
                    i += 1;
                }
                i += 1;
            }
            continue;
        }
        if c == '/' && next == '*' {
            let at = line;
            i += 2;
            loop {
                if i + 1 >= b.len() {
                    return Err(at);
                }
                if b[i] == '*' && b[i + 1] == '/' {
                    i += 2;
                    break;
                }
                if b[i] == '\n' {
                    line += 1;
                }
                i += 1;
            }
            cur.push(' ');
            continue;
        }
        if c == '\n' || c == '\r' {
            i += if c == '\r' && next == '\n' { 2 } else { 1 };
            out.push((start, core::mem::take(&mut cur)));
            line += 1;
            start = line;
            continue;
        }
        cur.push(c);
        i += 1;
    }
    out.push((start, cur));
    Ok(out)
}

fn split(line: u32, s: &str) -> Vec<Pt> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut sp = false;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() || c == 0 {
            sp = true;
            i += 1;
            continue;
        }
        let at = i;
        let k = if c.is_ascii_alphabetic() || c == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            K::Id(s[at..i].into())
        } else if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'.' || b[i] == b'_' || ((b[i] == b'+' || b[i] == b'-') && matches!(b[i - 1], b'e' | b'E') && !s[at..i].starts_with("0x") && !s[at..i].starts_with("0X"))) {
                i += 1;
            }
            K::Num(s[at..i].into())
        } else if let Some(p) = PUNCT.iter().find(|p| s.as_bytes()[i..].starts_with(p.as_bytes())) {
            i += p.len();
            K::P(p)
        } else {
            let ch = s[i..].chars().next().unwrap_or(' ');
            i += ch.len_utf8();
            K::Bad(ch)
        };
        out.push(Pt { k, line, sp });
        sp = false;
    }
    out
}

struct Pp<'a> {
    log: &'a mut Log,
    macros: BTreeMap<Sym, Macro>,
    src: u32,
    version: u32,
    /// Added to a line's number (from #line).
    shift: i64,
}

const EXTENSIONS: &[&str] = &[
    "GL_ARB_texture_rectangle", "GL_ARB_shader_texture_lod", "GL_ARB_draw_buffers", "GL_ARB_uniform_buffer_object", "GL_ARB_explicit_attrib_location",
    "GL_ARB_fragment_coord_conventions", "GL_ARB_draw_instanced", "GL_ARB_shader_bit_encoding",
];

impl Pp<'_> {
    fn err(&mut self, line: u32, msg: &str) {
        let l = (line as i64 + self.shift).max(0) as u32;
        let s = self.src;
        self.log.error((s, l), msg);
    }

    /// Replace macros in `t`.
    fn expand(&mut self, t: Vec<Pt>, hide: &[Sym], depth: u32) -> Vec<Pt> {
        let mut out: Vec<Pt> = Vec::with_capacity(t.len());
        let mut i = 0;
        while i < t.len() {
            if out.len() > 1 << 20 {
                self.err(t[i].line, "macro expansion is too long");
                return out;
            }
            let K::Id(name) = &t[i].k else {
                out.push(t[i].clone());
                i += 1;
                continue;
            };
            let line = t[i].line;
            match &**name {
                "__LINE__" => {
                    let n = (line as i64 + self.shift).max(0);
                    out.push(Pt { k: K::Num(n.to_string().into()), line, sp: t[i].sp });
                    i += 1;
                    continue;
                }
                "__FILE__" => {
                    out.push(Pt { k: K::Num(self.src.to_string().into()), line, sp: t[i].sp });
                    i += 1;
                    continue;
                }
                _ => {}
            }
            let m = if hide.contains(name) || depth > 64 { None } else { self.macros.get(name).cloned() };
            let Some(m) = m else {
                out.push(t[i].clone());
                i += 1;
                continue;
            };
            let mut hidden = hide.to_vec();
            hidden.push(name.clone());
            let mut body = m.body.clone();
            if let Some(params) = &m.params {
                if t.get(i + 1).is_none_or(|n| n.k != K::P("(")) {
                    out.push(t[i].clone());
                    i += 1;
                    continue;
                }
                // The arguments, split at top-level commas.
                let mut args: Vec<Vec<Pt>> = vec![Vec::new()];
                let mut level = 0;
                let mut j = i + 2;
                loop {
                    let Some(x) = t.get(j) else {
                        self.err(line, &format!("'{name}' : unterminated macro arguments"));
                        return out;
                    };
                    j += 1;
                    match &x.k {
                        K::P("(") => level += 1,
                        K::P(")") if level == 0 => break,
                        K::P(")") => level -= 1,
                        K::P(",") if level == 0 => {
                            args.push(Vec::new());
                            continue;
                        }
                        _ => {}
                    }
                    args.last_mut().unwrap().push(x.clone());
                }
                i = j;
                if params.is_empty() && args.len() == 1 && args[0].is_empty() {
                    args.clear();
                }
                if args.len() != params.len() {
                    self.err(line, &format!("'{name}' : macro takes {} arguments, not {}", params.len(), args.len()));
                    continue;
                }
                let raw = args.clone();
                let done: Vec<Vec<Pt>> = args.into_iter().map(|a| self.expand(a, hide, depth + 1)).collect();
                let mut b2: Vec<Pt> = Vec::new();
                for (n, x) in body.iter().enumerate() {
                    if let K::Id(s) = &x.k {
                        if let Some(p) = params.iter().position(|p| p == s) {
                            // Next to ## the argument goes in as written.
                            let paste = body.get(n + 1).is_some_and(|y| y.k == K::P("##")) || (n > 0 && body[n - 1].k == K::P("##"));
                            b2.extend(if paste { raw[p].iter() } else { done[p].iter() }.cloned());
                            continue;
                        }
                    }
                    b2.push(x.clone());
                }
                body = b2;
            } else {
                i += 1;
            }
            // Pasting.
            while let Some(p) = body.iter().position(|x| x.k == K::P("##")) {
                if p == 0 || p + 1 >= body.len() {
                    self.err(line, "'##' : cannot be at either end of a macro");
                    break;
                }
                let text = |k: &K| match k {
                    K::Id(s) | K::Num(s) => s.to_string(),
                    K::P(p) => p.to_string(),
                    K::Bad(c) => c.to_string(),
                };
                let joined = split(line, &(text(&body[p - 1].k) + &text(&body[p + 1].k)));
                body.splice(p - 1..p + 2, joined);
            }
            for b in body.iter_mut() {
                b.line = line;
            }
            // A function-like macro's name at the end may take arguments
            // from what follows: rescan both together.
            let ends_open = matches!(&body.last(), Some(Pt { k: K::Id(n), .. }) if !hidden.contains(n) && self.macros.get(n).is_some_and(|m| m.params.is_some()));
            if ends_open && t.get(i).is_some_and(|n| n.k == K::P("(")) {
                body.extend_from_slice(&t[i..]);
                let rest = self.expand(body, hide, depth + 1);
                out.extend(rest);
                return out;
            }
            let e = self.expand(body, &hidden, depth + 1);
            out.extend(e);
        }
        out
    }

    /// The value of an #if's expression.
    fn condition(&mut self, line: u32, t: Vec<Pt>) -> i64 {
        // `defined` before expansion.
        let mut u = Vec::new();
        let mut i = 0;
        while i < t.len() {
            if matches!(&t[i].k, K::Id(s) if &**s == "defined") {
                let paren = t.get(i + 1).is_some_and(|x| x.k == K::P("("));
                let n = i + 1 + paren as usize;
                if let Some(Pt { k: K::Id(name), .. }) = t.get(n) {
                    let v = self.macros.contains_key(name) || matches!(&**name, "__LINE__" | "__FILE__");
                    u.push(Pt { k: K::Num(if v { "1" } else { "0" }.into()), line, sp: true });
                    if paren && t.get(n + 1).is_none_or(|x| x.k != K::P(")")) {
                        self.err(line, "'defined' : missing ')'");
                    }
                    i = n + 1 + paren as usize;
                    continue;
                }
                self.err(line, "'defined' : needs a name");
                return 0;
            }
            u.push(t[i].clone());
            i += 1;
        }
        let e = self.expand(u, &[], 0);
        let mut p = 0;
        let v = self.binary(line, &e, &mut p, 0);
        if p < e.len() {
            self.err(line, "unexpected token in a preprocessor expression");
        }
        v
    }

    fn unary(&mut self, line: u32, e: &[Pt], p: &mut usize, depth: u32) -> i64 {
        let Some(t) = e.get(*p) else {
            self.err(line, "preprocessor expression ends early");
            return 0;
        };
        *p += 1;
        if depth > 200 {
            self.err(line, "preprocessor expression is nested too deeply");
            *p = e.len();
            return 0;
        }
        match &t.k {
            K::P("-") => self.unary(line, e, p, depth + 1).wrapping_neg(),
            K::P("+") => self.unary(line, e, p, depth + 1),
            K::P("!") => (self.unary(line, e, p, depth + 1) == 0) as i64,
            K::P("~") => !self.unary(line, e, p, depth + 1),
            K::P("(") => {
                let v = self.binary_at(line, e, p, 0, depth + 1);
                if e.get(*p).is_none_or(|x| x.k != K::P(")")) {
                    self.err(line, "missing ')' in a preprocessor expression");
                } else {
                    *p += 1;
                }
                v
            }
            K::Num(s) => match number(s) {
                Some(T::Int(v) | T::Uint(v)) => v as i64,
                _ => {
                    self.err(line, &format!("'{s}' : not an integer in a preprocessor expression"));
                    0
                }
            },
            K::Id(s) => {
                // Undefined names: an error in GLSL's own rules, but real
                // compilers take them as 0.
                let _ = s;
                0
            }
            _ => {
                self.err(line, "syntax error in a preprocessor expression");
                0
            }
        }
    }

    fn binary(&mut self, line: u32, e: &[Pt], p: &mut usize, min: u32) -> i64 {
        self.binary_at(line, e, p, min, 0)
    }

    fn binary_at(&mut self, line: u32, e: &[Pt], p: &mut usize, min: u32, depth: u32) -> i64 {
        let mut a = self.unary(line, e, p, depth);
        while let Some(Pt { k: K::P(op), .. }) = e.get(*p) {
            let prec = match *op {
                "||" => 1,
                "&&" => 2,
                "|" => 3,
                "^" => 4,
                "&" => 5,
                "==" | "!=" => 6,
                "<" | ">" | "<=" | ">=" => 7,
                "<<" | ">>" => 8,
                "+" | "-" => 9,
                "*" | "/" | "%" => 10,
                _ => break,
            };
            if prec <= min {
                break;
            }
            *p += 1;
            let b = self.binary_at(line, e, p, prec, depth + 1);
            a = match *op {
                "||" => (a != 0 || b != 0) as i64,
                "&&" => (a != 0 && b != 0) as i64,
                "|" => a | b,
                "^" => a ^ b,
                "&" => a & b,
                "==" => (a == b) as i64,
                "!=" => (a != b) as i64,
                "<" => (a < b) as i64,
                ">" => (a > b) as i64,
                "<=" => (a <= b) as i64,
                ">=" => (a >= b) as i64,
                "<<" => a.wrapping_shl(b as u32),
                ">>" => a.wrapping_shr(b as u32),
                "+" => a.wrapping_add(b),
                "-" => a.wrapping_sub(b),
                "*" => a.wrapping_mul(b),
                _ if b == 0 => {
                    self.err(line, "division by zero in a preprocessor expression");
                    0
                }
                "/" => a.wrapping_div(b),
                _ => a.wrapping_rem(b),
            };
        }
        a
    }
}

/// A number's value: 1, 0x1F, 017, 1u, 1.5, 1e3, 1.5f.
fn number(s: &str) -> Option<T> {
    let low = s.to_ascii_lowercase();
    if let Some(h) = low.strip_prefix("0x") {
        let (h, u) = match h.strip_suffix('u') {
            Some(h) => (h, true),
            None => (h, false),
        };
        let v = u32::from_str_radix(h, 16).ok()?;
        return Some(if u { T::Uint(v) } else { T::Int(v) });
    }
    if low.contains(['.', 'e']) || low.ends_with('f') {
        let d = low.strip_suffix("lf").or_else(|| low.strip_suffix('f')).unwrap_or(&low);
        return d.parse::<f32>().ok().map(T::Float);
    }
    let (d, u) = match low.strip_suffix('u') {
        Some(d) => (d, true),
        None => (&low[..], false),
    };
    let v = if d.len() > 1 && d.starts_with('0') { u32::from_str_radix(d, 8).ok()? } else { d.parse::<u32>().ok()? };
    Some(if u { T::Uint(v) } else { T::Int(v) })
}

/// Preprocess `src` into tokens; errors go to `log`. `default_compat`:
/// whether the context is a compatibility one.
pub fn preprocess(src: &str, log: &mut Log, default_compat: bool) -> Unit {
    let mut u = Unit { toks: Vec::new(), version: 110, compat: true, fragcoord_exts: false, explicit_attrib: false };
    let ls = match lines(src) {
        Ok(l) => l,
        Err(at) => {
            log.error((0, at), "unterminated comment");
            return u;
        }
    };
    let mut pp = Pp { log, macros: BTreeMap::new(), src: 0, version: 110, shift: 0 };
    let def = |pp: &mut Pp, n: &str, v: &str| {
        pp.macros.insert(n.into(), Macro { params: None, body: vec![Pt { k: K::Num(v.into()), line: 0, sp: true }] });
    };
    for e in EXTENSIONS {
        def(&mut pp, e, "1");
    }
    def(&mut pp, "__VERSION__", "110");
    // Each open #if: whether this branch is on, whether one was already,
    // and whether the #else has been seen.
    let mut ifs: Vec<(bool, bool, bool)> = Vec::new();
    let mut seen = false;
    let mut pending: Vec<Pt> = Vec::new();
    let mut raw: Vec<(Vec<Pt>, i64, u32)> = Vec::new();
    macro_rules! finish {
        () => {
            if !pending.is_empty() {
                let t = pp.expand(core::mem::take(&mut pending), &[], 0);
                raw.push((t, pp.shift, pp.src));
            }
        };
    }
    for (n, text) in ls {
        let t = split(n, &text);
        let on = ifs.iter().all(|i| i.0);
        if t.first().is_none_or(|x| x.k != K::P("#")) {
            if on && !t.is_empty() {
                seen = true;
                pending.extend(t);
            }
            continue;
        }
        let name = match t.get(1).map(|x| &x.k) {
            None => continue,
            Some(K::Id(s)) => s.clone(),
            _ => {
                if on {
                    pp.err(n, "invalid preprocessor directive");
                }
                continue;
            }
        };
        let rest = t[2..].to_vec();
        match &*name {
            "if" | "ifdef" | "ifndef" => {
                let v = if !on {
                    false
                } else if &*name == "if" {
                    finish!();
                    pp.condition(n, rest) != 0
                } else {
                    match rest.first().map(|x| &x.k) {
                        Some(K::Id(s)) => (pp.macros.contains_key(s) || matches!(&**s, "__LINE__" | "__FILE__")) == (&*name == "ifdef"),
                        _ => {
                            pp.err(n, &format!("'#{name}' : needs a macro name"));
                            false
                        }
                    }
                };
                ifs.push((v, v || !on, false));
                seen = true;
                continue;
            }
            "elif" => {
                let Some(top) = ifs.last().copied() else {
                    pp.err(n, "'#elif' : no #if before it");
                    continue;
                };
                if top.2 {
                    pp.err(n, "'#elif' : after #else");
                }
                let v = !top.1 && pp.condition(n, rest) != 0;
                *ifs.last_mut().unwrap() = (v, top.1 || v, top.2);
                continue;
            }
            "else" => {
                match ifs.last_mut() {
                    Some(top) if !top.2 => *top = (!top.1, true, true),
                    _ => pp.err(n, "'#else' : no #if before it"),
                }
                continue;
            }
            "endif" => {
                if ifs.pop().is_none() {
                    pp.err(n, "'#endif' : no #if before it");
                }
                continue;
            }
            _ => {}
        }
        if !on {
            continue;
        }
        // Text before a definition is expanded with the macros of its time.
        finish!();
        match &*name {
            "define" => {
                let Some(Pt { k: K::Id(m), .. }) = rest.first() else {
                    pp.err(n, "'#define' : needs a macro name");
                    continue;
                };
                if m.starts_with("GL_") || matches!(&**m, "defined" | "__LINE__" | "__FILE__" | "__VERSION__") {
                    pp.err(n, &format!("'{m}' : names starting with GL_ and predefined names can't be (re)defined"));
                    continue;
                }
                let mut params = None;
                let mut at = 1;
                if rest.get(1).is_some_and(|x| x.k == K::P("(") && !x.sp) {
                    let mut ps: Vec<Sym> = Vec::new();
                    at = 2;
                    loop {
                        match rest.get(at).map(|x| &x.k) {
                            Some(K::P(")")) => {
                                at += 1;
                                break;
                            }
                            Some(K::P(",")) if !ps.is_empty() => at += 1,
                            Some(K::Id(p)) => {
                                ps.push(p.clone());
                                at += 1;
                            }
                            _ => {
                                pp.err(n, &format!("'{m}' : bad macro parameters"));
                                break;
                            }
                        }
                    }
                    params = Some(ps);
                }
                let body = rest[at.min(rest.len())..].to_vec();
                if let Some(old) = pp.macros.get(m) {
                    let same = old.params == params && old.body.len() == body.len() && old.body.iter().zip(&body).all(|(a, b)| a.k == b.k);
                    if !same {
                        let msg = format!("'{m}' : macro redefined");
                        pp.err(n, &msg);
                    }
                }
                pp.macros.insert(m.clone(), Macro { params, body });
            }
            "undef" => match rest.first().map(|x| &x.k) {
                Some(K::Id(m)) if m.starts_with("GL_") || m.starts_with("__") => pp.err(n, &format!("'{m}' : can't be undefined")),
                Some(K::Id(m)) => {
                    pp.macros.remove(m);
                }
                _ => pp.err(n, "'#undef' : needs a macro name"),
            },
            "error" => {
                let at = text.find("error").map_or("", |p| text[p + 5..].trim());
                pp.err(n, &format!("#error {at}"));
            }
            "pragma" => {}
            "version" => {
                let v = match rest.first().map(|x| &x.k) {
                    Some(K::Num(s)) => s.parse::<u32>().unwrap_or(0),
                    _ => 0,
                };
                if seen || !raw.is_empty() {
                    pp.err(n, "'#version' : must come before anything else");
                    continue;
                }
                let prof = match rest.get(1).map(|x| &x.k) {
                    Some(K::Id(s)) => Some(s.clone()),
                    _ => None,
                };
                if !matches!(v, 110 | 120 | 130 | 140 | 150 | 330) {
                    pp.err(n, &format!("GLSL {}.{:02} is not supported; 1.10, 1.20, 1.30, 1.40, 1.50 and 3.30 are", v / 100, v % 100));
                    continue;
                }
                match prof.as_deref() {
                    None => {}
                    Some("core" | "compatibility") if v >= 150 => {}
                    Some(p) => pp.err(n, &format!("'{p}' : not a profile of GLSL {}.{:02}", v / 100, v % 100)),
                }
                u.version = v;
                pp.version = v;
                u.compat = match prof.as_deref() {
                    Some("compatibility") => {
                        if !default_compat {
                            pp.err(n, "'compatibility' : the context is a core profile one");
                        }
                        true
                    }
                    _ => v < 140 || (v == 140 && default_compat),
                };
                def(&mut pp, "__VERSION__", &v.to_string());
                if v >= 150 {
                    def(&mut pp, "GL_core_profile", "1");
                    if u.compat {
                        def(&mut pp, "GL_compatibility_profile", "1");
                    }
                }
            }
            "extension" => {
                let (ext, how) = match (rest.first().map(|x| &x.k), rest.get(1).map(|x| &x.k), rest.get(2).map(|x| &x.k)) {
                    (Some(K::Id(e)), Some(K::P(":")), Some(K::Id(h))) => (e.clone(), h.clone()),
                    _ => {
                        pp.err(n, "'#extension' : should be '#extension NAME : BEHAVIOR'");
                        continue;
                    }
                };
                let known = EXTENSIONS.contains(&&*ext) || (&*ext == "all" && matches!(&*how, "warn" | "disable"));
                match &*how {
                    "require" if !known => pp.err(n, &format!("'{ext}' : extension is not supported")),
                    "enable" | "warn" if !known => {
                        let (s, l) = (pp.src, (n as i64 + pp.shift).max(0) as u32);
                        pp.log.warn((s, l), &format!("'{ext}' : extension is not supported"));
                    }
                    "require" | "enable" | "warn" => match &*ext {
                        "GL_ARB_fragment_coord_conventions" => u.fragcoord_exts = true,
                        "GL_ARB_explicit_attrib_location" => u.explicit_attrib = true,
                        _ => {}
                    },
                    "disable" => {}
                    _ => pp.err(n, &format!("'{how}' : not an extension behavior")),
                }
                continue;
            }
            "line" => {
                let r = pp.expand(rest, &[], 0);
                let num = |k: Option<&Pt>| match k.map(|x| &x.k) {
                    Some(K::Num(s)) => s.parse::<i64>().ok(),
                    _ => None,
                };
                match num(r.first()) {
                    Some(l) => {
                        // Up to 1.50 the next line is l + 1, from 3.30 l.
                        let l = if pp.version >= 330 { l } else { l + 1 };
                        pp.shift = l - (n as i64 + 1);
                        if let Some(s) = num(r.get(1)) {
                            pp.src = s as u32;
                        }
                    }
                    None => pp.err(n, "'#line' : needs a line number"),
                }
            }
            _ => pp.err(n, &format!("'#{name}' : unknown directive")),
        }
        seen = true;
    }
    finish!();
    if !ifs.is_empty() {
        let at = (pp.src, 0);
        pp.log.error(at, "#if without an #endif");
    }
    let end = raw.last().and_then(|r| r.0.last().map(|t| (r.2, (t.line as i64 + r.1).max(0) as u32))).unwrap_or((0, 0));
    for (toks, shift, src) in raw {
        for t in toks {
            let at = (src, (t.line as i64 + shift).max(0) as u32);
            let k = match t.k {
                K::Id(s) => T::Id(s),
                K::Num(s) => number(&s).unwrap_or_else(|| {
                    log.error(at, &format!("'{s}' : not a number"));
                    T::Int(0)
                }),
                K::P(p) => T::P(p),
                K::Bad(c) => {
                    log.error(at, &format!("'{c}' : unexpected character"));
                    continue;
                }
            };
            u.toks.push(Tok { t: k, at });
        }
    }
    u.toks.push(Tok { t: T::Eof, at: end });
    u
}
