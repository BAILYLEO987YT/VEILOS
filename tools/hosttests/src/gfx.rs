#[path = "../../../src/gfx/font.rs"]
pub mod font;
#[path = "../../../src/gfx/gif_decoder.rs"]
pub mod gif_decoder;
#[path = "../../../src/gfx/png_write.rs"]
pub mod png_write;
/// The shim gdi32 already compiles font.rs with.
#[path = "../../../win32/gdi32/src/render2d.rs"]
pub mod render2d;
#[path = "../../../src/gfx/icon.rs"]
pub mod icon;
#[path = "../../../src/gfx/vecicon.rs"]
pub mod vecicon;
#[path = "../../../src/gfx/watermarks.rs"]
pub mod watermarks;
