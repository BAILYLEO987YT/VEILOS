//! GLSL's parser: tokens to the syntax tree.

use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::ast::*;
use super::lex::{Log, Sym, Tok, T};

pub struct Parser<'a> {
    t: &'a [Tok],
    p: usize,
    log: &'a mut Log,
    pub structs: BTreeSet<Sym>,
    version: u32,
    depth: u32,
}

type R<T> = Result<T, ()>;

/// Nested this deep, a shader is refused rather than overflowing the stack.
const DEPTH: u32 = 120;

pub fn is_type(s: &str) -> bool {
    super::types::basic(s).is_some()
}

/// Words no shader may use as names (the common ones of every version).
fn reserved(s: &str, version: u32) -> bool {
    matches!(
        s,
        "asm" | "class" | "union" | "enum" | "typedef" | "template" | "this" | "packed" | "goto" | "inline" | "noinline" | "volatile" | "public" | "static"
            | "extern" | "external" | "interface" | "long" | "short" | "double" | "half" | "fixed" | "unsigned" | "input" | "output" | "hvec2" | "hvec3"
            | "hvec4" | "dvec2" | "dvec3" | "dvec4" | "fvec2" | "fvec3" | "fvec4" | "sizeof" | "cast" | "namespace" | "using" | "attribute" | "const"
            | "uniform" | "varying" | "break" | "continue" | "do" | "for" | "while" | "if" | "else" | "in" | "out" | "inout" | "void" | "discard"
            | "return" | "struct" | "invariant" | "true" | "false"
    ) || (version >= 130 && matches!(s, "layout" | "centroid" | "flat" | "smooth" | "noperspective" | "switch" | "case" | "default"))
        && !(s == "layout" && version < 140)
}

impl<'a> Parser<'a> {
    pub fn new(t: &'a [Tok], log: &'a mut Log, version: u32) -> Self {
        Parser { t, p: 0, log, structs: BTreeSet::new(), version, depth: 0 }
    }

    fn peek(&self) -> &T {
        &self.t[self.p.min(self.t.len() - 1)].t
    }
    fn peek_at(&self, n: usize) -> &T {
        &self.t[(self.p + n).min(self.t.len() - 1)].t
    }
    fn at(&self) -> At {
        self.t[self.p.min(self.t.len() - 1)].at
    }
    fn next(&mut self) -> T {
        let t = self.peek().clone();
        if self.p < self.t.len() - 1 {
            self.p += 1;
        }
        t
    }
    fn is(&self, p: &str) -> bool {
        matches!(self.peek(), T::P(x) if *x == p)
    }
    fn word(&self, w: &str) -> bool {
        matches!(self.peek(), T::Id(x) if &**x == w)
    }
    fn eat(&mut self, p: &str) -> bool {
        let y = self.is(p);
        if y {
            self.next();
        }
        y
    }
    fn eat_word(&mut self, w: &str) -> bool {
        let y = self.word(w);
        if y {
            self.next();
        }
        y
    }
    fn shown(&self) -> String {
        match self.peek() {
            T::Id(s) => s.to_string(),
            T::Int(v) => v.to_string(),
            T::Uint(v) => format!("{v}u"),
            T::Float(v) => format!("{v:?}"),
            T::P(p) => p.to_string(),
            T::Eof => "end of shader".to_string(),
        }
    }
    fn fail<X>(&mut self, msg: &str) -> R<X> {
        let s = self.shown();
        let at = self.at();
        self.log.error(at, &format!("'{s}' : syntax error: {msg}"));
        Err(())
    }
    fn want(&mut self, p: &'static str) -> R<()> {
        if self.eat(p) { Ok(()) } else { self.fail(&format!("expected '{p}'")) }
    }
    fn name(&mut self) -> R<Sym> {
        match self.peek().clone() {
            T::Id(s) if !reserved(&s, self.version) && (!is_type(&s) || !super::types::keyword_in(&s, self.version)) => {
                self.next();
                Ok(s)
            }
            T::Id(_) => self.fail("a reserved word can't be a name"),
            _ => self.fail("expected a name"),
        }
    }

