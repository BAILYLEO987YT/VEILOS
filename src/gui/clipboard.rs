// -----| VEILOS Clipboard Subsystem |-----
//
// Multi-channel clipboard with configurable security and persistence.
// Config driven by VScript (config.vsh):
//   CLIPBOARD_CHANNELS_DEFAULT, CLIPBOARD_LOG_SIZE, CLIPBOARD_LOCATION,
//   CLIPBOARD_FILE_SIZE_LIMIT, CLIPBOARD_MAX_SIZE, CLIPBOARD_STORAGE_DEFAULT

#![allow(dead_code)]

use alloc::vec::Vec;
use alloc::string::String;
use alloc::format;
use spin::Mutex;

// =====================================================================
// -----| Enums |-----
// =====================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardChannel {
    Public,
    Private,
    Sensitive,
    AppRestricted,
}

impl ClipboardChannel {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_uppercase().as_str() {
            "PUBLIC" => Some(Self::Public),
            "PRIVATE" => Some(Self::Private),
            "SENSITIVE" => Some(Self::Sensitive),
            "APP_RESTRICTED" => Some(Self::AppRestricted),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Public => "PUBLIC",
            Self::Private => "PRIVATE",
            Self::Sensitive => "SENSITIVE",
            Self::AppRestricted => "APP_RESTRICTED",
        }
    }
}

/// Persistence behaviour for clipboard entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardStorage {
    /// Stored in the .dat file. Survives reboots.
    Permanent,
    /// Stored in memory only. Lost on reboot.
    Transient,
    /// Cleared after first paste.
    Clear,
}

impl ClipboardStorage {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_uppercase().as_str() {
            "PERMINANT" | "PERMANENT" => Some(Self::Permanent),
            "TRANSIENT" => Some(Self::Transient),
            "CLEAR" => Some(Self::Clear),
            _ => None,
        }
    }
}

// =====================================================================
// -----| Clipboard Data |-----
// =====================================================================

#[derive(Debug, Clone)]
pub enum ClipboardData {
    Text(String),
    FilePaths(Vec<String>),
    Binary(Vec<u8>),
    Empty,
}

impl ClipboardData {
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Text(s) => s.is_empty(),
            Self::FilePaths(v) => v.is_empty(),
            Self::Binary(b) => b.is_empty(),
            Self::Empty => true,
        }
    }
    pub fn preview(&self, max_len: usize) -> String {
        match self {
            Self::Text(s) => {
                if s.len() <= max_len { s.clone() }
                else { let mut p = String::from(&s[..max_len.min(s.len())]); p.push_str("..."); p }
            }
            Self::FilePaths(paths) => {
                if paths.len() == 1 { paths[0].clone() } else { format!("{} files", paths.len()) }
            }
            Self::Binary(b) => format!("[{} bytes]", b.len()),
            Self::Empty => String::from("(empty)"),
        }
    }
}

// =====================================================================
// -----| Clipboard Entry |-----
// =====================================================================

pub struct ClipboardEntry {
    pub data: ClipboardData,
    pub channel: ClipboardChannel,
    pub storage: ClipboardStorage,
    pub timestamp_ms: u64,
    pub source_pid: u32,
    pub key_handle: Option<crate::security::encryption::KeyHandle>,
    pub is_cut: bool,
    /// Set to true after a CLEAR-mode entry has been pasted once.
    pub consumed: bool,
    /// If compressed, holds the index to the compression manifest.
    pub compressed_manifest: Option<usize>,
}

// =====================================================================
// -----| Clipboard Manager |-----
// =====================================================================

pub struct ClipboardManager {
    pub history: Vec<ClipboardEntry>,
    pub max_history: usize,
    pub storage_path: String,
    /// The signed-in user's home: their permanent entries are kept there
    /// (clipboard.dat), not in the shared `storage_path`, so one user's
    /// copies never reach the next. None: nobody, or the guest (kept only
    /// in memory).
    pub user_home: Option<String>,
    pub file_size_limit: usize,
    pub max_entry_size: usize,
    pub active_channel: ClipboardChannel,
    pub default_storage: ClipboardStorage,
}

