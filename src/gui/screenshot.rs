//! Screenshots: Print Screen saves the screen as a PNG, Alt+Print Screen
//! the active window, in the user's `Pictures/Screenshots` folder, named as
//! Windows names them ("Screenshot 2026-12-07 101530.png"), and puts it on
//! the clipboard as a picture (CF_DIB), as Windows does.
//!
//! The picture is the frame last drawn (the back buffer), which is what is
//! on the screen: the pointer is drawn by the hardware cursor, not into the
//! frame, so it isn't in the picture, as on Windows.
//!
//! A native app with sec.input in force has its `secure` fields and
//! `private` elements covered in the picture (security/secure_input.rs).
//!
//! Runs in the GUI task (the key loop in main.rs).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::fs::vfs::VFS;
use crate::gui::desktop::{notify, NotifCategory, WindowState, DESKTOP_WM};
use crate::gui::shape::WindowShape;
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

    let Some(mut pixels) = copy_area(area) else {
        notify(NotifCategory::Warning, "Screenshot", "The screen couldn't be read");
        return;
    };
    cover_private(&mut pixels, area);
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

/// What a covered element shows in a picture of the screen.
const COVER: u32 = 0x0080_8080;

/// Cover the native apps' private elements (sec.input) in `pixels`, the
/// screen's `area`: where each is seen, inside its window's content and not
/// under a window in front (one with a mask may show it through its
/// clear parts, so it doesn't count).
fn cover_private(pixels: &mut [u32], (ax, ay, aw, ah): (usize, usize, usize, usize)) {
    // A window's lock before DESKTOP_WM (native/ui.rs).
    let private = crate::native::ui::private_rects();
    if private.is_empty() {
        return;
    }
    let wm = DESKTOP_WM.lock();
    let area = (ax as i32, ay as i32, (ax + aw) as i32, (ay + ah) as i32);
    let mut covered = 0usize;
    for (id, rects) in private {
        let Some(win) = wm.windows.iter().find(|w| w.id == id) else { continue };
        if win.state == WindowState::Minimized {
            continue;
        }
        let c = win.content_rect();
        let content = (c.x, c.y, c.x + c.w as i32, c.y + c.h as i32);
        // The windows in front of it, less their round corners.
        let front: Vec<(crate::gui::gui_toolkit::Rect, WindowShape)> = wm
            .windows
            .iter()
            .filter(|w| w.z_order > win.z_order && w.state != WindowState::Minimized)
            .map(|w| (w.rect, w.effective_shape().unwrap_or(WindowShape::Rect)))
            .filter(|(_, s)| !matches!(s, WindowShape::Mask(_)))
            .collect();
        for r in rects {
            let x0 = r.x.max(content.0).max(area.0);
            let y0 = r.y.max(content.1).max(area.1);
            let x1 = (r.x + r.w).min(content.2).min(area.2);
            let y1 = (r.y + r.h).min(content.3).min(area.3);
            for y in y0..y1 {
                for x in x0..x1 {
                    if front.iter().any(|(f, s)| f.contains(x, y) && s.coverage(x - f.x, y - f.y, f.w, f.h) == 255) {
                        continue;
                    }
                    pixels[(y - area.1) as usize * aw + (x - area.0) as usize] = COVER;
                    covered += 1;
                }
            }
        }
    }
    if covered != 0 {
        crate::serial_println!("[SCREENSHOT] {} pixels of private elements covered", covered);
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
