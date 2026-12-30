//! The questions custom actions ask of a package's tables: SELECT, with
//! joins, conditions and an order.

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cmp::Ordering;

use crate::session::Db;
use crate::table::{Cell, Table};

#[derive(Clone, Debug, PartialEq)]
enum Word {
    /// A name or a keyword, or a name in backquotes (`true`).
    Name(String, bool),
    Text(String),
    Number(i32),
    Sign(&'static str),
}

fn words(s: &str) -> Option<Vec<Word>> {
    let mut out = Vec::new();
    let mut rest = s.trim_start();
    while let Some(c) = rest.chars().next() {
        let used = match c {
            '`' | '\'' => {
                let end = rest[1..].find(c)?;
                let t = rest[1..1 + end].to_string();
                out.push(if c == '`' { Word::Name(t, true) } else { Word::Text(t) });
                end + 2
            }
            c if c.is_ascii_digit() || c == '-' => {
                let n = rest[1..].find(|c: char| !c.is_ascii_digit()).map_or(rest.len(), |i| i + 1);
                out.push(Word::Number(rest[..n].parse().ok()?));
                n
            }
            c if c.is_alphabetic() || c == '_' => {
                let n = rest.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(rest.len());
                out.push(Word::Name(rest[..n].to_string(), false));
                n
            }
            _ => {
                let sign = ["<>", "<=", ">=", "=", "<", ">", ",", ".", "(", ")", "*", "?"].into_iter().find(|s| rest.starts_with(s))?;
                out.push(Word::Sign(sign));
                sign.len()
            }
        };
        rest = rest[used..].trim_start();
    }
    Some(out)
}

/// A column: which of the tables, and which in it.
type Place = (usize, usize);

#[derive(Clone)]
enum Item {
    Column(Place),
    Value(Cell),
    /// The nth of what's given when it's run.
    Given(usize),
}

enum Test {
    Compare(Item, &'static str, Item),
    Null(Item, bool),
    All(Vec<Test>),
    Any(Vec<Test>),
}

pub struct Query {
    pub tables: Vec<String>,
    pub columns: Vec<Place>,
    /// Those that must all be true.
    tests: Vec<Test>,
    order: Vec<Place>,
    distinct: bool,
}

struct Parser<'a> {
    db: &'a Db,
    words: Vec<Word>,
    at: usize,
    tables: Vec<String>,
    given: usize,
}

impl Parser<'_> {
    fn next(&mut self) -> Option<Word> {
        self.at += 1;
        self.words.get(self.at - 1).cloned()
    }
    fn sign(&mut self, s: &str) -> bool {
        let yes = matches!(self.words.get(self.at), Some(Word::Sign(w)) if *w == s);
        self.at += yes as usize;
        yes
    }
    fn keyword(&mut self, k: &str) -> bool {
        let yes = matches!(self.words.get(self.at), Some(Word::Name(w, false)) if w.eq_ignore_ascii_case(k));
        self.at += yes as usize;
        yes
    }
    /// "`Table`.`Column`" or "`Column`", as its names.
    fn column_name(&mut self) -> Option<(Option<String>, String)> {
        let Word::Name(first, _) = self.next()? else { return None };
        if !self.sign(".") {
            // (Some have it all in one pair of quotes.)
            return Some(match first.split_once('.') {
                Some((t, c)) => (Some(t.to_string()), c.to_string()),
                None => (None, first),
            });
        }
        let Word::Name(second, _) = self.next()? else { return None };
        Some((Some(first), second))
    }
    fn place(&self, (table, column): (Option<String>, String)) -> Option<Place> {
        self.tables.iter().enumerate().filter(|(_, t)| table.as_ref().is_none_or(|n| n == *t))
            .find_map(|(i, t)| Some((i, self.db.tables.get(t)?.columns.iter().position(|c| c.name == column)?)))
    }
    fn item(&mut self) -> Option<Item> {
        match self.words.get(self.at)? {
            Word::Name(..) => {
                let n = self.column_name()?;
                self.place(n).map(Item::Column)
            }
            Word::Text(t) => {
                let v = if t.is_empty() { Cell::Null } else { Cell::Text(t.as_str().into()) };
                self.at += 1;
                Some(Item::Value(v))
            }
            Word::Number(n) => {
                let v = Cell::Int(*n);
                self.at += 1;
                Some(Item::Value(v))
            }
            Word::Sign("?") => {
                self.at += 1;
                self.given += 1;
                Some(Item::Given(self.given - 1))
            }
            _ => None,
        }
    }
    fn any(&mut self, depth: usize) -> Option<Test> {
        let mut v = Vec::from([self.all(depth)?]);
        while self.keyword("OR") {
            v.push(self.all(depth)?);
        }
        if v.len() == 1 { v.pop() } else { Some(Test::Any(v)) }
    }
    fn all(&mut self, depth: usize) -> Option<Test> {
        let mut v = Vec::from([self.one(depth)?]);
        while self.keyword("AND") {
            v.push(self.one(depth)?);
        }
        if v.len() == 1 { v.pop() } else { Some(Test::All(v)) }
    }
    fn one(&mut self, depth: usize) -> Option<Test> {
        if depth > 32 {
            return None;
        }
        if self.sign("(") {
            let t = self.any(depth + 1)?;
            return self.sign(")").then_some(t);
        }
        let a = self.item()?;
        if self.keyword("IS") {
            let not = self.keyword("NOT");
            return self.keyword("NULL").then_some(Test::Null(a, !not));
        }
        let op = ["=", "<>", "<=", ">=", "<", ">"].into_iter().find(|s| self.sign(s))?;
        Some(Test::Compare(a, op, self.item()?))
    }
    fn places(&mut self) -> Option<Vec<Place>> {
        let mut out = Vec::new();
        loop {
            let n = self.column_name()?;
            out.push(self.place(n)?);
            if !self.sign(",") {
                return Some(out);
            }
        }
    }
}

