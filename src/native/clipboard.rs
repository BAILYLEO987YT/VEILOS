// -----| native calls: the clipboard's text (ui.clipboard) |-----
//
// The clipboard is the desktop's (gui/clipboard.rs), shared with Windows
// programs. An app reaches it only while one of its windows is the one the
// user is in, so one in the background can't watch what is copied elsewhere,
// nor replace it.

use alloc::string::String;
use veil_abi::{ability, status, Status};

use super::{log, put, VeilSubsystem};
use crate::arch::usercopy;
use crate::gui::clipboard::CLIPBOARD;
use crate::sched::process::Process;

/// The ability, and the user in one of the app's windows.
fn allowed(sub: &VeilSubsystem, proc: &Process, target: &str) -> Result<(), Status> {
    sub.need(proc, ability::UI_CLIPBOARD, target)?;
    if !super::ui::has_focus(proc.pid) {
        log::refused(proc, &sub.app, ability::UI_CLIPBOARD, target, "the user is in another program's window", false);
        return Err(status::DENIED);
    }
    log::allowed(proc, &sub.app, ability::UI_CLIPBOARD, target);
    Ok(())
}

/// veil_clipboard_get(buf, cap, len).
pub fn get_text(sub: &VeilSubsystem, proc: &Process, buf: u64, cap: u64, len: u64) -> Result<Status, Status> {
    if !crate::mm::memory::user_ptr_writable(len, 8) {
        return Err(status::BAD_POINTER);
    }
    allowed(sub, proc, "reading the clipboard")?;
    // A look first: an entry kept until its first paste isn't used up by
    // asking how long it is.
    let text = CLIPBOARD.lock().peek_text(proc.pid).ok_or(status::NOT_FOUND)?;
    // Windows programs end their lines with CR LF.
    let text = if text.contains('\r') { text.replace("\r\n", "\n") } else { text };
    if text.is_empty() {
        return Err(status::NOT_FOUND);
    }
    put(len, text.len() as u64)?;
    if text.len() as u64 > cap {
        return Err(status::TOO_SMALL);
    }
    if !crate::mm::memory::user_ptr_writable(buf, text.len()) || !usercopy::write(buf, text.as_bytes()) {
        return Err(status::BAD_POINTER);
    }
    CLIPBOARD.lock().pasted(proc.pid);
    Ok(status::OK)
}

/// veil_clipboard_set(text, len).
pub fn set_text(sub: &VeilSubsystem, proc: &Process, text: u64, len: u64) -> Result<Status, Status> {
    let text: String = super::ui::read_text(text, len, veil_abi::CLIPBOARD_MAX)?;
    allowed(sub, proc, "copying to the clipboard")?;
    let mut c = CLIPBOARD.lock();
    if text.is_empty() {
        c.copy_formats(alloc::vec::Vec::new(), proc.pid, false);
    } else {
        c.copy_text(text, proc.pid, false);
    }
    Ok(status::OK)
}
