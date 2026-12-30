//! What an installer's tables say in words: conditions ("VersionNT >= 603 AND
//! NOT Installed") and formatted texts ("[INSTALLDIR]app.exe").

use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// What names in conditions and texts stand for.
pub trait Names {
    /// Empty: it isn't set.
    fn property(&self, name: &str) -> String;
    fn environment(&self, name: &str) -> String;
    /// A feature's state, or what it's to become (`action`).
    fn feature(&self, name: &str, action: bool) -> Option<i32>;
    fn component(&self, name: &str, action: bool) -> Option<i32>;
    /// Where a file of the File table goes.
    fn file(&self, key: &str) -> Option<String>;
    /// The folder a component goes in.
    fn component_folder(&self, key: &str) -> Option<String>;
    /// A record's field, for "[1]".
    fn field(&self, _number: usize) -> Option<String> {
        None
    }
}

// -----| conditions |-----

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Open,
    Close,
    Not,
    /// And, or, xor, eqv, imp; those further on bind less.
    Join(u8),
    /// A comparison, and whether upper and lower case are the same to it.
    Compare(&'static str, bool),
    /// A name's value: a number if it's one and what it's with is.
    Named(String),
    Text(String),
    Number(i32),
    /// A state there isn't.
    Unknown,
}

fn is_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '.'
}

fn tokens(s: &str, names: &dyn Names) -> Option<Vec<Token>> {
    let mut out = Vec::new();
    let mut rest = s;
    let word = |s: &str| s.find(|c: char| !is_name(c)).unwrap_or(s.len());
    loop {
        rest = rest.trim_start();
        let Some(c) = rest.chars().next() else { return Some(out) };
        let state = |v: Option<i32>| v.map_or(Token::Unknown, Token::Number);
        match c {
            '(' | ')' => {
                out.push(if c == '(' { Token::Open } else { Token::Close });
                rest = &rest[1..];
            }
            '"' => {
                let end = rest[1..].find('"')?;
                out.push(Token::Text(rest[1..1 + end].to_string()));
                rest = &rest[end + 2..];
            }
            '%' | '$' | '?' | '&' | '!' => {
                let n = word(&rest[1..]);
                if n == 0 {
                    return None;
                }
                let name = &rest[1..1 + n];
                out.push(match c {
                    '%' => Token::Named(names.environment(name)),
                    '$' | '?' => state(names.component(name, c == '$')),
                    _ => state(names.feature(name, c == '&')),
                });
                rest = &rest[1 + n..];
            }
            '~' | '=' | '<' | '>' => {
                let same_case = c == '~';
                let from = if same_case { rest[1..].trim_start() } else { rest };
                let op = ["<>", "<=", ">=", "><", "<<", ">>", "=", "<", ">"].into_iter().find(|o| from.starts_with(o))?;
                out.push(Token::Compare(op, same_case));
                rest = &from[op.len()..];
            }
            c if c.is_ascii_digit() || c == '-' => {
                let n = rest[1..].find(|c: char| !c.is_ascii_digit()).map_or(rest.len(), |i| i + 1);
                out.push(Token::Number(rest[..n].parse().ok()?));
                rest = &rest[n..];
            }
            c if is_name(c) => {
                let n = word(rest);
                let name = &rest[..n];
                out.push(match name.to_ascii_uppercase().as_str() {
                    "NOT" => Token::Not,
                    "AND" => Token::Join(0),
                    "OR" => Token::Join(1),
                    "XOR" => Token::Join(2),
                    "EQV" => Token::Join(3),
                    "IMP" => Token::Join(4),
                    _ => Token::Named(names.property(name)),
                });
                rest = &rest[n..];
            }
            _ => return None,
        }
    }
}

fn number(s: &str) -> Option<i32> {
    s.trim().parse().ok()
}