impl ClipboardManager {
    pub const fn new() -> Self {
        Self {
            history: Vec::new(),
            max_history: 20,
            storage_path: String::new(),
            user_home: None,
            file_size_limit: 2048,
            max_entry_size: 2048,
            active_channel: ClipboardChannel::Public,
            default_storage: ClipboardStorage::Permanent,
        }
    }

    /// Where permanent entries are kept: the signed-in user's home, else
    /// nowhere while someone without one (the guest) is signed in, else the
    /// configured storage_path.
    fn file_path(&self) -> Option<String> {
        match &self.user_home {
            Some(home) => Some(alloc::format!("{}/clipboard.dat", home.trim_end_matches('/'))),
            None if crate::security::users::SESSION.lock().logged_in => None,
            None if self.storage_path.is_empty() => None,
            None => Some(self.storage_path.clone()),
        }
    }

    /// At sign-in: this user's clipboard (`home` None for the guest).
    pub fn start_session(&mut self, home: Option<String>) {
        self.history.clear();
        self.user_home = home;
        self.load_persisted();
    }

    /// At sign-out: keep this user's permanent entries in their home, then
    /// forget everything, so the next user can't paste it.
    pub fn end_session(&mut self) {
        self.persist();
        self.history.clear();
        self.user_home = None;
    }

    pub fn push(&mut self, entry: ClipboardEntry) {
        SEQUENCE.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        self.history.insert(0, entry);
        while self.history.len() > self.max_history { self.history.pop(); }
    }

    /// Get latest non-consumed entry accessible by pid.
    pub fn latest_for_pid(&self, pid: u32) -> Option<usize> {
        self.history.iter().position(|e| {
            if e.consumed { return false; }
            match e.channel {
                ClipboardChannel::AppRestricted => e.source_pid == pid,
                _ => true,
            }
        })
    }

    pub fn copy_text(&mut self, text: String, pid: u32, is_cut: bool) {
        if text.is_empty() { return; }
        let ms = crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed);
        let channel = self.active_channel;
        let storage = self.default_storage;

        let text_bytes = text.as_bytes();
        let use_compression = text_bytes.len() >= 256;

        // Encrypt for non-PUBLIC channels.
        let (data, key_handle, compressed_manifest) = if channel != ClipboardChannel::Public {
            match crate::security::encryption::cen_generate_key(
                crate::security::encryption::FeatureTag::new("clipboard"),
                crate::security::encryption::SecurityLevel::Standard, None,
            ) {
                Ok(kh) => match crate::security::encryption::cen_encrypt(kh, text_bytes, None) {
                    Ok(enc) => (ClipboardData::Binary(enc), Some(kh), None),
                    Err(_) => (ClipboardData::Text(text), None, None),
                },
                Err(_) => (ClipboardData::Text(text), None, None),
            }
        } else {
            if use_compression {
                let m_idx = crate::sys::compression::compress(text_bytes, "clipboard_text");
                (ClipboardData::Empty, None, Some(m_idx))
            } else {
                (ClipboardData::Text(text), None, None)
            }
        };

        self.push(ClipboardEntry {
            data, channel, storage, timestamp_ms: ms,
            source_pid: pid, key_handle, is_cut, consumed: false,
            compressed_manifest,
        });

        // Persist if PERMANENT storage.
        if storage == ClipboardStorage::Permanent { self.persist(); }

