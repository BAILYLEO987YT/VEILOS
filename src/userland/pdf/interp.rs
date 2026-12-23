//! Runs content streams: the page's, and those of forms, patterns, Type 3
//! glyphs and annotations. It paints, or only collects the text.
//!
//! What a damaged or unsupported part draws is left out and the rest goes
//! on; `Notes` says what was left out.

use alloc::sync::Arc;
use alloc::vec::Vec;

use super::canvas::{Blend, Clip, Ink, Layer, Mask, Style};
use super::color::{Rgb, Space};
use super::document::{Document, Page};
use super::font::Font;
use super::function::Function;
use super::image::{drawn_size, Sampler};
use super::limits::{Error, Grow, Result};
use super::math::{self, Matrix};
use super::object::{is_space, Body, Dict, Item, Obj, Parser, Stream};
use super::path::Path;
use super::raster::{as_rect, flatten, stroke, Box2, Cap, Join, Lines, Pen, Rule};
use super::shading::Shading;
use super::text::{Collector, PageText, Place};

/// How deep forms, patterns and glyphs may be inside each other.
const MAX_DEPTH: u32 = 10;
/// Saved graphics states (q).
const MAX_SAVED: usize = 256;
/// Operands kept for an operator.
const MAX_ARGS: usize = 64;

/// What wasn't drawn, and why.
#[derive(Default, Clone, Debug)]
pub struct Notes {
    pub unsupported: Vec<&'static str>,
    /// The page stopped early.
    pub stopped: Option<Error>,
    pub memory: bool,
}

impl Notes {
    fn unsupported(&mut self, what: &'static str) {
        if !self.unsupported.contains(&what) && self.unsupported.len() < 8 {
            self.unsupported.push(what);
        }
    }
}

#[derive(Clone)]
enum Paint {
    Color(Rgb),
    /// A pattern, and the colour an uncoloured one is painted in.
    Pattern(Obj, Rgb),
    None,
}

#[derive(Clone)]
struct State {
    ctm: Matrix,
    clip: Clip,
    fill_space: Arc<Space>,
    stroke_space: Arc<Space>,
    fill: Paint,
    stroke: Paint,
    fill_alpha: u8,
    stroke_alpha: u8,
    blend: Blend,
    soft: Option<Arc<Mask>>,
    pen: Pen,
    font: Option<Arc<Font>>,
    size: f64,
    char_gap: f64,
    word_gap: f64,
    stretch: f64,
    leading: f64,
    rise: f64,
    mode: i64,
}

impl State {
    fn new(ctm: Matrix, area: Box2) -> State {
        let gray = Arc::new(Space::Gray);
        State {
            ctm,
            clip: Clip { area, mask: None },
            fill_space: gray.clone(),
            stroke_space: gray,
            fill: Paint::Color([0; 3]),
            stroke: Paint::Color([0; 3]),
            fill_alpha: 255,
            stroke_alpha: 255,
            blend: Blend::Normal,
            soft: None,
            pen: Pen { width: 1.0, cap: Cap::Butt, join: Join::Miter, miter: 10.0, dash: Vec::new(), phase: 0.0 },
            font: None,
            size: 0.0,
            char_gap: 0.0,
            word_gap: 0.0,
            stretch: 1.0,
            leading: 0.0,
            rise: 0.0,
            mode: 0,
        }
    }

    fn style(&self, stroke: bool) -> Style {
        Style { alpha: if stroke { self.stroke_alpha } else { self.fill_alpha }, blend: self.blend, soft: self.soft.clone() }
    }
}

pub struct Interp<'a> {
    doc: &'a Document,
    /// None: only the text is wanted.
    layer: Option<Layer>,
    text: Option<Collector>,
    /// Pixels to a point of the page as shown.
    scale: f64,
    gs: State,
    saved: Vec<State>,
    /// The matrix patterns are relative to: the page's or form's own.
    base: Matrix,
    path: Path,
    at: (f64, f64),
    pending_clip: Option<Rule>,
    tm: Matrix,
    line: Matrix,
    /// Glyphs to clip to at ET.
    text_clip: Option<Path>,
    /// Colours are fixed: an uncoloured pattern or glyph.
    uncolored: bool,
    depth: u32,
    hidden: Vec<u32>,
    pub notes: Notes,
}

/// What an operator's failure means: carry on, or stop.
fn pass(r: Result<()>, notes: &mut Notes) -> Result<()> {
    match r {
        Err(e) if e.is_fatal() => return Err(e),
        Err(Error::Unsupported(what)) => notes.unsupported(what),
        Err(Error::Memory) => notes.memory = true,
        _ => {}
    }
    Ok(())
}

