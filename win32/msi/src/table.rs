//! An installer's database: its texts and its tables.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::cab::Source;
use super::cfb::{plain_name, Compound, Stream};
use super::huffman::Damaged;

const VALID: u16 = 0x100;
const STRING: u16 = 0x800;
const NULLABLE: u16 = 0x1000;
pub const KEY: u16 = 0x2000;

#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Null,
    Int(i32),
    Text(Rc<str>),
    /// Its data is a stream by this name.
    Stream(Rc<str>),
}

impl Cell {
    pub fn int(&self) -> Option<i32> {
        match self {
            Cell::Int(v) => Some(*v),
            Cell::Text(t) => t.trim().parse().ok(),
            _ => None,
        }
    }
    pub fn text(&self) -> String {
        match self {
            Cell::Null => String::new(),
            Cell::Int(v) => v.to_string(),
            Cell::Text(t) | Cell::Stream(t) => t.to_string(),
        }
    }
}

#[derive(Clone)]
pub struct Column {
    pub name: String,
    pub kind: u16,
}

impl Column {
    fn is_stream(&self) -> bool {
        self.kind & !(NULLABLE | KEY) == STRING | VALID
    }
    pub fn is_text(&self) -> bool {
        self.kind & STRING != 0
    }
}

#[derive(Clone, Default)]
pub struct Table {
    pub columns: Vec<Column>,
    pub rows: Vec<Vec<Cell>>,
    /// Where the first row is whose first column (the key) says this: large
    /// packages ask by it for each of thousands of files.
    by_key: BTreeMap<Rc<str>, usize>,
}

/// A row, asked by its columns' names.
#[derive(Clone, Copy)]
pub struct Row<'a> {
    table: &'a Table,
    cells: &'a [Cell],
}

impl<'a> Row<'a> {
    fn cell(&self, column: &str) -> &'a Cell {
        self.table.columns.iter().position(|c| c.name == column).map_or(&Cell::Null, |i| &self.cells[i])
    }
    pub fn text(&self, column: &str) -> String {
        self.cell(column).text()
    }
    pub fn int(&self, column: &str) -> i32 {
        self.cell(column).int().unwrap_or(0)
    }
    pub fn some_int(&self, column: &str) -> Option<i32> {
        self.cell(column).int()
    }
    pub fn is(&self, column: &str, text: &str) -> bool {
        matches!(self.cell(column), Cell::Text(t) if **t == *text)
    }
}

impl Table {
    pub fn iter(&self) -> impl Iterator<Item = Row<'_>> {
        self.rows.iter().map(|r| Row { table: self, cells: r })
    }
}

pub struct Database<S> {
    file: Compound<S>,
    /// Streams that aren't tables, by their plain names.
    streams: BTreeMap<String, Stream>,
    pub tables: BTreeMap<String, Table>,
}

/// Bytes in a code page as text.
pub type Decode = fn(&[u8], u32) -> String;