        let label = if is_cut { "Cut" } else { "Copied" };
        crate::gui::desktop::notify(
            crate::gui::desktop::NotifCategory::Info, "Clipboard",
            &format!("{} to {} channel", label, channel.as_str()),
        );
    }

    pub fn copy_files(&mut self, paths: Vec<String>, pid: u32, is_cut: bool) {
        if paths.is_empty() { return; }
        let ms = crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed);
        let count = paths.len();
        self.push(ClipboardEntry {
            data: ClipboardData::FilePaths(paths),
            channel: self.active_channel,
            storage: self.default_storage,
            timestamp_ms: ms, source_pid: pid,
            key_handle: None, is_cut, consumed: false,
            compressed_manifest: None,
        });
        if self.default_storage == ClipboardStorage::Permanent { self.persist(); }
        let label = if is_cut { "Cut" } else { "Copied" };
        crate::gui::desktop::notify(
            crate::gui::desktop::NotifCategory::Info, "Clipboard",
            &format!("{} {} file(s)", label, count),
        );
    }

    pub fn paste_text(&mut self, pid: u32) -> Option<String> {
        let idx = self.latest_for_pid(pid)?;
        self.paste_text_at(idx)
    }

    pub fn paste_text_at(&mut self, idx: usize) -> Option<String> {
        if idx >= self.history.len() { return None; }
        if self.history[idx].consumed { return None; }
        
        let result = match &self.history[idx].data {
            ClipboardData::Text(s) => Some(s.clone()),
            ClipboardData::Empty => {
                if let Some(m_idx) = self.history[idx].compressed_manifest {
                    if let Some(dec) = crate::sys::compression::decompress(m_idx) {
                        String::from_utf8(dec).ok()
                    } else { None }
                } else { None }
            }
            ClipboardData::Binary(enc) => {
                if let Some(kh) = self.history[idx].key_handle {
                    crate::security::encryption::cen_decrypt(kh, enc, None).ok()
                        .and_then(|b| core::str::from_utf8(&b).ok().map(String::from))
                } else { None }
            }
            _ => None,
        };
        if self.history[idx].storage == ClipboardStorage::Clear {
            self.history[idx].consumed = true;
        }
        result
    }

    /// Would paste_files(pid) give files? Nothing is used up (a menu's
    /// Paste is greyed out when not).
    pub fn has_files(&self, pid: u32) -> bool {
        let newest = self.history.iter().position(|e| match e.channel {
            ClipboardChannel::AppRestricted => e.source_pid == pid,
            _ => true,
        });
        if newest.is_some_and(|i| self.history[i].consumed && self.history[i].is_cut) {
            return false;
        }
        self.latest_for_pid(pid)
            .is_some_and(|i| matches!(&self.history[i].data, ClipboardData::FilePaths(p) if !p.is_empty()))
    }

    pub fn paste_files(&mut self, pid: u32) -> Option<(Vec<String>, bool)> {
        // A cut that has been pasted leaves nothing to paste, as on Windows
        // (not the entry copied before it).
        let newest = self.history.iter().position(|e| match e.channel {
            ClipboardChannel::AppRestricted => e.source_pid == pid,
            _ => true,
        });
        if let Some(i) = newest {
            if self.history[i].consumed && self.history[i].is_cut {
                return None;
            }
        }
        let idx = self.latest_for_pid(pid)?;
        let result = match &self.history[idx].data {
            ClipboardData::FilePaths(p) => Some((p.clone(), self.history[idx].is_cut)),
            _ => None,
        };
        // A cut is used up by its paste (the files have moved), as on Windows.
        if self.history[idx].storage == ClipboardStorage::Clear || self.history[idx].is_cut {
            self.history[idx].consumed = true;
        }
        result
    }

    /// A paste of `paths` (paste_files) was called off before anything
    /// moved: the cut is there to paste again.
    pub fn restore_cut(&mut self, paths: &[String]) {
        if let Some(e) = self.history.iter_mut().find(|e| e.is_cut && e.consumed
            && matches!(&e.data, ClipboardData::FilePaths(p) if p.as_slice() == paths))
        {
            e.consumed = false;
        }
    }

    // -----| Persistence |-----

    /// Write PERMANENT entries to disk at the configured storage_path.
    pub fn persist(&self) {
        let Some(path) = self.file_path() else { return };
        // Serialize: each entry as a line "CHANNEL|TIMESTAMP|PREVIEW"
        // For v1 we persist only plaintext PUBLIC entries.
        let mut buf = Vec::new();
        buf.extend_from_slice(b"VCLIP1\n");
        for entry in &self.history {
            if entry.storage != ClipboardStorage::Permanent { continue; }
            if entry.consumed { continue; }
            match &entry.data {
                ClipboardData::Text(s) => {
                    let line = format!("T|{}|{}|{}\n",
                        entry.channel.as_str(), entry.timestamp_ms,
                        s.replace('\n', "\\n"));
                    if buf.len() + line.len() <= self.file_size_limit {
                        buf.extend_from_slice(line.as_bytes());
                    }
                }
                ClipboardData::FilePaths(paths) => {
                    let joined = paths.join(";");
                    let line = format!("F|{}|{}|{}|{}\n",
                        entry.channel.as_str(), entry.timestamp_ms,
                        if entry.is_cut { "CUT" } else { "COPY" }, joined);
                    if buf.len() + line.len() <= self.file_size_limit {
                        buf.extend_from_slice(line.as_bytes());
                    }
                }
                ClipboardData::Empty => {
                    if let Some(m_idx) = entry.compressed_manifest {
                        if let Some(dec) = crate::sys::compression::decompress(m_idx) {
                            if let Ok(s) = core::str::from_utf8(&dec) {
                                let line = format!("T|{}|{}|{}\n",
                                    entry.channel.as_str(), entry.timestamp_ms,
                                    s.replace('\n', "\\n"));
                                if buf.len() + line.len() <= self.file_size_limit {
                                    buf.extend_from_slice(line.as_bytes());
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let _ = crate::fs::vfs::VFS.write_file(&path, &buf);
    }

    /// Load persisted entries from disk on boot.
    pub fn load_persisted(&mut self) {
        let Some(path) = self.file_path() else { return };
        let data = match crate::fs::vfs::VFS.read_file(&path) {
            Ok(d) => d,
            Err(_) => return,
        };
        let text = match core::str::from_utf8(&data) {
            Ok(s) => s,
            Err(_) => return,
        };
        let mut lines = text.lines();
        // Check header.
        if lines.next() != Some("VCLIP1") { return; }

        for line in lines {
            let parts: Vec<&str> = line.splitn(4, '|').collect();
            if parts.len() < 4 { continue; }
            let channel = ClipboardChannel::from_str(parts[1]).unwrap_or(ClipboardChannel::Public);
            let timestamp: u64 = parts[2].parse().unwrap_or(0);

            match parts[0] {
                "T" => {
                    let text_content = parts[3].replace("\\n", "\n");
                    self.history.push(ClipboardEntry {
                        data: ClipboardData::Text(text_content),
                        channel, storage: ClipboardStorage::Permanent,
                        timestamp_ms: timestamp, source_pid: 0,
                        key_handle: None, is_cut: false, consumed: false,
                        compressed_manifest: None,
                    });
                }
                "F" => {
                    let fparts: Vec<&str> = parts[3].splitn(2, '|').collect();
                    if fparts.len() == 2 {
                        let is_cut = fparts[0] == "CUT";
                        let paths: Vec<String> = fparts[1].split(';').map(String::from).collect();
                        self.history.push(ClipboardEntry {
                            data: ClipboardData::FilePaths(paths),
                            channel, storage: ClipboardStorage::Permanent,
                            timestamp_ms: timestamp, source_pid: 0,
                            key_handle: None, is_cut, consumed: false,
                            compressed_manifest: None,
                        });
                    }
                }
                _ => {}
            }
        }
        while self.history.len() > self.max_history { self.history.pop(); }
    }
}

pub static CLIPBOARD: Mutex<ClipboardManager> = Mutex::new(ClipboardManager::new());

/// Counts the entries ever copied (GetClipboardSequenceNumber).
pub static SEQUENCE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);

// =====================================================================
// -----| Public API — keyboard shortcuts |-----
// =====================================================================

/// A question above the windows has the keyboard: its own Ctrl+C, X, V or
/// A (open_with), or none (desktop_files' panel), not the focused window's.
fn dialog_takes(key: char) -> bool {
    crate::gui::open_with::clipboard_key(key) || crate::gui::desktop_files::panel_open()
}

pub fn clipboard_copy() {
    if dialog_takes('c') { return; }
    let focused_id = crate::gui::desktop::DESKTOP_WM.lock().focused_id;
    // No window focused: the desktop's (its icons, or the rename box).
    let Some(id) = focused_id else { return crate::gui::desktop_files::clipboard_key('c') };

    if let Some(idx) = crate::userland::apps::text_editor_slot_for_window(id) {
        let selected = crate::userland::apps::TEXT_EDITOR_POOL[idx].lock().selected_text();
        if let Some(selected) = selected {
            CLIPBOARD.lock().copy_text(selected, 0, false);
        }
        return;
    }
    if let Some(idx) = crate::userland::apps::fm_slot_for_window(id) {
        let fm = crate::userland::apps::FILE_MANAGER_POOL[idx].lock();
        // A text box's (renaming, or the address bar), not the files;
        // nothing while a question is open.
        if let Some(edit) = fm.edit_box_ref() {
            let text = edit.selected_text();
            drop(fm);
            if !text.is_empty() { CLIPBOARD.lock().copy_text(text, 0, false); }
            return;
        }
        // What's in the Recycle Bin is restored, not copied out.
        if fm.modal() || fm.in_bin() { return; }
        let paths = fm.selected_paths();
        if !paths.is_empty() { drop(fm); CLIPBOARD.lock().copy_files(paths, 0, false); }
        return;
    }
    if let Some(idx) = crate::userland::apps::terminal_slot_for_window(id) {
        let selected = crate::userland::apps::TERMINAL_POOL[idx].lock().selected_text();
        if let Some(selected) = selected.filter(|t| !t.is_empty()) {
            CLIPBOARD.lock().copy_text(selected, 0, false);
        }
        return;
    }
    // Logs: the entry picked, in full.
    if crate::userland::log_viewer::owns(id) {
        let selected = crate::userland::log_viewer::LOG_VIEWER_POOL[0].lock().selected_text();
        if let Some(selected) = selected {
            CLIPBOARD.lock().copy_text(selected, 0, false);
        }
    }
}

pub fn clipboard_cut() {
    if dialog_takes('x') { return; }
    let focused_id = crate::gui::desktop::DESKTOP_WM.lock().focused_id;
    let Some(id) = focused_id else { return crate::gui::desktop_files::clipboard_key('x') };

    if let Some(idx) = crate::userland::apps::text_editor_slot_for_window(id) {
        let selected = crate::userland::apps::TEXT_EDITOR_POOL[idx].lock().cut_selection();
        if let Some(selected) = selected {
            CLIPBOARD.lock().copy_text(selected, 0, true);
        }
        return;
    }
    if let Some(idx) = crate::userland::apps::fm_slot_for_window(id) {
        let mut fm = crate::userland::apps::FILE_MANAGER_POOL[idx].lock();
        if let Some(edit) = fm.edit_box() {
            let text = edit.selected_text();
            if !text.is_empty() {
                edit.insert_str("");
                drop(fm);
                CLIPBOARD.lock().copy_text(text, 0, true);
            }
            return;
        }
        if fm.modal() || fm.in_bin() { return; }
        let paths = fm.selected_paths();
        if !paths.is_empty() { drop(fm); CLIPBOARD.lock().copy_files(paths, 0, true); }
        return;
    }
}

pub fn clipboard_paste() {
    clipboard_paste_idx(None);
}

pub fn clipboard_paste_at(idx: usize) {
    clipboard_paste_idx(Some(idx));
}

fn clipboard_paste_idx(opt_idx: Option<usize>) {
    if dialog_takes('v') { return; }
    // Search has the keys: into its box.
    if crate::gui::search::is_open() {
        if let Some(text) = CLIPBOARD.lock().paste_text(0) {
            crate::gui::search::paste(&text);
        }
        return;
    }
    let focused_id = crate::gui::desktop::DESKTOP_WM.lock().focused_id;
    let Some(id) = focused_id else {
        // Ctrl+V on the desktop (a menu's "paste from history" has a window).
        if opt_idx.is_none() { crate::gui::desktop_files::clipboard_key('v'); }
        return;
    };

    if let Some(idx) = crate::userland::apps::text_editor_slot_for_window(id) {
        let text = if let Some(history_idx) = opt_idx {
            CLIPBOARD.lock().paste_text_at(history_idx)
        } else {
            CLIPBOARD.lock().paste_text(0)
        };
        if let Some(text) = text {
            crate::userland::apps::TEXT_EDITOR_POOL[idx].lock().insert_text(&text);
        }
        return;
    }
    if let Some(idx) = crate::userland::apps::terminal_slot_for_window(id) {
        let text = if let Some(history_idx) = opt_idx {
            CLIPBOARD.lock().paste_text_at(history_idx)
        } else {
            CLIPBOARD.lock().paste_text(0)
        };
        if let Some(text) = text {
            crate::userland::apps::TERMINAL_POOL[idx].lock().paste(&text);
        }
        return;
    }
    if let Some(idx) = crate::userland::apps::fm_slot_for_window(id) {
        // Into the rename box or the address bar: its text, on one line.
        let (renaming, modal) = {
            let fm = crate::userland::apps::FILE_MANAGER_POOL[idx].lock();
            (fm.edit_box_ref().is_some(), fm.modal())
        };
        if renaming {
            let text = if let Some(history_idx) = opt_idx {
                CLIPBOARD.lock().paste_text_at(history_idx)
            } else {
                CLIPBOARD.lock().paste_text(0)
            };
            if let Some(text) = text {
                let line = text.lines().next().unwrap_or("");
                let mut fm = crate::userland::apps::FILE_MANAGER_POOL[idx].lock();
                if let Some(edit) = fm.edit_box() {
                    let path = edit.path;
                    if !edit.insert_str(line) { drop(fm); crate::userland::apps::refused_notice(path); }
                }
            }
            return;
        }
        if modal { return; }
        let result = CLIPBOARD.lock().paste_files(0);
        if let Some((paths, is_cut)) = result {
            // Into the folder shown; if names there are taken, it asks.
            let mut fm = crate::userland::apps::FILE_MANAGER_POOL[idx].lock();
            let dest_dir = fm.cwd.clone();
            fm.transfer(paths, dest_dir, is_cut, "Clipboard", if is_cut { "Moved" } else { "Pasted" });
        }
        return;
    }
}

/// What to do with a file whose name is already taken in the folder it
/// goes to (the File Manager asks: apps::FileManagerState::transfer; the
/// copy itself is gui::file_ops).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Clash {
    /// Keep both: the new one is named "name (2).ext", and so on.
    KeepBoth,
    /// The new one takes the old one's place.
    Replace,
    /// Leave that file out.
    Skip,
}

/// `dir/name`.
fn join_in(dir: &str, name: &str) -> String {
    if dir == "/" { format!("/{}", name) } else { format!("{}/{}", dir.trim_end_matches('/'), name) }
}

/// The names of `paths` already taken in `dest_dir` by something else (a
/// file going where it already is doesn't count).
pub fn clashes(paths: &[String], dest_dir: &str) -> Vec<String> {
    let vfs = &crate::fs::vfs::VFS;
    paths.iter().filter_map(|src| {
        let name = src.rsplit('/').next().unwrap_or(src);
        let dest = join_in(dest_dir, name);
        (!dest.eq_ignore_ascii_case(src) && vfs.stat(&dest).is_some()).then(|| String::from(name))
    }).collect()
}

pub fn clipboard_select_all() {
    if dialog_takes('a') { return; }
    let focused_id = crate::gui::desktop::DESKTOP_WM.lock().focused_id;
    let Some(id) = focused_id else { return crate::gui::desktop_files::clipboard_key('a') };
    if let Some(idx) = crate::userland::apps::text_editor_slot_for_window(id) {
        crate::userland::apps::TEXT_EDITOR_POOL[idx].lock().select_all();
    } else if let Some(idx) = crate::userland::apps::fm_slot_for_window(id) {
        let mut fm = crate::userland::apps::FILE_MANAGER_POOL[idx].lock();
        if let Some(edit) = fm.edit_box() {
            edit.select_all();
        } else if !fm.modal() {
            fm.select_all();
        }
    } else if let Some(idx) = crate::userland::apps::terminal_slot_for_window(id) {
        crate::userland::apps::TERMINAL_POOL[idx].lock().select_all();
    }
}