    // -----| expressions |-----

    pub fn expr(&mut self) -> R<Ex> {
        let mut a = self.assign()?;
        while self.is(",") {
            let at = self.at();
            self.next();
            let b = self.assign()?;
            a = Ex { at, k: Ek::Comma(Box::new(a), Box::new(b)) };
        }
        Ok(a)
    }

    pub fn assign(&mut self) -> R<Ex> {
        self.depth += 1;
        if self.depth > DEPTH {
            self.depth -= 1;
            return self.fail("nested too deeply");
        }
        let r = self.assign_in();
        self.depth -= 1;
        r
    }

    fn assign_in(&mut self) -> R<Ex> {
        let a = self.binary(0)?;
        let at = self.at();
        if self.eat("?") {
            let b = self.expr()?;
            self.want(":")?;
            let c = self.assign()?;
            return Ok(Ex { at, k: Ek::Cond(Box::new(a), Box::new(b), Box::new(c)) });
        }
        let op = match self.peek() {
            T::P("=") => "=",
            T::P("+=") => "+",
            T::P("-=") => "-",
            T::P("*=") => "*",
            T::P("/=") => "/",
            T::P("%=") => "%",
            T::P("&=") => "&",
            T::P("|=") => "|",
            T::P("^=") => "^",
            T::P("<<=") => "<<",
            T::P(">>=") => ">>",
            _ => return Ok(a),
        };
        self.next();
        let b = self.assign()?;
        Ok(Ex { at, k: Ek::Assign(op, Box::new(a), Box::new(b)) })
    }

    fn binary(&mut self, min: u32) -> R<Ex> {
        let mut a = self.unary()?;
        let mut long = 0;
        loop {
            let T::P(op) = *self.peek() else { return Ok(a) };
            let prec = match op {
                "||" => 1,
                "^^" => 2,
                "&&" => 3,
                "|" => 4,
                "^" => 5,
                "&" => 6,
                "==" | "!=" => 7,
                "<" | ">" | "<=" | ">=" => 8,
                "<<" | ">>" => 9,
                "+" | "-" => 10,
                "*" | "/" | "%" => 11,
                _ => return Ok(a),
            };
            if prec <= min {
                return Ok(a);
            }
            // A long chain makes a tree as deep as it is long.
            long += 1;
            if long > 2000 {
                return self.fail("expression is too long");
            }
            let at = self.at();
            self.next();
            let b = self.binary(prec)?;
            a = Ex { at, k: Ek::Bin(op, Box::new(a), Box::new(b)) };
        }
    }

    fn unary(&mut self) -> R<Ex> {
        let at = self.at();
        let op = match self.peek() {
            T::P(p @ ("+" | "-" | "!" | "~")) => *p,
            T::P("++") | T::P("--") => {
                let inc = self.is("++");
                self.next();
                self.deeper()?;
                let e = self.unary();
                self.depth -= 1;
                return Ok(Ex { at, k: Ek::Inc(inc, false, Box::new(e?)) });
            }
            _ => return self.postfix(),
        };
        self.next();
        self.deeper()?;
        let e = self.unary();
        self.depth -= 1;
        Ok(Ex { at, k: Ek::Un(op, Box::new(e?)) })
    }

    fn deeper(&mut self) -> R<()> {
        if self.depth >= DEPTH {
            return self.fail("nested too deeply");
        }
        self.depth += 1;
        Ok(())
    }

    fn args(&mut self) -> R<Vec<Ex>> {
        // After the '('.
        let mut v = Vec::new();
        if self.eat(")") {
            return Ok(v);
        }
        if self.word("void") && matches!(self.peek_at(1), T::P(")")) {
            self.next();
            self.next();
            return Ok(v);
        }
        loop {
            v.push(self.assign()?);
            if self.eat(")") {
                return Ok(v);
            }
            self.want(",")?;
        }
    }