impl<'a> Interp<'a> {
    pub fn new(doc: &'a Document, page: &Page, scale: f64, layer: Option<Layer>, collect: bool) -> Result<Interp<'a>> {
        let m = page.to_pixels(scale);
        let area = layer.as_ref().map_or(Box2::new(0, 0, 0, 0), |l| l.area);
        Ok(Interp {
            doc,
            layer,
            text: collect.then(Collector::default),
            scale,
            gs: State::new(m, area),
            saved: Vec::new(),
            base: m,
            path: Path::new(),
            at: (0.0, 0.0),
            pending_clip: None,
            tm: Matrix::IDENTITY,
            line: Matrix::IDENTITY,
            text_clip: None,
            uncolored: false,
            depth: 0,
            hidden: doc.hidden_groups()?,
            notes: Notes::default(),
        })
    }

    pub fn finish(self) -> (Option<Layer>, Option<PageText>, Notes) {
        (self.layer, self.text.map(|t| t.text), self.notes)
    }

    /// Draw the page and its annotations.
    pub fn page(&mut self, page: &Page) {
        if let Err(e) = self.page_parts(page) {
            match e {
                Error::Memory => self.notes.memory = true,
                e => self.notes.stopped = Some(e),
            }
        }
    }

    fn page_parts(&mut self, page: &Page) -> Result<()> {
        let start = self.gs.clone();
        match self.doc.contents(page) {
            Ok(data) => self.run(&data, &page.resources)?,
            Err(e) => pass(Err(e), &mut self.notes)?,
        }
        let list = self.doc.get(&page.dict, b"Annots")?;
        for a in list.array().unwrap_or(&[]).iter().take(5000) {
            self.gs = start.clone();
            self.saved.clear();
            let r = self.annotation(a);
            pass(r, &mut self.notes)?;
        }
        Ok(())
    }

    /// An annotation as it looks; what it would do is never done.
    fn annotation(&mut self, a: &Obj) -> Result<()> {
        let doc = self.doc;
        let a = doc.resolve(a)?;
        let Some(d) = a.dict() else { return Ok(()) };
        // Hidden, or not for the screen.
        if doc.get(d, b"F")?.int().unwrap_or(0) & (2 | 32) != 0 || doc.get(d, b"Subtype")?.is_name(b"Popup") || self.is_hidden(d.get(b"OC"))? {
            return Ok(());
        }
        let Some(ap) = doc.get_dict(d, b"AP")? else { return Ok(()) };
        let form = match doc.get(&ap, b"N")? {
            Obj::Dict(states) => match doc.get(d, b"AS")?.name() {
                Some(s) => doc.get(&states, s)?,
                None => return Ok(()),
            },
            o => o,
        };
        let (Obj::Stream(s), Some(rect)) = (form, doc.rect(d.get(b"Rect"))?) else { return Ok(()) };
        // The form's box, through its matrix, goes onto the rectangle.
        let bbox = doc.rect(s.dict.get(b"BBox"))?.unwrap_or([0.0, 0.0, rect[2] - rect[0], rect[3] - rect[1]]);
        let b = doc.matrix(&s.dict, b"Matrix")?.bounds(bbox);
        let (w, h) = (b[2] - b[0], b[3] - b[1]);
        let sx = if w > 0.0 { (rect[2] - rect[0]) / w } else { 1.0 };
        let sy = if h > 0.0 { (rect[3] - rect[1]) / h } else { 1.0 };
        let fit = Matrix::new(sx, 0.0, 0.0, sy, rect[0] - b[0] * sx, rect[1] - b[1] * sy);
        self.gs.ctm = fit.then(&self.gs.ctm);
        self.form(&s, &Arc::new(Dict::default()))
    }

    /// Is this optional content (a group, or a membership) hidden?
    fn is_hidden(&self, o: &Obj) -> Result<bool> {
        if self.hidden.is_empty() || o.is_null() {
            return Ok(false);
        }
        if let Obj::Ref(n, _) = o {
            if self.hidden.contains(n) {
                return Ok(true);
            }
        }
        let o = self.doc.resolve(o)?;
        let Some(d) = o.dict() else { return Ok(false) };
        if !d.get(b"Type").is_name(b"OCMD") {
            return Ok(false);
        }
        let groups = match d.get(b"OCGs") {
            Obj::Ref(n, g) => {
                let o = self.doc.resolve(&Obj::Ref(*n, *g))?;
                if let Obj::Array(_) = o { o } else { return Ok(self.hidden.contains(n)) }
            }
            o => o.clone(),
        };
        let off = |o: &Obj| matches!(o, Obj::Ref(n, _) if self.hidden.contains(n));
        let list = groups.array().unwrap_or(&[]);
        self.doc.fuel.burn(list.len() * self.hidden.len() / 8)?;
        if list.is_empty() {
            return Ok(false);
        }
        Ok(match d.get(b"P").name() {
            Some(b"AllOn") => list.iter().any(off),
            Some(b"AnyOff") => !list.iter().any(off),
            Some(b"AllOff") => !list.iter().all(off),
            _ => list.iter().all(off),
        })
    }

    // -----| running |-----

    fn run(&mut self, data: &[u8], res: &Arc<Dict>) -> Result<()> {
        if self.depth >= MAX_DEPTH {
            return Err(Error::Damaged);
        }
        self.depth += 1;
        let floor = self.saved.len();
        let r = self.run_inner(data, res, floor);
        // States saved and never restored.
        if self.saved.len() > floor {
            self.saved.truncate(floor + 1);
            if let Some(s) = self.saved.pop() {
                self.gs = s;
            }
        }
        self.depth -= 1;
        r
    }

    #[inline(never)]
    fn run_inner(&mut self, data: &[u8], res: &Arc<Dict>, floor: usize) -> Result<()> {
        let doc = self.doc;
        // What getting here took: finding, decoding, saving the state.
        doc.fuel.burn(1500)?;
        let mut p = Parser::content(data, &doc.fuel);
        let mut args: Vec<Obj> = Vec::new();
        // Marked content: how deep, and at which depth it was hidden.
        let mut marks = 0u32;
        let mut hidden_at: Option<u32> = None;
        loop {
            match p.item() {
                Ok(Item::End) => return Ok(()),
                Ok(Item::Obj(o)) => {
                    if args.len() >= MAX_ARGS {
                        args.remove(0);
                    }
                    args.add(o)?;
                    continue;
                }
                Ok(Item::Word(op)) => {
                    let r = match op {
                        b"q" => {
                            if self.saved.len() < MAX_SAVED { self.saved.add(self.gs.clone()) } else { Err(Error::Damaged) }
                        }
                        b"Q" => {
                            if self.saved.len() > floor {
                                if let Some(s) = self.saved.pop() {
                                    self.gs = s;
                                }
                            }
                            Ok(())
                        }
                        b"BMC" | b"BDC" => {
                            marks += 1;
                            if hidden_at.is_none() && args.first().is_some_and(|a| a.is_name(b"OC")) {
                                if let Some(Obj::Name(n)) = args.get(1) {
                                    let props = doc.get_dict(res, b"Properties")?;
                                    if props.is_some_and(|p| self.is_hidden(p.get(n)).unwrap_or(false)) {
                                        hidden_at = Some(marks);
                                    }
                                }
                            }
                            Ok(())
                        }
                        b"EMC" => {
                            if hidden_at == Some(marks) {
                                hidden_at = None;
                            }
                            marks = marks.saturating_sub(1);
                            Ok(())
                        }
                        b"BI" => match inline_image(&mut p, doc) {
                            Ok(s) if hidden_at.is_none() => self.image(&s, res),
                            Ok(_) => Ok(()),
                            Err(e) => Err(e),
                        },
                        // Painting that's hidden; the rest still counts.
                        b"Do" | b"sh" | b"Tj" | b"TJ" | b"'" | b"\"" if hidden_at.is_some() => Ok(()),
                        b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"s" | b"S" if hidden_at.is_some() => self.op(b"n", &args, res),
                        op => self.op(op, &args, res),
                    };
                    args.clear();
                    pass(r, &mut self.notes)?;
                }
                Err(e) if e.is_fatal() || e == Error::Memory => return Err(e),
                Err(_) => args.clear(),
            }
        }
    }

    fn op(&mut self, op: &[u8], args: &[Obj], res: &Arc<Dict>) -> Result<()> {
        let n = |i: usize| args.get(i).and_then(|o| o.num()).unwrap_or(0.0);
        let doc = self.doc;
        match op {
            // The path.
            b"m" => {
                self.at = (n(0), n(1));
                self.path.move_to(n(0), n(1))?;
            }
            b"l" => {
                self.at = (n(0), n(1));
                if self.path.is_empty() { self.path.move_to(n(0), n(1))? } else { self.path.line_to(n(0), n(1))? }
            }
            b"c" | b"v" | b"y" => {
                let (a, b, p) = match op {
                    b"c" => ((n(0), n(1)), (n(2), n(3)), (n(4), n(5))),
                    b"v" => (self.at, (n(0), n(1)), (n(2), n(3))),
                    _ => ((n(0), n(1)), (n(2), n(3)), (n(2), n(3))),
                };
                if self.path.is_empty() {
                    self.path.move_to(a.0, a.1)?;
                }
                self.at = p;
                self.path.curve_to(a, b, p)?;
            }
            b"h" => self.path.close()?,
            b"re" => {
                let (x, y, w, h) = (n(0), n(1), n(2), n(3));
                self.path.move_to(x, y)?;
                self.path.line_to(x + w, y)?;
                self.path.line_to(x + w, y + h)?;
                self.path.line_to(x, y + h)?;
                self.path.close()?;
                self.at = (x, y);
            }
            b"W" => self.pending_clip = Some(Rule::NonZero),
            b"W*" => self.pending_clip = Some(Rule::EvenOdd),
            b"n" | b"f" | b"F" | b"f*" | b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*" => {
                if matches!(op, b"s" | b"b" | b"b*") {
                    self.path.close()?;
                }
                let path = core::mem::take(&mut self.path);
                let clip = self.pending_clip.take();
                let rule = if op.ends_with(b"*") { Rule::EvenOdd } else { Rule::NonZero };
                let fills = !matches!(op, b"n" | b"S" | b"s");
                let strokes = !matches!(op, b"n" | b"f" | b"F" | b"f*");
                let r = self.paint(&path, fills.then_some(rule), strokes, res);
                if let (Some(rule), true) = (clip, self.layer.is_some()) {
                    let lines = flatten(&path, &self.gs.ctm, 1.0, &doc.fuel)?;
                    self.gs.clip = self.gs.clip.with(&lines, rule, &doc.fuel)?;
                }
                r?;
            }
            // Graphics state.
            b"cm" => {
                let m = Matrix::new(n(0), n(1), n(2), n(3), n(4), n(5)).then(&self.gs.ctm);
                if m.is_finite() {
                    self.gs.ctm = m;
                }
            }
            b"w" => self.gs.pen.width = n(0),
            b"J" => self.gs.pen.cap = cap(n(0)),
            b"j" => self.gs.pen.join = join(n(0)),
            b"M" => self.gs.pen.miter = n(0),
            b"d" => self.set_dash(args.first().unwrap_or(&Obj::Null), n(1))?,
            b"gs" => {
                let states = doc.get_dict(res, b"ExtGState")?;
                if let (Some(s), Some(name)) = (states, args.first().and_then(|a| a.name())) {
                    if let Some(d) = doc.get_dict(&s, name)? {
                        self.ext_state(&d, res)?;
                    }
                }
            }
            // Colour.
            b"g" | b"G" | b"rg" | b"RG" | b"k" | b"K" => {
                let space = match op {
                    b"g" | b"G" => Space::Gray,
                    b"rg" | b"RG" => Space::Rgb,
                    _ => Space::Cmyk,
                };
                self.set_space(Arc::new(space), op[0].is_ascii_uppercase());
                self.set_color(args, op[0].is_ascii_uppercase(), res)?;
            }
            b"cs" | b"CS" => {
                let stroke = op == b"CS";
                let space = Space::load(doc, args.first().unwrap_or(&Obj::Null), res)?;
                self.set_space(space, stroke);
            }
            b"sc" | b"scn" => self.set_color(args, false, res)?,
            b"SC" | b"SCN" => self.set_color(args, true, res)?,
            b"sh" => self.shade(args.first().unwrap_or(&Obj::Null), res)?,
            b"Do" => {
                let Some(name) = args.first().and_then(|a| a.name()) else { return Ok(()) };
                let Some(all) = doc.get_dict(res, b"XObject")? else { return Ok(()) };
                let Obj::Stream(s) = doc.get(&all, name)? else { return Ok(()) };
                if self.is_hidden(s.dict.get(b"OC"))? {
                    return Ok(());
                }
                if doc.get(&s.dict, b"Subtype")?.is_name(b"Image") {
                    self.image(&s, res)?;
                } else {
                    let keep = self.gs.clone();
                    let r = self.form(&s, res);
                    self.gs = keep;
                    r?;
                }
            }
            // Text.
            b"BT" => {
                self.tm = Matrix::IDENTITY;
                self.line = Matrix::IDENTITY;
            }
            b"ET" => {
                if let Some(p) = self.text_clip.take() {
                    if self.layer.is_some() {
                        let lines = flatten(&p, &Matrix::IDENTITY, 1.0, &doc.fuel)?;
                        self.gs.clip = self.gs.clip.with(&lines, Rule::NonZero, &doc.fuel)?;
                    }
                }
            }
            b"Tc" => self.gs.char_gap = n(0),
            b"Tw" => self.gs.word_gap = n(0),
            b"Tz" => self.gs.stretch = n(0) / 100.0,
            b"TL" => self.gs.leading = n(0),
            b"Ts" => self.gs.rise = n(0),
            b"Tr" => self.gs.mode = n(0) as i64,
            b"Tf" => {
                self.gs.size = n(1);
                self.gs.font = None;
                let fonts = doc.get_dict(res, b"Font")?;
                if let (Some(f), Some(name)) = (fonts, args.first().and_then(|a| a.name())) {
                    self.gs.font = Some(doc.font(f.get(name))?);
                }
            }
            b"Td" => self.next_line(n(0), n(1)),
            b"TD" => {
                self.gs.leading = -n(1);
                self.next_line(n(0), n(1));
            }
            b"Tm" => {
                let m = Matrix::new(n(0), n(1), n(2), n(3), n(4), n(5));
                if m.is_finite() {
                    self.tm = m;
                    self.line = m;
                }
            }
            b"T*" => self.next_line(0.0, -self.gs.leading),
            b"Tj" => self.show(args.first().and_then(|a| a.string()).unwrap_or(b""), res)?,
            b"'" => {
                self.next_line(0.0, -self.gs.leading);
                self.show(args.first().and_then(|a| a.string()).unwrap_or(b""), res)?;
            }
            b"\"" => {
                self.gs.word_gap = n(0);
                self.gs.char_gap = n(1);
                self.next_line(0.0, -self.gs.leading);
                self.show(args.get(2).and_then(|a| a.string()).unwrap_or(b""), res)?;
            }
            b"TJ" => {
                for o in args.first().and_then(|a| a.array()).unwrap_or(&[]) {
                    match o {
                        Obj::Str(s) => self.show(s, res)?,
                        o => {
                            let back = -o.num().unwrap_or(0.0) / 1000.0 * self.gs.size;
                            let down = self.gs.font.as_ref().is_some_and(|f| f.is_vertical());
                            let (x, y) = if down { (0.0, back) } else { (back * self.gs.stretch, 0.0) };
                            self.tm = Matrix::translate(x, y).then(&self.tm);
                        }
                    }
                }
            }
            // A Type 3 glyph that has only a shape: the text's colour.
            b"d1" => self.uncolored = true,
            _ => {}
        }
        Ok(())
    }

