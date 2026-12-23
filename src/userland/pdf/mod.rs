//! PDF: reading a file and drawing its pages, for the viewer
//! (userland::pdf_viewer).
//!
//!   object    objects and their parser       document  the file, its pages
//!   filters   stream filters (and fax)       crypt     passwords, RC4, AES
//!   interp    runs content streams           canvas    layers and blending
//!   raster    fills and strokes              path      paths
//!   color     colour spaces                  function  PDF functions
//!   shading   gradients                      image     pictures
//!   font      PDF fonts: truetype, cff, type1, cmap, tables (encodings)
//!   text      a page's text, for finding and copying
//!   limits    memory and work allowances     math      floats and matrices
//!
//! No kernel dependencies: `alloc` and three crates (zune-jpeg, aes, sha2).
//! tools/pdftest builds it on the host, to compare pages with another
//! renderer and to feed it damaged files.
//!
//! PDFs are untrusted, and in the kernel a panic stops the machine. So:
//! nothing indexes with a number from the file unchecked; large memory is
//! asked for and may be refused; recursion has a depth; every loop burns
//! fuel, and a page that burns too much stops with what it has. Nothing in
//! a file runs or reaches out: JavaScript, launch and link actions, embedded
//! files and external streams are never looked at.

mod canvas;
mod cff;
mod cmap;
mod color;
mod crypt;
mod document;
mod fax;
mod filters;
mod font;
mod function;
mod image;
mod interp;
mod limits;
mod math;
mod object;
mod path;
mod raster;
mod shading;
mod tables;
mod text;
mod truetype;
mod type1;

use alloc::vec::Vec;

pub use document::{Document, Limits};
pub use font::{set_face_source, Face};
pub use interp::Notes;
pub use limits::{set_checkpoint, set_memory_check, Error, Result};
pub use text::{needle, PageText};
pub use truetype::TrueType;

/// A piece of a drawn page: `w` x `h` pixels, 0x00RRGGBB, on white.
pub struct Bitmap {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u32>,
    pub notes: Notes,
}

/// A page's size in pixels at `scale` pixels a point.
pub fn pixel_size(points: (f64, f64), scale: f64) -> (i32, i32) {
    let n = |v: f64| math::to_i32(math::ceil(v * scale - 0.01)).clamp(1, 60_000);
    (n(points.0), n(points.1))
}

/// Every page's size as shown, in points.
pub fn page_sizes(doc: &Document) -> Result<Vec<(f64, f64)>> {
    doc.fuel.fill(doc.limits.open_work);
    let mut v = limits::room_for(doc.page_count())?;
    for i in 0..doc.page_count() {
        v.push(match doc.page(i) {
            Ok(p) => p.size(),
            Err(e) if e.is_fatal() || e == Error::Memory => return Err(e),
            Err(_) => (612.0, 792.0),
        });
    }
    Ok(v)
}

/// Page `index`'s size as shown, in points.
pub fn page_size(doc: &Document, index: usize) -> Result<(f64, f64)> {
    // (Each of these starts a job of its own: one called off before this
    // would still be stopping what it asks.)
    doc.fuel.fill(doc.limits.page_work);
    Ok(doc.page(index)?.size())
}

/// Draw rows `y0` to `y1` of page `index` at `scale` pixels a point.
pub fn render(doc: &Document, index: usize, scale: f64, y0: i32, y1: i32) -> Result<Bitmap> {
    doc.fuel.fill(doc.limits.page_work);
    let page = doc.page(index)?;
    let (w, h) = pixel_size(page.size(), scale);
    let area = raster::Box2::new(0, y0.max(0), w, y1.min(h));
    if area.is_empty() {
        return Err(Error::Damaged);
    }
    // The page is a group of its own, put on white paper when it's done.
    let layer = canvas::Layer::new(area, 0)?;
    let mut run = interp::Interp::new(doc, &page, scale, Some(layer), false)?;
    run.page(&page);
    let (layer, _, notes) = run.finish();
    if notes.stopped == Some(Error::Cancelled) {
        return Err(Error::Cancelled);
    }
    let mut layer = layer.ok_or(Error::Damaged)?;
    layer.on_white();
    Ok(Bitmap { w: area.w(), h: area.h(), px: layer.px, notes })
}

/// The text of page `index`.
pub fn text(doc: &Document, index: usize) -> Result<PageText> {
    doc.fuel.fill(doc.limits.page_work);
    let page = doc.page(index)?;
    let mut run = interp::Interp::new(doc, &page, 1.0, None, true)?;
    run.page(&page);
    let (_, text, notes) = run.finish();
    match notes.stopped {
        Some(Error::Cancelled) => Err(Error::Cancelled),
        // What was read before it stopped.
        _ => Ok(text.unwrap_or_default()),
    }
}