    fn postfix(&mut self) -> R<Ex> {
        let at = self.at();
        let mut e = match self.next() {
            T::Int(v) => Ex { at, k: Ek::Int(v) },
            T::Uint(v) => Ex { at, k: Ek::Uint(v) },
            T::Float(v) => Ex { at, k: Ek::Float(v) },
            T::P("(") => {
                let e = self.expr()?;
                self.want(")")?;
                e
            }
            T::Id(s) => match &*s {
                "true" => Ex { at, k: Ek::Bool(true) },
                "false" => Ex { at, k: Ek::Bool(false) },
                _ if is_type(&s) || self.structs.contains(&s) && (self.is("(") || self.is("[")) => {
                    let array = self.array()?;
                    if !self.eat("(") {
                        return self.fail("expected '(' after a type's name");
                    }
                    let a = self.args()?;
                    Ex { at, k: Ek::New(TypeSpec { at, name: TypeName::Name(s), array }, a) }
                }
                _ => {
                    if self.eat("(") {
                        let a = self.args()?;
                        Ex { at, k: Ek::Call(s, a) }
                    } else if reserved(&s, self.version) {
                        self.p -= 1;
                        return self.fail("unexpected here");
                    } else {
                        Ex { at, k: Ek::Id(s) }
                    }
                }
            },
            _ => {
                if self.p > 0 && !matches!(self.peek(), T::Eof) {
                    self.p -= 1;
                }
                return self.fail("expected an expression");
            }
        };
        let mut long = 0;
        loop {
            long += 1;
            if long > 500 {
                return self.fail("expression is too long");
            }
            let at = self.at();
            if self.eat("[") {
                let i = self.expr()?;
                self.want("]")?;
                e = Ex { at, k: Ek::Idx(Box::new(e), Box::new(i)) };
            } else if self.eat(".") {
                let T::Id(f) = self.next() else {
                    self.p -= 1;
                    return self.fail("expected a field's name");
                };
                if &*f == "length" && self.eat("(") {
                    self.want(")")?;
                    e = Ex { at, k: Ek::Len(Box::new(e)) };
                } else {
                    e = Ex { at, k: Ek::Field(Box::new(e), f) };
                }
            } else if self.is("++") || self.is("--") {
                let inc = self.is("++");
                self.next();
                e = Ex { at, k: Ek::Inc(inc, true, Box::new(e)) };
            } else {
                return Ok(e);
            }
        }
    }

    // -----| declarations |-----

    fn array(&mut self) -> R<Option<Option<Box<Ex>>>> {
        if !self.eat("[") {
            return Ok(None);
        }
        if self.eat("]") {
            return Ok(Some(None));
        }
        let e = self.assign()?;
        self.want("]")?;
        if self.is("[") {
            return self.fail("arrays of arrays need GLSL 4.30");
        }
        Ok(Some(Some(Box::new(e))))
    }

    fn quals(&mut self) -> R<(Quals, bool)> {
        let mut q = Quals::default();
        let mut any = false;
        loop {
            let T::Id(s) = self.peek().clone() else { return Ok((q, any)) };
            let at = self.at();
            let mut store = |me: &mut Self, s: Storage| {
                if q.storage != Storage::None {
                    me.log.error(at, "more than one storage qualifier");
                }
                q.storage = s;
            };
            match &*s {
                "const" => q.is_const = true,
                "in" => store(self, Storage::In),
                "out" => store(self, Storage::Out),
                "inout" => store(self, Storage::InOut),
                "uniform" => store(self, Storage::Uniform),
                "attribute" => store(self, Storage::Attribute),
                "varying" => store(self, Storage::Varying),
                "centroid" if self.version >= 120 => q.centroid = true,
                "invariant" if self.version >= 120 => q.invariant = true,
                "flat" | "smooth" | "noperspective" if self.version >= 130 => {
                    if q.interp.is_some() {
                        self.log.error(at, "more than one interpolation qualifier");
                    }
                    q.interp = Some(match &*s {
                        "flat" => Interp::Flat,
                        "smooth" => Interp::Smooth,
                        _ => Interp::NoPersp,
                    });
                }
                "highp" | "mediump" | "lowp" if self.version >= 130 => {}
                "layout" if matches!(self.peek_at(1), T::P("(")) => {
                    self.next();
                    self.next();
                    loop {
                        let at = self.at();
                        let T::Id(n) = self.next() else {
                            self.p -= 1;
                            return self.fail("expected a layout qualifier");
                        };
                        let v = if self.eat("=") { Some(self.binary(0)?) } else { None };
                        q.layout.push((at, n, v));
                        if !self.eat(",") {
                            break;
                        }
                    }
                    self.want(")")?;
                    any = true;
                    continue;
                }
                _ => return Ok((q, any)),
            }
            any = true;
            self.next();
        }
    }