fn compare(a: &Token, op: &str, same_case: bool, b: &Token) -> Option<bool> {
    let numbers = match (a, b) {
        (Token::Unknown, _) | (_, Token::Unknown) => return Some(op == "<>"),
        (Token::Number(a), Token::Number(b)) => Some((*a, *b)),
        (Token::Named(t), Token::Number(n)) => number(t).map(|t| (t, *n)),
        (Token::Number(n), Token::Named(t)) => number(t).map(|t| (*n, t)),
        (Token::Named(a), Token::Named(b)) => number(a).zip(number(b)),
        _ => None,
    };
    if let Some((a, b)) = numbers {
        return Some(match op {
            "=" => a == b,
            "<>" => a != b,
            "<" => a < b,
            ">" => a > b,
            "<=" => a <= b,
            ">=" => a >= b,
            "><" => a & b != 0,
            "<<" => a >> 16 == b,
            _ => a & 0xFFFF == b,
        });
    }
    let text = |t: &Token| match t {
        Token::Named(t) | Token::Text(t) => Some(if same_case { t.to_lowercase() } else { t.clone() }),
        _ => None,
    };
    // (A number and what isn't one are only ever different.)
    let (Some(a), Some(b)) = (text(a), text(b)) else { return Some(op == "<>") };
    Some(match op {
        "=" => a == b,
        "<>" => a != b,
        "<" => a < b,
        ">" => a > b,
        "<=" => a <= b,
        ">=" => a >= b,
        "><" => a.contains(&b),
        "<<" => a.starts_with(&b),
        _ => a.ends_with(&b),
    })
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
    depth: usize,
}

impl Parser {
    fn next(&mut self) -> Option<Token> {
        self.at += 1;
        self.tokens.get(self.at - 1).cloned()
    }

    /// Joined by `level` and those that bind closer.
    fn joined(&mut self, level: u8) -> Option<bool> {
        let mut v = if level == 0 { self.one()? } else { self.joined(level - 1)? };
        while self.tokens.get(self.at) == Some(&Token::Join(level)) {
            self.at += 1;
            let w = if level == 0 { self.one()? } else { self.joined(level - 1)? };
            v = match level {
                0 => v && w,
                1 => v || w,
                2 => v != w,
                3 => v == w,
                _ => !v || w,
            };
        }
        Some(v)
    }

    fn one(&mut self) -> Option<bool> {
        self.depth += 1;
        if self.depth > 200 {
            return None;
        }
        let v = match self.next()? {
            Token::Not => !self.one()?,
            Token::Open => {
                let v = self.joined(4)?;
                if self.next()? != Token::Close {
                    return None;
                }
                v
            }
            a @ (Token::Named(_) | Token::Text(_) | Token::Number(_) | Token::Unknown) => {
                if let Some(Token::Compare(op, same_case)) = self.tokens.get(self.at).cloned() {
                    self.at += 1;
                    let b = self.next().filter(|b| matches!(b, Token::Named(_) | Token::Text(_) | Token::Number(_) | Token::Unknown))?;
                    compare(&a, op, same_case, &b)?
                } else {
                    match a {
                        Token::Named(t) | Token::Text(t) => !t.is_empty(),
                        Token::Number(n) => n != 0,
                        _ => false,
                    }
                }
            }
            _ => return None,
        };
        self.depth -= 1;
        Some(v)
    }
}

/// Is `condition` true? An empty one is. None: it makes no sense.
pub fn holds(condition: &str, names: &dyn Names) -> Option<bool> {
    let mut p = Parser { tokens: tokens(condition, names)?, at: 0, depth: 0 };
    if p.tokens.is_empty() {
        return Some(true);
    }
    let v = p.joined(4)?;
    (p.at == p.tokens.len()).then_some(v)
}

// -----| formatted texts |-----

/// Where the bracket opened before `s` closes.
fn closing(s: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 0;
    let mut skip = false;
    for (i, c) in s.char_indices() {
        if core::mem::take(&mut skip) {
            continue;
        }
        match c {
            // "[\]]" is a bracket.
            '\\' if s[..i].ends_with('[') || i == 0 && open == '[' => skip = true,
            c if c == open => depth += 1,
            c if c == close && depth == 0 => return Some(i),
            c if c == close => depth -= 1,
            _ => {}
        }
    }
    None
}