    fn next_line(&mut self, x: f64, y: f64) {
        let m = Matrix::translate(x, y).then(&self.line);
        if m.is_finite() {
            self.line = m;
            self.tm = m;
        }
    }

    fn set_dash(&mut self, list: &Obj, phase: f64) -> Result<()> {
        let mut v = self.doc.numbers(list)?.unwrap_or_default();
        v.truncate(64);
        if v.iter().any(|d| *d < 0.0) || !(v.iter().sum::<f64>() > 0.0) {
            v.clear();
        }
        self.gs.pen.dash = v;
        self.gs.pen.phase = if phase.is_finite() { phase } else { 0.0 };
        Ok(())
    }

    fn set_space(&mut self, space: Arc<Space>, stroke: bool) {
        if self.uncolored {
            return;
        }
        let v = space.initial();
        let paint = match &*space {
            Space::Pattern(_) => Paint::None,
            s => Paint::Color(s.rgb(&v[..s.components().min(32)])),
        };
        if stroke {
            (self.gs.stroke_space, self.gs.stroke) = (space, paint);
        } else {
            (self.gs.fill_space, self.gs.fill) = (space, paint);
        }
    }

    fn set_color(&mut self, args: &[Obj], stroke: bool, res: &Arc<Dict>) -> Result<()> {
        if self.uncolored {
            return Ok(());
        }
        let doc = self.doc;
        let mut v = [0.0; 32];
        let mut n = 0;
        for x in args.iter().filter_map(|a| a.num()).take(32) {
            v[n] = x;
            n += 1;
        }
        let space = if stroke { self.gs.stroke_space.clone() } else { self.gs.fill_space.clone() };
        let paint = match &*space {
            Space::Pattern(under) => {
                let tint = under.as_ref().map_or([0; 3], |u| u.rgb(&v[..n]));
                let all = doc.get_dict(res, b"Pattern")?;
                match (all, args.last().and_then(|a| a.name())) {
                    (Some(all), Some(name)) => Paint::Pattern(doc.get(&all, name)?, tint),
                    _ => Paint::None,
                }
            }
            s if s.is_none() => Paint::None,
            s => {
                s.charge(1, &doc.fuel)?;
                Paint::Color(s.rgb(&v[..n]))
            }
        };
        if stroke { self.gs.stroke = paint } else { self.gs.fill = paint }
        Ok(())
    }

