//! The GLSL compiler (WIN32_DESIGN.md G6), versions 1.10 to 3.30:
//!
//!   lex.rs      the preprocessor and tokens
//!   ast.rs      the syntax tree
//!   parse.rs    the parser
//!   types.rs    types
//!   prelude.rs  built-in variables, as GLSL
//!   gen.rs      type checking and code generation
//!   builtin.rs  built-in functions
//!   link.rs     stages into programs
//!   ir.rs       what comes out
//!   vm.rs       runs it, 16 invocations at a time
//!   simd.rs     the mathematics SSE2 hasn't
//!
//! It needs only `alloc`, so tools/hosttests can run it on Linux.

pub mod ast;
pub mod builtin;
pub mod gen;
pub mod ir;
pub mod lex;
pub mod link;
pub mod parse;
pub mod prelude;
pub mod simd;
pub mod types;
pub mod vm;

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

use lex::{Log, Sym};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    Vertex,
    Geometry,
    Fragment,
}

impl Stage {
    pub fn name(self) -> &'static str {
        match self {
            Stage::Vertex => "vertex",
            Stage::Geometry => "geometry",
            Stage::Fragment => "fragment",
        }
    }
}

/// A compiled shader object.
#[derive(Clone)]
pub struct Shader {
    pub stage: Stage,
    pub items: Vec<ast::Item>,
    pub version: u32,
    pub compat: bool,
    pub explicit_attrib: bool,
    pub fragcoord_exts: bool,
    pub ok: bool,
    pub log: String,
}

/// Parse and check the built-in declarations, then `f`.
fn with_prelude<'a>(log: &'a mut Log, stage: Stage, version: u32, compat: bool, check: bool) -> (gen::Gen<'a>, BTreeSet<Sym>) {
    let src = prelude::source(stage, version, compat);
    let mut quiet = Log::default();
    let u = lex::preprocess(&src, &mut quiet, true);
    // (Its own version doesn't matter: the parser is told.)
    let mut p = parse::Parser::new(&u.toks, &mut quiet, version.max(150));
    let items = p.shader();
    let names = core::mem::take(&mut p.structs);
    if quiet.errors > 0 {
        log.error((0, 0), &alloc::format!("internal: {}", quiet.text));
    }
    let mut g = gen::Gen::new(log, stage, version, compat, check);
    g.items(&items, true);
    (g, names)
}

/// glCompileShader. `compat`: whether the context is a compatibility one.
pub fn compile(src: &str, stage: Stage, compat: bool) -> Shader {
    let mut log = Log::default();
    let u = lex::preprocess(src, &mut log, compat);
    let mut s = Shader {
        stage,
        items: Vec::new(),
        version: u.version,
        compat: u.compat && compat || u.version < 140,
        explicit_attrib: u.explicit_attrib,
        fragcoord_exts: u.fragcoord_exts,
        ok: false,
        log: String::new(),
    };
    if stage == Stage::Geometry && u.version < 150 {
        log.error((0, 1), "geometry shaders need GLSL 1.50");
    }
    if log.errors == 0 {
        let (mut g, names) = with_prelude(&mut log, stage, s.version, s.compat, true);
        g.explicit_attrib = s.explicit_attrib;
        g.fragcoord_exts = s.fragcoord_exts;
        let mut plog = Log::default();
        let mut p = parse::Parser::new(&u.toks, &mut plog, s.version);
        p.structs = names;
        s.items = p.shader();
        if plog.errors == 0 {
            g.items(&s.items, false);
        } else {
            g.log.errors += plog.errors;
            g.log.text += &plog.text;
        }
    }
    s.ok = log.errors == 0;
    if !s.ok {
        s.items.clear();
        log.text += &alloc::format!("{} error{}\n", log.errors, if log.errors == 1 { "" } else { "s" });
    }
    s.log = log.text;
    s
}

/// A stage's program from its shader objects.
pub fn link_stage(shaders: &[&Shader], log: &mut Log) -> Option<gen::StageCode> {
    let first = shaders.first()?;
    let version = shaders.iter().map(|s| s.version).max()?;
    let compat = shaders.iter().any(|s| s.compat);
    let before = log.errors;
    let (mut g, _) = with_prelude(log, first.stage, version, compat, false);
    for s in shaders {
        g.version = s.version;
        g.explicit_attrib = s.explicit_attrib;
        g.fragcoord_exts = s.fragcoord_exts;
        g.items(&s.items, false);
    }
    g.version = version;
    let _ = g.main();
    let c = g.finish();
    if log.errors > before {
        return None;
    }
    if !vm::verify(&c.code) {
        log.error((0, 0), "internal: the generated code is not valid");
        return None;
    }
    Some(c)
}