    fn type_spec(&mut self) -> R<TypeSpec> {
        let at = self.at();
        if self.eat_word("struct") {
            let name = if self.is("{") { Sym::from(format!("#anon{}", self.p)) } else { self.name()? };
            self.structs.insert(name.clone());
            self.want("{")?;
            let mut fields = Vec::new();
            while !self.eat("}") {
                fields.push(self.field()?);
            }
            let array = self.array()?;
            return Ok(TypeSpec { at, name: TypeName::Struct(Arc::new(StructDef { at, name, fields })), array });
        }
        match self.peek().clone() {
            T::Id(s) if is_type(&s) || self.structs.contains(&s) => {
                self.next();
                let array = self.array()?;
                Ok(TypeSpec { at, name: TypeName::Name(s), array })
            }
            _ => self.fail("expected a type"),
        }
    }

    /// A struct's or block's member line.
    fn field(&mut self) -> R<Decl> {
        let at = self.at();
        self.deeper()?;
        let r = (|| {
            let (q, _) = self.quals()?;
            let ty = self.type_spec()?;
            let vars = self.declarators(false)?;
            Ok(Decl { at, q, ty, vars })
        })();
        self.depth -= 1;
        r
    }

    fn declarators(&mut self, init: bool) -> R<Vec<Declarator>> {
        let mut v = Vec::new();
        if self.eat(";") {
            return Ok(v);
        }
        loop {
            let at = self.at();
            let name = self.name()?;
            let array = self.array()?;
            let init = if init && self.eat("=") { Some(self.assign()?) } else { None };
            v.push(Declarator { at, name, array, init });
            if self.eat(";") {
                return Ok(v);
            }
            if !self.is(",") {
                return self.fail("expected ',' or ';'");
            }
            self.next();
        }
    }

