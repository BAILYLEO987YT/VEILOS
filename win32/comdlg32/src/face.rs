//! The File Manager as what's seen of an Open, Save As or Select Folder
//! dialog (nt_abi::picker, the kernel's userland/file_picker.rs). The dialog
//! runs as it does without one: here it's told what the user does there, and
//! says what to show.

use alloc::vec::Vec;
use nt_abi::{picker, status, sys, NtStatus};

use crate::{state, wide, z, FileDialog, Hwnd};

/// VEIL_FILE_PICKER, called directly: ntdll exports no name for it (it's
/// between this DLL and the kernel).
#[unsafe(naked)]
unsafe extern "system" fn file_picker(_op: u64, _dialog: Hwnd, _arg: *mut ()) -> NtStatus {
    core::arch::naked_asm!("mov r10, rcx", "mov eax, {id}", "syscall", "ret", id = const sys::VEIL_FILE_PICKER)
}

/// Show the dialog's folder, name and filters there. The first time makes
/// the window: false if there can't be one, and the dialog itself is shown.
pub fn push(fd: &FileDialog, hwnd: Hwnd) -> bool {
    let mut filters: Vec<u16> = Vec::new();
    for (what, patterns) in &fd.filters {
        filters.extend(z(what));
        filters.extend(z(patterns));
    }
    let or = |s: &[u16], usual: &str| if s.is_empty() { wide(usual) } else { z(s) };
    let title = z(&fd.caption());
    let ok = or(&fd.ok, if fd.save { "Save" } else if fd.folders { "Select" } else { "Open" });
    let label = or(&fd.label, if fd.folders { "Folder" } else { "File name" });
    let folder = z(&fd.folder);
    let name = z(&crate::dlg_text(hwnd, crate::ID_NAME));
    let flag = |on: bool, f: u32| if on { f } else { 0 };
    let mut s = picker::State {
        size: core::mem::size_of::<picker::State>() as u32,
        flags: flag(fd.folders, picker::FOLDERS) | flag(fd.multi, picker::MULTI) | flag(fd.save, picker::SAVE),
        seq: fd.face_seq,
        filter: fd.filter_index.max(1) as u32 - 1,
        filter_count: if fd.folders { 0 } else { fd.filters.len() as u32 },
        reserved: 0,
        title: title.as_ptr(),
        ok: ok.as_ptr(),
        label: label.as_ptr(),
        folder: folder.as_ptr(),
        name: name.as_ptr(),
        filters: filters.as_ptr(),
    };
    unsafe { file_picker(picker::SET, hwnd, &raw mut s as *mut ()) == status::SUCCESS }
}

/// The same for a dialog changed by its program, if it has a face.
pub fn changed(hwnd: Hwnd) {
    if let Some(fd) = state(hwnd).filter(|fd| fd.face) {
        push(fd, hwnd);
    }
}

/// While the dialog asks something in another window.
pub fn busy(hwnd: Hwnd, on: bool) {
    unsafe { file_picker(picker::BUSY, hwnd, on as usize as *mut ()) };
}

/// What the user did next: its number, the kind, an index and a text.
fn take(hwnd: Hwnd) -> Option<(u32, u32, usize, Vec<u16>)> {
    let mut text = alloc::vec![0u16; 1024];
    loop {
        let mut a = picker::Action { kind: 0, seq: 0, index: 0, chars: text.len() as u32, text: text.as_mut_ptr() };
        match unsafe { file_picker(picker::TAKE, hwnd, &raw mut a as *mut ()) } {
            status::SUCCESS => {
                text.truncate((a.chars as usize).saturating_sub(1));
                return Some((a.seq, a.kind, a.index as usize, text));
            }
            status::BUFFER_TOO_SMALL if a.chars as usize > text.len() => text.resize(a.chars as usize, 0),
            _ => return None,
        }
    }
}

/// picker::MESSAGE: do in the dialog what the user did in the window.
/// (Through its own controls, so that it, and the program, notice the same
/// as if it had been done there.)
pub fn act(hwnd: Hwnd) {
    let send = |id: i32, msg: u32, wp: usize, lp: isize| unsafe { crate::SendDlgItemMessageW(hwnd, id, msg, wp, lp) };
    let command = |id: i32, code: u16| unsafe { crate::SendMessageW(hwnd, crate::WM_COMMAND, (code as usize) << 16 | id as usize, 0) };
    let mut any = false;
    while let Some((seq, kind, index, text)) = take(hwnd) {
        // (It may have ended in a handler: then there's no state.)
        let Some(fd) = state(hwnd) else { return };
        fd.face_seq = seq;
        any = true;
        match kind {
            picker::FOLDER => {
                if text != fd.folder {
                    fd.enter(hwnd, text);
                }
            }
            picker::TYPE => {
                send(crate::ID_TYPES, crate::CB_SETCURSEL, index, 0);
                command(crate::ID_TYPES, crate::CBN_SELCHANGE);
            }
            picker::SELECT => {
                select(fd, hwnd, &crate::quoted_names(&text));
                command(crate::ID_LIST, crate::LBN_SELCHANGE);
            }
            picker::NAME => crate::set_text(hwnd, crate::ID_NAME, &text),
            picker::OK => {
                crate::set_text(hwnd, crate::ID_NAME, &text);
                command(crate::IDOK as i32, 0);
            }
            picker::CANCEL => {
                command(crate::IDCANCEL as i32, 0);
            }
            _ => {}
        }
    }
    if any {
        changed(hwnd);
    }
}

/// Select `names` in the dialog's list.
fn select(fd: &FileDialog, hwnd: Hwnd, names: &[Vec<u16>]) {
    let send = |msg: u32, wp: usize, lp: isize| unsafe { crate::SendDlgItemMessageW(hwnd, crate::ID_LIST, msg, wp, lp) };
    // Folders are in brackets there.
    let find = |n: &[u16]| {
        let mut b = alloc::vec![b'[' as u16];
        b.extend_from_slice(n);
        b.push(b']' as u16);
        [z(n), z(&b)].iter().map(|t| send(crate::LB_FINDSTRINGEXACT, usize::MAX, t.as_ptr() as isize)).find(|&i| i >= 0)
    };
    // One that isn't there is new since the folder was read.
    if names.iter().any(|n| find(n).is_none()) {
        fd.fill(hwnd);
    }
    const LB_SETSEL: u32 = 0x0185;
    if fd.multi {
        send(LB_SETSEL, 0, -1);
        for n in names {
            if let Some(i) = find(n) {
                send(LB_SETSEL, 1, i);
            }
        }
    } else if let Some(i) = names.first().and_then(|n| find(n)) {
        send(crate::LB_SETCURSEL, i as usize, 0);
    }
}