/// The furthest of the tables a test looks at.
fn reach(t: &Test) -> usize {
    let of = |i: &Item| if let Item::Column(p) = i { p.0 } else { 0 };
    match t {
        Test::Compare(a, _, b) => of(a).max(of(b)),
        Test::Null(a, _) => of(a),
        Test::All(v) | Test::Any(v) => v.iter().map(reach).max().unwrap_or(0),
    }
}

/// Understand a question. None: it isn't one, or asks for a table or column
/// that isn't there.
pub fn parse(db: &Db, text: &str) -> Option<Query> {
    let mut p = Parser { db, words: words(text)?, at: 0, tables: Vec::new(), given: 0 };
    if !p.keyword("SELECT") {
        return None;
    }
    let distinct = p.keyword("DISTINCT");
    let mut names = Vec::new();
    let every = p.sign("*");
    while !every {
        names.push(p.column_name()?);
        if !p.sign(",") {
            break;
        }
    }
    if !p.keyword("FROM") {
        return None;
    }
    loop {
        let Word::Name(t, _) = p.next()? else { return None };
        if !db.tables.contains_key(&t) {
            return None;
        }
        p.tables.push(t);
        if !p.sign(",") {
            break;
        }
    }
    let columns = if every {
        p.tables.iter().enumerate().flat_map(|(i, t)| (0..db.tables[t].columns.len()).map(move |c| (i, c))).collect()
    } else {
        names.into_iter().map(|n| p.place(n)).collect::<Option<Vec<Place>>>()?
    };
    let tests = match if p.keyword("WHERE") { Some(p.any(0)?) } else { None } {
        None => Vec::new(),
        Some(Test::All(v)) => v,
        Some(t) => Vec::from([t]),
    };
    let order = if p.keyword("ORDER") {
        if !p.keyword("BY") {
            return None;
        }
        p.places()?
    } else {
        Vec::new()
    };
    (p.at == p.words.len()).then_some(Query { tables: p.tables, columns, tests, order, distinct })
}

fn order_of(a: &Cell, b: &Cell) -> Ordering {
    match (a, b) {
        (Cell::Int(a), Cell::Int(b)) => a.cmp(b),
        (Cell::Null, Cell::Null) => Ordering::Equal,
        (Cell::Null, _) => Ordering::Less,
        (_, Cell::Null) => Ordering::Greater,
        _ => a.text().cmp(&b.text()),
    }
}

impl Query {
    /// The rows that answer it, each as what's in its columns.
    pub fn run(&self, db: &Db, given: &[Cell]) -> Vec<Vec<Cell>> {
        let tables: Vec<&Table> = self.tables.iter().filter_map(|t| db.tables.get(t)).collect();
        let mut out = Vec::new();
        let mut at = alloc::vec![0usize; tables.len()];
        self.look(&tables, given, &mut at, 0, &mut out);
        out.sort_by(|a, b| self.order.iter().enumerate().map(|(i, _)| order_of(&a.1[i], &b.1[i])).find(|o| o.is_ne()).unwrap_or(Ordering::Equal));
        let mut rows: Vec<Vec<Cell>> = out.into_iter().map(|r| r.0).collect();
        if self.distinct {
            let mut seen: Vec<Vec<Cell>> = Vec::new();
            rows.retain(|r| !seen.contains(r) && { seen.push(r.clone()); true });
        }
        rows
    }

    #[allow(clippy::type_complexity)]
    fn look(&self, tables: &[&Table], given: &[Cell], at: &mut Vec<usize>, level: usize, out: &mut Vec<(Vec<Cell>, Vec<Cell>)>) {
        let cell = |at: &[usize], p: &Place| tables[p.0].rows[at[p.0]][p.1].clone();
        if level == tables.len() {
            out.push((self.columns.iter().map(|p| cell(at, p)).collect(), self.order.iter().map(|p| cell(at, p)).collect()));
            return;
        }
        let tests: Vec<&Test> = self.tests.iter().filter(|t| reach(t) == level).collect();
        for i in 0..tables[level].rows.len() {
            at[level] = i;
            if tests.iter().all(|t| holds(t, tables, at, given)) {
                self.look(tables, given, at, level + 1, out);
            }
        }
    }
}

fn holds(t: &Test, tables: &[&Table], at: &[usize], given: &[Cell]) -> bool {
    let value = |i: &Item| match i {
        Item::Column((t, c)) => tables[*t].rows[at[*t]][*c].clone(),
        Item::Value(v) => v.clone(),
        Item::Given(n) => given.get(*n).cloned().unwrap_or(Cell::Null),
    };
    match t {
        Test::Compare(a, op, b) => {
            let o = order_of(&value(a), &value(b));
            match *op {
                "=" => o.is_eq(),
                "<>" => o.is_ne(),
                "<" => o.is_lt(),
                ">" => o.is_gt(),
                "<=" => o.is_le(),
                _ => o.is_ge(),
            }
        }
        Test::Null(a, null) => (value(a) == Cell::Null) == *null,
        Test::All(v) => v.iter().all(|t| holds(t, tables, at, given)),
        Test::Any(v) => v.iter().any(|t| holds(t, tables, at, given)),
    }
}