    #[inline(never)]
    fn ext_state(&mut self, d: &Dict, res: &Arc<Dict>) -> Result<()> {
        let doc = self.doc;
        for (k, v) in d.iter() {
            let v = doc.resolve(v)?;
            match k {
                b"LW" => self.gs.pen.width = v.num().unwrap_or(1.0),
                b"LC" => self.gs.pen.cap = cap(v.num().unwrap_or(0.0)),
                b"LJ" => self.gs.pen.join = join(v.num().unwrap_or(0.0)),
                b"ML" => self.gs.pen.miter = v.num().unwrap_or(10.0),
                b"D" => {
                    if let Some([list, phase]) = v.array() {
                        self.set_dash(list, phase.num().unwrap_or(0.0))?;
                    }
                }
                b"CA" => self.gs.stroke_alpha = super::color::byte(v.num().unwrap_or(1.0)),
                b"ca" => self.gs.fill_alpha = super::color::byte(v.num().unwrap_or(1.0)),
                b"BM" => {
                    // A name, or a list to take the first known of.
                    let one = [v.clone()];
                    let list = v.array().unwrap_or(&one);
                    self.gs.blend = list.iter().find_map(|o| o.name().and_then(Blend::named)).unwrap_or(Blend::Normal);
                }
                b"Font" => {
                    if let Some([f, size]) = v.array() {
                        self.gs.font = Some(doc.font(f)?);
                        self.gs.size = size.num().unwrap_or(0.0);
                    }
                }
                b"SMask" => {
                    self.gs.soft = None;
                    if let (Obj::Dict(m), true) = (&v, self.layer.is_some()) {
                        self.gs.soft = self.soft_mask(m, res)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    // -----| layers |-----

    /// Run `f` with a fresh layer to draw on and a fresh state; the layer
    /// comes back.
    fn on_layer(&mut self, layer: Layer, gs: State, f: &mut dyn FnMut(&mut Self) -> Result<()>) -> Result<Layer> {
        let old = (
            core::mem::replace(&mut self.layer, Some(layer)),
            core::mem::replace(&mut self.gs, gs),
            core::mem::take(&mut self.path),
            self.pending_clip.take(),
            self.text_clip.take(),
            // Text in patterns and masks isn't the page's.
            self.text.take(),
            (self.tm, self.line, self.base, self.uncolored),
        );
        let r = f(self);
        let layer = self.layer.take();
        (self.layer, self.gs, self.path, self.pending_clip, self.text_clip, self.text, (self.tm, self.line, self.base, self.uncolored)) = old;
        r?;
        layer.ok_or(Error::Damaged)
    }

    /// A form: its contents in its own space, as a group if it must be.
    #[inline(never)]
    fn form(&mut self, s: &Arc<Stream>, res: &Arc<Dict>) -> Result<()> {
        if self.depth >= MAX_DEPTH {
            return Err(Error::Damaged);
        }
        let doc = self.doc;
        let own = doc.get_dict(&s.dict, b"Resources")?;
        let res = own.as_ref().unwrap_or(res);
        let m = doc.matrix(&s.dict, b"Matrix")?.then(&self.gs.ctm);
        if !m.is_finite() {
            return Err(Error::Damaged);
        }
        self.gs.ctm = m;
        if let (Some(b), true) = (doc.rect(s.dict.get(b"BBox"))?, self.layer.is_some()) {
            let lines = flatten(&Path::rect(b[0], b[1], b[2], b[3])?, &m, 1.0, &doc.fuel)?;
            self.gs.clip = self.gs.clip.with(&lines, Rule::NonZero, &doc.fuel)?;
            if self.gs.clip.area.is_empty() && self.text.is_none() {
                return Ok(());
            }
        }
        let data = doc.decode(s)?;
        let group = doc.get_dict(&s.dict, b"Group")?;
        let style = self.gs.style(false);
        // A group is flattened by itself first only when that would look
        // different from painting its parts straight on.
        let apart = match (&group, &self.layer) {
            (Some(g), Some(_)) if doc.get(g, b"S")?.is_name(b"Transparency") => {
                style.alpha != 255
                    || style.blend != Blend::Normal
                    || style.soft.is_some()
                    || matches!(doc.get(g, b"I")?, Obj::Bool(true)) && blends(doc, res)?
            }
            _ => false,
        };
        let path = core::mem::take(&mut self.path);
        let (tm, line, base) = (self.tm, self.line, self.base);
        self.base = m;
        let r = if apart {
            let clip = self.gs.clip.clone();
            let mut gs = self.gs.clone();
            gs.clip.mask = None;
            (gs.fill_alpha, gs.stroke_alpha, gs.blend, gs.soft) = (255, 255, Blend::Normal, None);
            // The group's text is the page's.
            let mut text = self.text.take();
            // (Clearing it, too.)
            let r = doc.fuel.burn(clip.area.w() * clip.area.h() / 8).and_then(|()| Layer::new(clip.area, 0)).and_then(|layer| {
                self.on_layer(layer, gs, &mut |me| {
                    core::mem::swap(&mut me.text, &mut text);
                    me.base = m;
                    let r = me.run(&data, res);
                    core::mem::swap(&mut me.text, &mut text);
                    r
                })
            });
            self.text = text;
            r.and_then(|group| match &mut self.layer {
                Some(l) => l.draw(&group, &clip, &style, &doc.fuel),
                None => Ok(()),
            })
        } else {
            self.run(&data, res)
        };
        self.path = path;
        (self.tm, self.line, self.base) = (tm, line, base);
        r
    }

    /// A soft mask dictionary's mask, over the whole layer.
    #[inline(never)]
    fn soft_mask(&mut self, d: &Dict, res: &Arc<Dict>) -> Result<Option<Arc<Mask>>> {
        let doc = self.doc;
        let Obj::Stream(form) = doc.get(d, b"G")? else { return Ok(None) };
        let Some(area) = self.layer.as_ref().map(|l| l.area) else { return Ok(None) };
        let by_light = !doc.get(d, b"S")?.is_name(b"Alpha");
        // What's behind the group: black, or BC in the group's space.
        let mut back = 0;
        if by_light {
            let mut c = [0; 3];
            if let (Some(v), Some(g)) = (doc.numbers(d.get(b"BC"))?, doc.get_dict(&form.dict, b"Group")?) {
                if g.has(b"CS") {
                    c = Space::load(doc, g.get(b"CS"), res)?.rgb(&v);
                }
            }
            back = super::canvas::pack(c, 255);
        }
        let mut table = [0u8; 256];
        let tr = doc.get(d, b"TR")?;
        let tr = if tr.dict().is_some() { Some(Function::load(doc, &tr)?) } else { None };
        for (i, t) in table.iter_mut().enumerate() {
            *t = match &tr {
                Some(f) => super::color::byte(f.eval(&[i as f64 / 255.0]).v[0]),
                None => i as u8,
            };
        }
        doc.fuel.burn(area.w() * area.h() / 4)?;
        let layer = Layer::new(area, back)?;
        let gs = State::new(self.gs.ctm, area);
        let layer = self.on_layer(layer, gs, &mut |me| {
            // The group itself is painted straight on.
            me.form(&form, res)
        })?;
        doc.fuel.burn(layer.px.len() / 8)?;
        let light = |p: u32| {
            if by_light { ((p >> 16 & 255) * 77 + (p >> 8 & 255) * 151 + (p & 255) * 28 + 128) >> 8 } else { p >> 24 }
        };
        let mut mask = Mask::new(area, 0)?;
        for (m, &p) in mask.data.iter_mut().zip(&layer.px) {
            *m = table[light(p).min(255) as usize];
        }
        mask.outside = table[light(back).min(255) as usize];
        Ok(Some(Arc::new(mask)))
    }

    // -----| painting |-----

    fn paint(&mut self, path: &Path, fill: Option<Rule>, strokes: bool, res: &Arc<Dict>) -> Result<()> {
        if self.layer.is_none() || path.is_empty() || self.gs.clip.area.is_empty() {
            return Ok(());
        }
        let doc = self.doc;
        if let Some(rule) = fill {
            let lines = flatten(path, &self.gs.ctm, 1.0, &doc.fuel)?;
            self.paint_lines(&lines, rule, false, res)?;
        }
        if strokes {
            let lines = stroke(path, &self.gs.pen, &self.gs.ctm, &doc.fuel)?;
            self.paint_lines(&lines, Rule::NonZero, true, res)?;
        }
        Ok(())
    }

    /// Fill `lines` (pixels) with the fill or stroke paint.
    fn paint_lines(&mut self, lines: &Lines, rule: Rule, stroke: bool, res: &Arc<Dict>) -> Result<()> {
        let doc = self.doc;
        let paint = if stroke { &self.gs.stroke } else { &self.gs.fill };
        let style = self.gs.style(stroke);
        match paint {
            Paint::None => Ok(()),
            Paint::Color(c) => {
                let c = *c;
                let Some(layer) = &mut self.layer else { return Ok(()) };
                // An upright rectangle goes onto whole pixels, at least
                // one: neighbours meet with no seam, thin rules stay.
                if let Some(r) = as_rect(lines).filter(|_| !stroke) {
                    let snap = |a: f64, b: f64| {
                        let (a, b) = (math::to_i32(math::round(a)), math::to_i32(math::round(b)));
                        (a, b)
                    };
                    let thin = |lo: f64, hi: f64| {
                        let (a, b) = snap(lo, hi);
                        if b > a { (a, b) } else { let a = math::to_i32(math::floor((lo + hi) / 2.0)); (a, a + 1) }
                    };
                    let ((x0, x1), (y0, y1)) = (thin(r[0], r[2]), thin(r[1], r[3]));
                    return layer.fill_box(&Box2::new(x0, y0, x1, y1), Ink::Solid(c), &self.gs.clip, &style, &doc.fuel);
                }
                layer.fill(lines, rule, Ink::Solid(c), &self.gs.clip, &style, &doc.fuel)
            }
            Paint::Pattern(p, tint) => {
                let (p, tint) = (p.clone(), *tint);
                if lines.pts.is_empty() {
                    return Ok(());
                }
                let b = lines.bounds();
                let area = Box2::around([b[0] - 1.0, b[1] - 1.0, b[2] + 1.0, b[3] + 1.0]).and(&self.gs.clip.area);
                if area.is_empty() {
                    return Ok(());
                }
                self.pattern(&p, tint, area, res, &mut |me, ink| {
                    // The ink is only made for `area`.
                    let clip = Clip { area, mask: me.gs.clip.mask.clone() };
                    match &mut me.layer {
                        Some(l) => l.fill(lines, rule, ink, &clip, &style, &doc.fuel),
                        None => Ok(()),
                    }
                })
            }
        }
    }

    /// Give `use_it` pattern `p` as an ink for the pixels of `area`.
    #[inline(never)]
    fn pattern(&mut self, p: &Obj, tint: Rgb, area: Box2, res: &Arc<Dict>, use_it: &mut dyn FnMut(&mut Self, Ink) -> Result<()>) -> Result<()> {
        let doc = self.doc;
        let Some(d) = p.dict().cloned() else { return Ok(()) };
        let m = doc.matrix(&d, b"Matrix")?.then(&self.base);
        let back = m.invert().ok_or(Error::Damaged)?;
        if doc.get(&d, b"PatternType")?.int() == Some(2) {
            let sh = Shading::load(doc, d.get(b"Shading"), res)?;
            return use_it(self, Ink::Pixels(&mut |x, y, out| sh.row(&back, x, y, out, &doc.fuel)));
        }
        let Obj::Stream(s) = p else { return Ok(()) };
        let bbox = doc.rect(d.get(b"BBox"))?.ok_or(Error::Damaged)?;
        let step = |k: &[u8], or: f64| -> Result<f64> { Ok(doc.get(&d, k)?.num().map(|v| v.abs()).filter(|v| *v > 1.0e-6 && v.is_finite()).unwrap_or(or)) };
        let (w, h) = (bbox[2] - bbox[0], bbox[3] - bbox[1]);
        if !(w > 0.0 && h > 0.0) {
            return Ok(());
        }
        let (sx, sy) = (step(b"XStep", w)?, step(b"YStep", h)?);
        let colored = doc.get(&d, b"PaintType")?.int() != Some(2);
        let own = doc.get_dict(&d, b"Resources")?.unwrap_or_default();
        let data = doc.decode(s)?;
        let cell = |me: &mut Self, layer: Layer, places: &[Matrix]| -> Result<Layer> {
            let mut gs = State::new(Matrix::IDENTITY, layer.area);
            if !colored {
                (gs.fill, gs.stroke) = (Paint::Color(tint), Paint::Color(tint));
            }
            let start = gs.clone();
            me.on_layer(layer, gs, &mut |me| {
                for at in places {
                    me.gs = start.clone();
                    me.gs.ctm = *at;
                    me.base = *at;
                    me.uncolored = !colored;
                    let lines = flatten(&Path::rect(bbox[0], bbox[1], bbox[2], bbox[3])?, at, 1.0, &doc.fuel)?;
                    me.gs.clip = me.gs.clip.with(&lines, Rule::NonZero, &doc.fuel)?;
                    if !me.gs.clip.area.is_empty() {
                        me.run(&data, &own)?;
                    }
                }
                Ok(())
            })
        };
        // The tiles that show.
        let b = back.bounds([area.x0 as f64, area.y0 as f64, area.x1 as f64, area.y1 as f64]);
        let first = |lo: f64, size: f64, step: f64| math::floor((lo - size) / step) + 1.0;
        let (i0, i1) = (first(b[0] - bbox[0], w, sx), math::floor((b[2] - bbox[0]) / sx));
        let (j0, j1) = (first(b[1] - bbox[1], h, sy), math::floor((b[3] - bbox[1]) / sy));
        let count = (i1 - i0 + 1.0).max(0.0) * (j1 - j0 + 1.0).max(0.0);
        if count < 1.0 {
            return Ok(());
        }
        let (pw, ph) = (sx * math::hypot(m.a, m.b), sy * math::hypot(m.c, m.d));
        // A turned one repeated from pixels would have rough edges.
        let turned = m.b != 0.0 && m.a != 0.0 || m.c != 0.0 && m.d != 0.0;
        if count <= 9.0 || pw > 1500.0 || ph > 1500.0 || turned && count * data.len() as f64 <= 200_000.0 {
            // Few: each where it goes.
            let mut places = Vec::new();
            for j in 0..(j1 - j0 + 1.0).min(1000.0) as i32 {
                for i in 0..(i1 - i0 + 1.0).min(1000.0) as i32 {
                    places.add(Matrix::translate((i0 + i as f64) * sx, (j0 + j as f64) * sy).then(&m))?;
                }
            }
            doc.fuel.burn(area.w() * area.h() / 8)?;
            let tiles = cell(self, Layer::new(area, 0)?, &places)?;
            let w = area.w();
            return use_it(self, Ink::Pixels(&mut |x, y, out| {
                let at = (y - area.y0) as usize * w + (x - area.x0) as usize;
                out.copy_from_slice(&tiles.px[at..at + out.len()]);
                Ok(())
            }));
        }
        // Many: one, drawn once and repeated. Parts that stick out past
        // the step come round from the neighbours.
        let (cw, ch) = (math::ceil(pw - 0.01).max(1.0), math::ceil(ph - 0.01).max(1.0));
        let to_cell = Matrix::new(cw / sx, 0.0, 0.0, ch / sy, -bbox[0] * cw / sx, -bbox[1] * ch / sy);
        let over = |size: f64, step: f64| (math::ceil(size / step - 1.0e-6) as i32 - 1).clamp(0, 3);
        let mut places = Vec::new();
        for j in (0..=over(h, sy)).rev() {
            for i in (0..=over(w, sx)).rev() {
                places.add(Matrix::translate(-(i as f64) * sx, -(j as f64) * sy).then(&to_cell))?;
            }
        }
        let tile = cell(self, Layer::new(Box2::new(0, 0, cw as i32, ch as i32), 0)?, &places)?;
        let from = back.then(&to_cell);
        let (cw, ch) = (cw as i64, ch as i64);
        // In 1/65536 pixel of the tile.
        let fix = |v: f64| (v * 65536.0) as i64;
        let (ua, va) = (fix(from.a), fix(from.b));
        use_it(self, Ink::Pixels(&mut |x, y, out| {
            let (u, v) = from.apply(x as f64 + 0.5, y as f64 + 0.5);
            let (mut u, mut v) = (fix(u), fix(v));
            for o in out {
                *o = tile.px[((v >> 16).rem_euclid(ch) * cw + (u >> 16).rem_euclid(cw)) as usize];
                u = u.wrapping_add(ua);
                v = v.wrapping_add(va);
            }
            Ok(())
        }))
    }

    /// `sh`: a shading over everything that shows.
    fn shade(&mut self, name: &Obj, res: &Arc<Dict>) -> Result<()> {
        let doc = self.doc;
        let (Some(name), Some(all)) = (name.name(), doc.get_dict(res, b"Shading")?) else { return Ok(()) };
        if self.layer.is_none() {
            return Ok(());
        }
        let mut sh = Shading::load(doc, all.get(name), res)?;
        // Only a pattern shows its background.
        sh.background = None;
        let back = self.gs.ctm.invert().ok_or(Error::Damaged)?;
        let mut clip = self.gs.clip.clone();
        if let Some(b) = sh.bbox {
            let lines = flatten(&Path::rect(b[0], b[1], b[2], b[3])?, &self.gs.ctm, 1.0, &doc.fuel)?;
            clip = clip.with(&lines, Rule::NonZero, &doc.fuel)?;
        }
        let style = self.gs.style(false);
        let Some(layer) = &mut self.layer else { return Ok(()) };
        let area = clip.area;
        layer.fill_box(&area, Ink::Pixels(&mut |x, y, out| sh.row(&back, x, y, out, &doc.fuel)), &clip, &style, &doc.fuel)
    }

    #[inline(never)]
    fn image(&mut self, s: &Stream, res: &Arc<Dict>) -> Result<()> {
        if self.layer.is_none() {
            return Ok(());
        }
        let doc = self.doc;
        let mut m = self.gs.ctm;
        let whole = Box2::around(m.bounds([0.0, 0.0, 1.0, 1.0]));
        let mut area = whole;
        // At least a pixel each way: a picture may be a thin rule.
        area.x1 = area.x1.max(area.x0 + 1);
        area.y1 = area.y1.max(area.y0 + 1);
        if area.and(&self.gs.clip.area).is_empty() {
            return Ok(());
        }
        let straight = m.b.abs() < 1.0e-3 * m.a.abs() && m.c.abs() < 1.0e-3 * m.d.abs() || m.a.abs() + m.d.abs() == 0.0;
        if m.b == 0.0 && m.c == 0.0 || straight && m.a != 0.0 {
            // Upright: it fills every pixel it touches, so that strips of a
            // picture meet.
            let flip = |v: f64, lo: i32, hi: i32| if v < 0.0 { (hi as f64, lo as f64) } else { (lo as f64, hi as f64) };
            let (x0, x1) = flip(m.a, area.x0, area.x1);
            let (y0, y1) = flip(m.d, area.y0, area.y1);
            m = Matrix::new(x1 - x0, 0.0, 0.0, y1 - y0, x0, y0);
        } else if straight {
            let flip = |v: f64, lo: i32, hi: i32| if v < 0.0 { (hi as f64, lo as f64) } else { (lo as f64, hi as f64) };
            let (y0, y1) = flip(m.b, area.y0, area.y1);
            let (x0, x1) = flip(m.c, area.x0, area.x1);
            m = Matrix::new(0.0, y1 - y0, x1 - x0, 0.0, x0, y0);
        }
        let (tw, th) = drawn_size(&m);
        let pic = match doc.picture(s, res, tw, th) {
            Ok(p) => p,
            Err(e @ (Error::Unsupported(_) | Error::Memory)) => {
                // Grey where it would be, rather than nothing.
                let style = self.gs.style(false);
                let lines = flatten(&Path::rect(0.0, 0.0, 1.0, 1.0)?, &m, 1.0, &doc.fuel)?;
                if let Some(l) = &mut self.layer {
                    l.fill(&lines, Rule::NonZero, Ink::Solid([208, 208, 212]), &self.gs.clip, &style, &doc.fuel)?;
                }
                return Err(e);
            }
            Err(e) => return Err(e),
        };
        let style = self.gs.style(false);
        // Enlarged a lot, the samples are shown as squares.
        let big = tw >= pic.w * 4 && th >= pic.h * 4 || pic.stencil && tw > pic.w && th > pic.h;
        let smooth = (!big || matches!(doc.resolve(s.dict.get2(b"Interpolate", b"I"))?, Obj::Bool(true))) && (tw, th) != (pic.w, pic.h) || !straight && !big;
        let lines = flatten(&Path::rect(0.0, 0.0, 1.0, 1.0)?, &m, 1.0, &doc.fuel)?;
        let mut color = None;
        if pic.stencil {
            match self.gs.fill.clone() {
                Paint::Color(c) => color = Some(c),
                Paint::None => return Ok(()),
                Paint::Pattern(p, tint) => return self.stencil_pattern(&pic, &m, smooth, &p, tint, area, res),
            }
        }
        let Some(sampler) = Sampler::new(&pic, &m, smooth, color) else { return Ok(()) };
        let Some(layer) = &mut self.layer else { return Ok(()) };
        let mut row = |x: i32, y: i32, out: &mut [u32]| {
            doc.fuel.burn(out.len() / if smooth { 2 } else { 8 })?;
            sampler.row(x, y, out);
            Ok(())
        };
        if straight {
            layer.fill_box(&area, Ink::Pixels(&mut row), &self.gs.clip, &style, &doc.fuel)
        } else {
            layer.fill(&lines, Rule::NonZero, Ink::Pixels(&mut row), &self.gs.clip, &style, &doc.fuel)
        }
    }

    /// A stencil painted with a pattern: the stencil is a clip.
    fn stencil_pattern(&mut self, pic: &super::image::Picture, m: &Matrix, smooth: bool, p: &Obj, tint: Rgb, area: Box2, res: &Arc<Dict>) -> Result<()> {
        let doc = self.doc;
        let area = area.and(&self.gs.clip.area);
        let Some(sampler) = Sampler::new(pic, m, smooth, None) else { return Ok(()) };
        // (Exact for an upright one; a turned one's edge is a bit rough.)
        let unit = m.invert().ok_or(Error::Damaged)?;
        let mut mask = Mask::new(area, 0)?;
        let mut line = super::limits::filled(area.w(), 0u32)?;
        for y in area.y0..area.y1 {
            doc.fuel.burn(area.w() / 2)?;
            sampler.row(area.x0, y, &mut line);
            for (i, (m, p)) in mask.row_mut(y).iter_mut().zip(&line).enumerate() {
                let (u, v) = unit.apply((area.x0 + i as i32) as f64 + 0.5, y as f64 + 0.5);
                if (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v) {
                    *m = (p >> 24) as u8;
                }
            }
        }
        let style = self.gs.style(false);
        let mask = Clip { area, mask: Some(Arc::new(mask)) };
        self.pattern(p, tint, area, res, &mut |me, ink| {
            // Within the clip there is too.
            let mut both = style.clone();
            let clip = me.gs.clip.clone();
            if both.soft.is_none() {
                both.soft = clip.mask.clone();
            }
            match &mut me.layer {
                Some(l) => l.fill_box(&area, ink, &mask, &both, &doc.fuel),
                None => Ok(()),
            }
        })
    }

    // -----| text |-----

    fn show(&mut self, s: &[u8], res: &Arc<Dict>) -> Result<()> {
        let doc = self.doc;
        let Some(font) = self.gs.font.clone() else { return Ok(()) };
        let mut rest = s;
        while !rest.is_empty() {
            doc.fuel.burn(4)?;
            let c = font.next(rest);
            // The word gap is for the one-byte space.
            let space = c.len == 1 && rest[0] == b' ';
            rest = &rest[c.len.min(rest.len())..];
            let (size, stretch) = (self.gs.size, self.gs.stretch);
            // From ems to the page's space.
            let em = Matrix::new(size * stretch, 0.0, 0.0, size, 0.0, self.gs.rise).then(&self.tm);
            let glyph = Matrix::translate(c.shift.0, c.shift.1).then(&em);
            let gap = self.gs.char_gap + if space { self.gs.word_gap } else { 0.0 };
            let (dx, dy) = if font.is_vertical() { (0.0, c.advance * size + gap) } else { ((c.advance * size + gap) * stretch, 0.0) };
            let next = Matrix::translate(dx, dy).then(&self.tm);
            if self.text.is_some() {
                // Letters set apart are still one word.
                let apart = if size != 0.0 { (self.gs.char_gap / size).clamp(0.0, 1.0) } else { 0.0 };
                self.collect(&font, c.code, c.advance, apart, &em, &glyph)?;
            }
            if self.layer.is_some() && glyph.is_finite() {
                let r = if font.type3.is_some() { self.type3(&font, c.code, &em, res) } else { self.glyph(&font, c.code, c.advance, &glyph, res) };
                pass(r, &mut self.notes)?;
            }
            if next.is_finite() {
                self.tm = next;
            }
        }
        Ok(())
    }

    fn collect(&mut self, font: &Font, code: u32, advance: f64, apart: f64, em: &Matrix, glyph: &Matrix) -> Result<()> {
        let mut chars = ['\0'; 8];
        let mut n = 0;
        if !font.text(code, &mut |c| {
            if n < 8 {
                chars[n] = c;
                n += 1;
            }
        }) {
            // Not known what it says; still a character that's there.
            (chars[0], n) = ('\u{FFFD}', 1);
        }
        let page = em.then(&self.gs.ctm);
        let s = 1.0 / self.scale;
        let at = |x: f64, y: f64| {
            let p = page.apply(x, y);
            [p.0 * s, p.1 * s]
        };
        let (from, to) = if font.is_vertical() { (at(0.0, 0.0), at(0.0, advance)) } else { (at(0.0, 0.0), at(advance, 0.0)) };
        let len = math::hypot(to[0] - from[0], to[1] - from[1]);
        let dir = if len > 1.0e-9 { [(to[0] - from[0]) / len, (to[1] - from[1]) / len] } else { [1.0, 0.0] };
        let m = glyph.then(&self.gs.ctm);
        let wide = if font.is_vertical() { 1.0 } else { advance };
        let b = m.bounds([0.0, font.descent, wide, font.ascent]);
        // Where the next letter of the word would be.
        let to = if font.is_vertical() { to } else { at(advance + apart, 0.0) };
        let place = Place { from, to, size: math::hypot(page.c, page.d) * s, bounds: b.map(|v| v * s), dir };
        match &mut self.text {
            Some(t) => t.add(&chars[..n], &place),
            None => Ok(()),
        }
    }

    fn glyph(&mut self, font: &Font, code: u32, advance: f64, m: &Matrix, res: &Arc<Dict>) -> Result<()> {
        let doc = self.doc;
        let mode = self.gs.mode;
        if mode == 3 || self.gs.size == 0.0 {
            return Ok(());
        }
        let path = doc.glyph(font, code, advance)?;
        if path.is_empty() {
            return Ok(());
        }
        let page = m.then(&self.gs.ctm);
        if mode & 3 != 1 && mode != 7 {
            let lines = flatten(&path, &page, 1.0, &doc.fuel)?;
            self.paint_lines_as_text(&lines, res)?;
        }
        if matches!(mode, 1 | 2 | 5 | 6) {
            let mut p = Path::new();
            p.append(&path, m)?;
            let lines = stroke(&p, &self.gs.pen, &self.gs.ctm, &doc.fuel)?;
            self.paint_lines(&lines, Rule::NonZero, true, res)?;
        }
        if mode >= 4 {
            self.text_clip.get_or_insert_with(Path::new).append(&path, &page)?;
        }
        Ok(())
    }

    /// A glyph's shape isn't moved onto whole pixels, even a rectangle.
    fn paint_lines_as_text(&mut self, lines: &Lines, res: &Arc<Dict>) -> Result<()> {
        if let (Paint::Color(c), Some(layer)) = (&self.gs.fill, &mut self.layer) {
            let style = Style { alpha: self.gs.fill_alpha, blend: self.gs.blend, soft: self.gs.soft.clone() };
            return layer.fill(lines, Rule::NonZero, Ink::Solid(*c), &self.gs.clip, &style, &self.doc.fuel);
        }
        self.paint_lines(lines, Rule::NonZero, false, res)
    }

    #[inline(never)]
    fn type3(&mut self, font: &Font, code: u32, em: &Matrix, res: &Arc<Dict>) -> Result<()> {
        let (Some(t), Some(s)) = (&font.type3, font.procedure(code)) else { return Ok(()) };
        if self.gs.mode == 3 {
            return Ok(());
        }
        let data = self.doc.decode(s)?;
        let keep = (self.gs.clone(), core::mem::take(&mut self.path), self.tm, self.line, self.base, self.uncolored, self.text.take());
        self.gs.ctm = t.matrix.then(em).then(&self.gs.ctm);
        self.base = self.gs.ctm;
        self.gs.stroke = self.gs.fill.clone();
        self.gs.mode = 0;
        let r = self.run(&data, t.resources.as_ref().unwrap_or(res));
        (self.gs, self.path, self.tm, self.line, self.base, self.uncolored, self.text) = keep;
        r
    }
}

fn cap(v: f64) -> Cap {
    match v as i64 {
        1 => Cap::Round,
        2 => Cap::Square,
        _ => Cap::Butt,
    }
}

fn join(v: f64) -> Join {
    match v as i64 {
        1 => Join::Round,
        2 => Join::Bevel,
        _ => Join::Miter,
    }
}

/// Do these resources have a blend mode other than Normal?
fn blends(doc: &Document, res: &Dict) -> Result<bool> {
    let Some(states) = doc.get_dict(res, b"ExtGState")? else { return Ok(false) };
    for (_, o) in states.iter() {
        if let Some(d) = doc.resolve(o)?.dict() {
            let b = doc.get(d, b"BM")?;
            if !b.is_null() && !b.is_name(b"Normal") && !b.is_name(b"Compatible") {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// The image between BI and EI, as a stream.
fn inline_image(p: &mut Parser, doc: &Document) -> Result<Stream> {
    let mut items: Vec<(Arc<[u8]>, Obj)> = Vec::new();
    loop {
        match p.item()? {
            Item::Obj(Obj::Name(k)) => items.add((k, p.object()?))?,
            Item::Word(b"ID") => break,
            Item::End => return Err(Error::Damaged),
            _ => {}
        }
    }
    let dict = Dict::new(items);
    // One white space, then the data.
    let start = (p.pos + 1).min(p.data.len());
    let rest = &p.data[start..];
    // As long as its size says, if it isn't compressed.
    let mut from = 0;
    if dict.get2(b"F", b"Filter").is_null() {
        let int = |a: &[u8], b: &[u8]| dict.get2(a, b).int().unwrap_or(0).clamp(0, 65535) as usize;
        let mask = matches!(dict.get2(b"IM", b"ImageMask"), Obj::Bool(true));
        let comps = match dict.get2(b"CS", b"ColorSpace").name() {
            _ if mask => 1,
            Some(b"RGB" | b"DeviceRGB") => 3,
            Some(b"CMYK" | b"DeviceCMYK") => 4,
            _ => 1,
        };
        let bits = if mask { 1 } else { int(b"BPC", b"BitsPerComponent") };
        from = ((int(b"W", b"Width") * comps * bits).div_ceil(8) * int(b"H", b"Height")).min(rest.len());
    }
    // Then "EI" by itself.
    let mut i = from;
    let end = loop {
        match rest.get(i..i + 2) {
            None => break rest.len(),
            Some(b"EI") if (i == 0 || i == from || is_space(rest[i - 1])) && rest.get(i + 2).is_none_or(|&b| is_space(b)) => {
                // Binary data can have it too: what follows must read as
                // content.
                let next = &rest[i + 2..rest.len().min(i + 12)];
                if next.iter().all(|&b| (32..127).contains(&b) || is_space(b) && b != 0) {
                    break i;
                }
                i += 1;
            }
            _ => i += 1,
        }
    };
    doc.fuel.burn(end / 8)?;
    p.pos = start + (end + 2).min(rest.len());
    if !super::limits::may_take(end) {
        return Err(Error::Memory);
    }
    Ok(Stream { dict: Arc::new(dict), body: Body::Inline(Arc::from(&rest[..end])), num: 0, gen_: 0 })
}