impl<S: Source> Database<S> {
    pub fn open(from: S, decode: Decode) -> Result<Self, Damaged> {
        let file = Compound::open(from)?;
        let mut streams: BTreeMap<String, Stream> =
            file.streams().iter().filter_map(|n| Some((plain_name(n), file.find(n)?))).collect();
        let mut take = |name: &str| streams.remove(name).and_then(|s| file.all(&s));
        let (pool, data) = (take("!_StringPool").ok_or(Damaged)?, take("!_StringData").ok_or(Damaged)?);
        let half = |b: &[u8], i: usize| b.get(i * 2..i * 2 + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
        if pool.len() < 4 {
            return Err(Damaged);
        }
        let wide = half(&pool, 1) & 0x8000 != 0;
        let code_page = half(&pool, 0) as u32 | (half(&pool, 1) as u32 & 0x7FFF) << 16;
        let mut texts: Vec<Rc<str>> = alloc::vec![Rc::from("")];
        let (mut i, mut at) = (2, 0usize);
        while i < pool.len() / 2 {
            let (mut n, uses) = (half(&pool, i) as usize, half(&pool, i + 1));
            i += 2;
            if n == 0 && uses != 0 {
                // One of 64 KB or more: how long is in the next.
                n = half(&pool, i) as usize | (half(&pool, i + 1) as usize) << 16;
                i += 2;
            }
            let b = data.get(at..at + n).ok_or(Damaged)?;
            at += n;
            texts.push(Rc::from(decode(b, code_page)));
        }
        let column = |name: &str, kind: u16| Column { name: String::from(name), kind };
        let load = |columns: Vec<Column>, name: &str, data: Vec<u8>| -> Result<Table, Damaged> {
            let width = |c: &Column| match () {
                _ if c.is_stream() => 2,
                _ if c.is_text() => 2 + wide as usize,
                _ if c.kind & 0xFF <= 2 => 2,
                _ => 4,
            };
            let row: usize = columns.iter().map(width).sum();
            if row == 0 || data.len() % row != 0 {
                return Err(Damaged);
            }
            let count = data.len() / row;
            let mut rows: Vec<Vec<Cell>> = (0..count).map(|_| Vec::with_capacity(columns.len())).collect();
            // All of a column's values, then the next's.
            let mut at = 0;
            for c in &columns {
                let w = width(c);
                for (i, r) in rows.iter_mut().enumerate() {
                    let v = data[at + i * w..at + (i + 1) * w].iter().rev().fold(0u32, |v, &b| v << 8 | b as u32);
                    let cell = match v {
                        0 => Cell::Null,
                        // (Named by its table and the row's keys, which come first.)
                        _ if c.is_stream() => {
                            let keys = r.iter().zip(&columns).filter(|(_, c)| c.kind & KEY != 0).fold(String::from(name), |s, (k, _)| s + "." + &k.text());
                            Cell::Stream(Rc::from(keys))
                        }
                        _ if c.is_text() => Cell::Text(texts.get(v as usize).ok_or(Damaged)?.clone()),
                        _ if w == 2 => Cell::Int(v as i32 - 0x8000),
                        _ => Cell::Int((v ^ 0x8000_0000) as i32),
                    };
                    r.push(cell);
                }
                at += w * count;
            }
            let mut by_key = BTreeMap::new();
            for (i, r) in rows.iter().enumerate() {
                if let Some(Cell::Text(t)) = r.first() {
                    by_key.entry(t.clone()).or_insert(i);
                }
            }
            Ok(Table { columns, rows, by_key })
        };
        let of_columns = alloc::vec![
            column("Table", STRING | KEY | 64), column("Number", KEY | 2), column("Name", STRING | 64), column("Type", 2),
        ];
        let all = load(of_columns, "_Columns", take("!_Columns").unwrap_or_default())?;
        let mut columns: BTreeMap<String, Vec<(i32, Column)>> = BTreeMap::new();
        for r in all.iter() {
            columns.entry(r.text("Table")).or_default().push((r.int("Number"), column(&r.text("Name"), r.int("Type") as u16)));
        }
        let mut tables = BTreeMap::new();
        for (name, mut c) in columns {
            c.sort_by_key(|c| c.0);
            // One without rows has no stream.
            let data = take(&(String::from("!") + &name)).unwrap_or_default();
            let t = load(c.into_iter().map(|c| c.1).collect(), &name, data)?;
            tables.insert(name, t);
        }
        Ok(Database { file, streams, tables })
    }

    /// A table's rows; none if there's no such table.
    pub fn rows(&self, table: &str) -> impl Iterator<Item = Row<'_>> {
        self.tables.get(table).into_iter().flat_map(|t| t.iter())
    }

    /// The first row whose `column` says `text`.
    pub fn find(&self, table: &str, column: &str, text: &str) -> Option<Row<'_>> {
        let t = self.tables.get(table)?;
        if t.columns.first().is_some_and(|c| c.name == column) {
            return t.by_key.get(text).map(|&i| Row { table: t, cells: &t.rows[i] });
        }
        t.iter().find(|r| r.is(column, text))
    }

    pub fn stream(&self, name: &str) -> Option<Vec<u8>> {
        self.file.all(self.streams.get(name)?)
    }

    pub fn open_stream(&self, name: &str) -> Option<Inside<'_, S>> {
        Some(Inside { file: &self.file, stream: self.streams.get(name)?.clone() })
    }

    pub fn class(&self) -> [u8; 16] {
        self.file.class()
    }
}

/// A stream, read like a file (the cabinet inside an installer).
pub struct Inside<'a, S> {
    file: &'a Compound<S>,
    stream: Stream,
}

impl<S: Source> Source for Inside<'_, S> {
    fn len(&self) -> u64 {
        self.stream.size
    }
    fn read(&self, at: u64, to: &mut [u8]) -> bool {
        self.file.read(&self.stream, at, to)
    }
}

/// A summary property ([MS-OLEPS]): a text, or a number as text.
pub fn summary(stream: &[u8], id: u32, decode: Decode) -> Option<String> {
    let word = |at: usize| stream.get(at..at.checked_add(4)?).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let set = word(44)? as usize;
    let find = |id: u32| (0..word(set + 4)?.min(256) as usize).find_map(|i| (word(set + 8 + i * 8)? == id).then(|| word(set + 12 + i * 8)).flatten()).map(|o| set + o as usize);
    let code_page = find(1).and_then(|at| word(at + 4)).map_or(1252, |v| v & 0xFFFF);
    let at = find(id)?;
    match word(at)? {
        2 => Some((word(at + 4)? as i16).to_string()),
        3 => Some((word(at + 4)? as i32).to_string()),
        30 => {
            let b = stream.get(at + 8..at + 8 + word(at + 4)? as usize)?;
            Some(decode(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())], code_page))
        }
        _ => None,
    }
}