    /// Whether a declaration starts here (rather than an expression).
    fn starts_decl(&self) -> bool {
        let T::Id(s) = self.peek() else { return false };
        match &**s {
            "const" | "struct" | "in" | "out" | "inout" | "uniform" | "attribute" | "varying" | "highp" | "mediump" | "lowp" | "flat" | "smooth"
            | "noperspective" | "centroid" | "invariant" => matches!(self.peek_at(1), T::Id(_)) || &**s == "struct",
            _ if is_type(s) || self.structs.contains(s) => {
                // `T name`, or `T[...] name`.
                match self.peek_at(1) {
                    T::Id(_) => true,
                    T::P("[") => {
                        let mut n = 2;
                        let mut level = 1;
                        while level > 0 {
                            match self.peek_at(n) {
                                T::P("[") => level += 1,
                                T::P("]") => level -= 1,
                                T::Eof => return false,
                                _ => {}
                            }
                            n += 1;
                        }
                        matches!(self.peek_at(n), T::Id(_))
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    // -----| statements |-----

    /// Past the next ';' or to a '}', after an error.
    fn recover(&mut self) {
        let mut level = 0;
        loop {
            match self.peek() {
                T::Eof => return,
                T::P(";") if level == 0 => {
                    self.next();
                    return;
                }
                T::P("{") => level += 1,
                T::P("}") => {
                    if level == 0 {
                        return;
                    }
                    level -= 1;
                    if level == 0 {
                        self.next();
                        return;
                    }
                }
                _ => {}
            }
            self.next();
        }
    }

    /// Statements up to the closing '}' (taken).
    fn block(&mut self) -> R<Vec<St>> {
        let mut v = Vec::new();
        loop {
            if self.eat("}") {
                return Ok(v);
            }
            if matches!(self.peek(), T::Eof) {
                return self.fail("expected '}'");
            }
            let before = self.p;
            match self.stmt() {
                Ok(s) => v.push(s),
                Err(()) => {
                    self.recover();
                    if self.p == before {
                        self.next();
                    }
                }
            }
        }
    }

    fn cond(&mut self) -> R<CondEx> {
        if self.starts_decl() {
            let at = self.at();
            let (q, _) = self.quals()?;
            let ty = self.type_spec()?;
            let vat = self.at();
            let name = self.name()?;
            self.want("=")?;
            let init = self.assign()?;
            return Ok(CondEx::Decl(Box::new(Decl { at, q, ty, vars: alloc::vec![Declarator { at: vat, name, array: None, init: Some(init) }] })));
        }
        Ok(CondEx::Ex(self.expr()?))
    }

    fn stmt(&mut self) -> R<St> {
        self.deeper()?;
        let r = self.stmt_in();
        self.depth -= 1;
        r
    }

    fn stmt_in(&mut self) -> R<St> {
        let at = self.at();
        let st = |k| Ok(St { at, k });
        if self.eat("{") {
            return st(Sk::Block(self.block()?));
        }
        if self.eat(";") {
            return st(Sk::Expr(None));
        }
        if let T::Id(w) = self.peek().clone() {
            match &*w {
                "if" => {
                    self.next();
                    self.want("(")?;
                    let c = self.expr()?;
                    self.want(")")?;
                    let a = self.stmt()?;
                    let b = if self.eat_word("else") { Some(Box::new(self.stmt()?)) } else { None };
                    return st(Sk::If(c, Box::new(a), b));
                }
                "while" => {
                    self.next();
                    self.want("(")?;
                    let c = self.cond()?;
                    self.want(")")?;
                    return st(Sk::While(c, Box::new(self.stmt()?)));
                }
                "do" => {
                    self.next();
                    let b = self.stmt()?;
                    if !self.eat_word("while") {
                        return self.fail("expected 'while'");
                    }
                    self.want("(")?;
                    let c = self.expr()?;
                    self.want(")")?;
                    self.want(";")?;
                    return st(Sk::DoWhile(Box::new(b), c));
                }
                "for" => {
                    self.next();
                    self.want("(")?;
                    let iat = self.at();
                    let init = if self.eat(";") {
                        None
                    } else if self.starts_decl() {
                        let (q, _) = self.quals()?;
                        let ty = self.type_spec()?;
                        let vars = self.declarators(true)?;
                        Some(Box::new(St { at: iat, k: Sk::Decl(Decl { at: iat, q, ty, vars }) }))
                    } else {
                        let e = self.expr()?;
                        self.want(";")?;
                        Some(Box::new(St { at: iat, k: Sk::Expr(Some(e)) }))
                    };
                    let c = if self.is(";") { None } else { Some(self.cond()?) };
                    self.want(";")?;
                    let step = if self.is(")") { None } else { Some(self.expr()?) };
                    self.want(")")?;
                    return st(Sk::For(init, c, step, Box::new(self.stmt()?)));
                }
                "switch" if self.version >= 130 => {
                    self.next();
                    self.want("(")?;
                    let e = self.expr()?;
                    self.want(")")?;
                    self.want("{")?;
                    return st(Sk::Switch(e, self.block()?));
                }
                "case" if self.version >= 130 => {
                    self.next();
                    let e = self.expr()?;
                    self.want(":")?;
                    return st(Sk::Case(Some(e)));
                }
                "default" if self.version >= 130 => {
                    self.next();
                    self.want(":")?;
                    return st(Sk::Case(None));
                }
                "break" | "continue" | "discard" => {
                    self.next();
                    self.want(";")?;
                    return st(match &*w {
                        "break" => Sk::Break,
                        "continue" => Sk::Continue,
                        _ => Sk::Discard,
                    });
                }
                "return" => {
                    self.next();
                    let e = if self.is(";") { None } else { Some(self.expr()?) };
                    self.want(";")?;
                    return st(Sk::Return(e));
                }
                "precision" if self.version >= 130 => {
                    self.precision()?;
                    return st(Sk::Expr(None));
                }
                _ => {}
            }
        }
        if self.starts_decl() {
            let (q, _) = self.quals()?;
            let ty = self.type_spec()?;
            let vars = self.declarators(true)?;
            return st(Sk::Decl(Decl { at, q, ty, vars }));
        }
        let e = self.expr()?;
        self.want(";")?;
        st(Sk::Expr(Some(e)))
    }

    fn precision(&mut self) -> R<()> {
        self.next();
        if !(self.eat_word("highp") || self.eat_word("mediump") || self.eat_word("lowp")) {
            return self.fail("expected a precision qualifier");
        }
        self.type_spec()?;
        self.want(";")
    }

    // -----| the whole shader |-----

    pub fn shader(&mut self) -> Vec<Item> {
        let mut v = Vec::new();
        while !matches!(self.peek(), T::Eof) {
            let before = self.p;
            match self.item() {
                Ok(Some(i)) => v.push(i),
                Ok(None) => {}
                Err(()) => {
                    self.recover();
                    self.eat("}");
                    if self.p == before {
                        self.next();
                    }
                }
            }
        }
        v
    }

    fn item(&mut self) -> R<Option<Item>> {
        if self.eat(";") {
            return Ok(None);
        }
        let at = self.at();
        if self.word("precision") && self.version >= 130 {
            self.precision()?;
            return Ok(None);
        }
        // `invariant a, b;` and `centroid varying`-less redeclarations.
        if self.word("invariant") && matches!(self.peek_at(1), T::Id(_)) && matches!(self.peek_at(2), T::P(";" | ",")) {
            self.next();
            let mut names = Vec::new();
            loop {
                names.push(self.name()?);
                if self.eat(";") {
                    return Ok(Some(Item::Invariant(at, names)));
                }
                self.want(",")?;
            }
        }
        let (q, any) = self.quals()?;
        if any && self.eat(";") {
            return Ok(Some(Item::Layout(at, q)));
        }
        // An interface block: a qualifier, a name, '{'.
        if any && matches!((self.peek(), self.peek_at(1)), (T::Id(_), T::P("{"))) && !self.word("struct") {
            let name = self.name()?;
            self.next();
            let mut fields = Vec::new();
            while !self.eat("}") {
                fields.push(self.field()?);
            }
            let (mut instance, mut array) = (None, None);
            if !self.eat(";") {
                instance = Some(self.name()?);
                array = self.array()?;
                self.want(";")?;
            }
            return Ok(Some(Item::Block(Arc::new(Block { at, q, name, fields, instance, array }))));
        }
        let ty = self.type_spec()?;
        // A function?
        if matches!((self.peek(), self.peek_at(1)), (T::Id(_), T::P("("))) {
            let fat = self.at();
            let name = self.name()?;
            self.next();
            let mut params = Vec::new();
            if self.word("void") && matches!(self.peek_at(1), T::P(")")) {
                self.next();
            }
            if !self.eat(")") {
                loop {
                    let at = self.at();
                    let (q, _) = self.quals()?;
                    let ty = self.type_spec()?;
                    let name = if matches!(self.peek(), T::Id(_)) { Some(self.name()?) } else { None };
                    let array = self.array()?;
                    params.push(Param { at, q, ty, name, array });
                    if self.eat(")") {
                        break;
                    }
                    self.want(",")?;
                }
            }
            let body = if self.eat(";") {
                None
            } else {
                self.want("{")?;
                Some(self.block()?)
            };
            return Ok(Some(Item::Fn(Arc::new(FnDef { at: fat, name, ret: ty, params, body }))));
        }
        let vars = self.declarators(true)?;
        Ok(Some(Item::Decl(Arc::new(Decl { at, q, ty, vars }))))
    }
}
