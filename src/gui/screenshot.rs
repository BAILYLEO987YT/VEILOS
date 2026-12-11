//! Screenshots: Print Screen saves the screen as a PNG, Alt+Print Screen
//! the active window, in the user's `Pictures/Screenshots` folder, named as
//! Windows names them ("Screenshot 2026-12-07 101530.png"), and puts it on
//! the clipboard as a picture (CF_DIB), as Windows does.
//!
//! The picture is the frame last drawn (the back buffer), which is what is
//! on the screen: the pointer is drawn by the hardware cursor, not into the
//! frame, so it isn't in the picture, as on Windows.
//!
//! Runs in the GUI task (the key loop in main.rs).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::fs::vfs::VFS;
use crate::gui::desktop::{notify, NotifCategory, WindowState, DESKTOP_WM};
use crate::userland::apps::join_in;

/// Print Screen (`window`: Alt+Print Screen, the active window only).
pub fn take(window: bool) {
    let Some(home) = crate::userland::recycle::home() else { return };
    let (sw, sh) = (crate::gui::ui::screen_w(), crate::gui::ui::screen_h());

    // What to take: the screen, or the active window's frame (title bar
    // and all) on it. No active window: the screen, as on Windows.
    let mut area = (0usize, 0usize, sw, sh);
    if window {
        let wm = DESKTOP_WM.lock();
        if let Some(w) = wm.focused_id.and_then(|id| wm.windows.iter().find(|w| w.id == id)) {
            if w.state != WindowState::Minimized {
                let x0 = w.rect.x.clamp(0, sw as i32) as usize;
                let y0 = w.rect.y.clamp(0, sh as i32) as usize;
                let x1 = (w.rect.x + w.rect.w as i32).clamp(0, sw as i32) as usize;
                let y1 = (w.rect.y + w.rect.h as i32).clamp(0, sh as i32) as usize;
                if x1 > x0 && y1 > y0 {
                    area = (x0, y0, x1 - x0, y1 - y0);
                }
            }
        }
    }

    let Some(pixels) = copy_area(area) else {
        notify(NotifCategory::Warning, "Screenshot", "The screen couldn't be read");
        return;
    };
    // On the clipboard too, as Windows' Print Screen puts it: a picture
    // (CF_DIB) any program pastes.
    if let Some(dib) = dib_of(&pixels, area.2, area.3) {
        let key = crate::gui::clipboard::FormatKey::Std(crate::gui::clipboard::CF_DIB);
        crate::gui::clipboard::CLIPBOARD.lock().copy_formats(alloc::vec![(key, dib)], 0, false);
    }
    let png = crate::gfx::png_write::encode_rgb(&pixels, area.2, area.3);
    drop(pixels);

    let pictures = join_in(&home, "Pictures");
    let folder = join_in(&pictures, "Screenshots");
    for dir in [&pictures, &folder] {
        if !VFS.stat(dir).is_some_and(|s| s.is_dir) && VFS.create_dir(dir).is_err() {
            notify(NotifCategory::Warning, "Screenshot", &format!("{} couldn't be made", dir));
            return;
        }
    }
    let path = free_name(&folder);
    match VFS.write_file(&path, &png) {
        Ok(()) => {
            crate::serial_println!("[SCREENSHOT] {} ({} x {}, {} bytes)", path, area.2, area.3, png.len());
            let name = path.rsplit('/').next().unwrap_or("");
            notify(NotifCategory::Success, "Screenshot saved", &format!("Pictures/Screenshots/{}", name));
            // A File Manager showing the folder lists it.
            crate::userland::apps::refresh_file_managers_in(&folder);
        }
        Err(_) => {
            notify(NotifCategory::Warning, "Screenshot", "The screenshot couldn't be saved: the disk may be full");
        }
    }
}

/// The back buffer's pixels in `area` (x, y, w, h), rows top to bottom.
fn copy_area((x, y, w, h): (usize, usize, usize, usize)) -> Option<Vec<u32>> {
    let sw = crate::gui::ui::screen_w();
    let mut out = Vec::new();
    out.try_reserve_exact(w * h).ok()?;
    // Interrupts off while the buffer is held: the timer ISR draws through
    // it too, and would wait on this task forever.
    x86_64::instructions::interrupts::without_interrupts(|| {
        let bb = crate::gui::ui::BACK_BUFFER.lock();
        let buf = bb.as_ref()?;
        for row in y..y + h {
            let start = row * sw + x;
            out.extend_from_slice(buf.get(start..start + w)?);
        }
        Some(())
    })?;
    Some(out)
}

/// The picture as CF_DIB: a BITMAPINFOHEADER (32 bits a pixel, BI_RGB),
/// then the rows bottom to top. The back buffer's pixels (0x00RRGGBB) are
/// already a DIB's blue, green, red, unused bytes.
fn dib_of(pixels: &[u32], w: usize, h: usize) -> Option<Vec<u8>> {
    let size = 40 + w * h * 4;
    let mut b: Vec<u8> = Vec::new();
    b.try_reserve_exact(size).ok()?;
    for v in [40u32, w as u32, h as u32] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.extend_from_slice(&1u16.to_le_bytes()); // planes
    b.extend_from_slice(&32u16.to_le_bytes()); // bits a pixel
    for v in [0u32, (w * h * 4) as u32, 3780, 3780, 0, 0] {
        // BI_RGB, its size, 96 dpi both ways, no colour table
        b.extend_from_slice(&v.to_le_bytes());
    }
    for row in (0..h).rev() {
        for p in &pixels[row * w..row * w + w] {
            b.extend_from_slice(&(p & 0x00FF_FFFF).to_le_bytes());
        }
    }
    Some(b)
}

/// "Screenshot 2026-12-07 101530.png" in `folder`, or with " (2)" and on
/// if two are taken in the same second.
fn free_name(folder: &str) -> String {
    let t = crate::vsh::shell::wall_clock();
    let stem = format!("Screenshot {:04}-{:02}-{:02} {:02}{:02}{:02}", t.year, t.month, t.day, t.hour, t.minute, t.second);
    let mut path = join_in(folder, &format!("{}.png", stem));
    let mut n = 2;
    while VFS.stat(&path).is_some() {
        path = join_in(folder, &format!("{} ({}).png", stem, n));
        n += 1;
    }
    path
}