fn reference(inside: &str, names: &dyn Names) -> Option<String> {
    let mut c = inside.chars();
    let first = c.next()?;
    let rest = c.as_str();
    Some(match first {
        '\\' => rest.chars().next().map_or(String::new(), |c| c.to_string()),
        '~' if rest.is_empty() => "\0".to_string(),
        '%' => names.environment(rest),
        '#' | '!' => names.file(rest).unwrap_or_default(),
        '$' => names.component_folder(rest).unwrap_or_default(),
        _ if inside.bytes().all(|b| b.is_ascii_digit()) => match names.field(inside.parse().ok()?) {
            Some(v) => v,
            None => return None,
        },
        _ => names.property(inside),
    })
}

/// `s` with its references filled in, and whether any was empty and how many
/// there were.
fn fill(s: &str, names: &dyn Names, depth: usize) -> (String, usize, bool) {
    let (mut out, mut count, mut empty) = (String::new(), 0, false);
    let mut rest = s;
    while let Some(i) = rest.find(['[', '{']) {
        out.push_str(&rest[..i]);
        let brace = rest[i..].starts_with('{');
        let after = &rest[i + 1..];
        let end = if brace { closing(after, '{', '}') } else { closing(after, '[', ']') };
        let Some(end) = end.filter(|_| depth < 32) else {
            out.push_str(&rest[i..i + 1]);
            rest = after;
            continue;
        };
        let inside = &after[..end];
        rest = &after[end + 1..];
        if brace {
            // Gone if something in it is empty; kept as it is without any
            // reference.
            let (t, n, e) = fill(inside, names, depth + 1);
            if n == 0 {
                out.push('{');
                out.push_str(&t);
                out.push('}');
            } else if !e {
                out.push_str(&t);
            }
            continue;
        }
        let name = if inside.contains('[') && !inside.starts_with('\\') { fill(inside, names, depth + 1).0 } else { inside.to_string() };
        let value = if name.is_empty() && !inside.is_empty() { Some(String::new()) } else { reference(&name, names) };
        match value {
            Some(v) => {
                count += 1;
                empty |= v.is_empty();
                out.push_str(&v);
            }
            None => {
                out.push('[');
                out.push_str(&name);
                out.push(']');
            }
        }
    }
    out.push_str(rest);
    (out, count, empty)
}

pub fn format(s: &str, names: &dyn Names) -> String {
    fill(s, names, 0).0
}

/// Versions, "1.2.3.4": the greater has the greater first number that differs.
pub fn version(s: &str) -> [u32; 4] {
    let mut v = [0; 4];
    for (v, p) in v.iter_mut().zip(s.split('.')) {
        *v = p.trim().parse().unwrap_or(0);
    }
    v
}

/// "{8D7F...}" the way the registry's installer keys have it: each part's
/// digits turned around. (Turned around twice, it's as it was.)
pub fn packed(guid: &str) -> Option<String> {
    let whole = guid.len() == 38 && guid.bytes().enumerate().all(|(i, c)| match i {
        0 => c == b'{',
        9 | 14 | 19 | 24 => c == b'-',
        37 => c == b'}',
        _ => c.is_ascii_hexdigit(),
    });
    if !whole && !(guid.len() == 32 && guid.bytes().all(|c| c.is_ascii_hexdigit())) {
        return None;
    }
    let d: Vec<char> = guid.chars().filter(|c| c.is_ascii_hexdigit()).map(|c| c.to_ascii_uppercase()).collect();
    let mut out = String::new();
    let mut at = 0;
    for n in [8, 4, 4, 2, 2, 2, 2, 2, 2, 2, 2] {
        out.extend(d[at..at + n].iter().rev());
        at += n;
    }
    Some(out)
}

pub fn unpacked(packed: &str) -> Option<String> {
    let mut d = self::packed(packed)?;
    for at in [20, 16, 12, 8] {
        d.insert(at, '-');
    }
    Some(alloc::format!("{{{}}}", d))
}
