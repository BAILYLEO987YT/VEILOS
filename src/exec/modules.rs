// =============================================================================
// VEILOS: per-process module loader (WIN32_DESIGN.md, step W1)
// =============================================================================
//
// Maps a Windows program's EXE and every DLL it needs into the process's own
// address space and links them:
//
//   * DLLs are found in /SYSTEM, then in the EXE's folder, loaded once per
//     process, and their own imports resolved in turn (depth first, so cycles
//     terminate: a module is registered before its imports are bound).
//   * Imports bind by name or ordinal, to code or data exports, following
//     forwarders ("w1dep.dep_mul", "NTDLL.RtlAllocateHeap").
//   * API-set names (api-ms-win-core-*, api-ms-win-crt-*) map to the DLL that
//     implements them (`api_set_host`).
//   * A name no DLL on disk exports falls back to the kernel's built-in Win32
//     functions (`dll::DLL_REGISTRY`): a `mov r10,rcx; mov eax,ID; syscall;
//     ret` thunk. Anything else gets its own stub, which returns 0 and logs
//     the name the first time it's called; the stub is writable, so a data
//     import nothing provides can still be written.
//   * Static TLS: each module with a TLS directory gets an index and a block
//     for the main thread (TEB.ThreadLocalStoragePointer).
//   * Startup: a generated routine at INIT_ENTRY calls every module's TLS
//     callbacks and DllMain(DLL_PROCESS_ATTACH), dependencies first, then
//     the EXE's entry point; if that returns, ExitProcess(its value), as
//     Windows' BaseThreadInitThunk does.
//   * PEB.Ldr lists the modules (load, memory and initialisation order).
//   * Sections get their own protection (read-only / writable, NX unless
//     executable) once linking is done.
//   * The Linker stays with the process (Process::linker) for LoadLibrary
//     and GetProcAddress later (`load_at_runtime`, `proc_address`). A DLL
//     that exists only as kernel built-ins gets a pseudo module handle.
//
// A native VEILOS app (NATIVE_ABI_DESIGN.md, `Linker::new_native`) is linked
// by stricter rules, as it has no Windows layer to fall back on: veil.dll
// comes from /SYSTEM only, any other DLL from the app's own folder only, and
// every import must be found in a real export (no API sets, built-in thunks
// or unresolved stubs): anything else fails the load, naming the import in
// the serial log. Its startup ends with veil_exit instead of ExitProcess.
//
// Regions (per process, so fixed addresses don't collide between processes):

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use x86_64::structures::paging::{FrameAllocator, Mapper, Page, PageTableFlags, Size4KiB};
use x86_64::VirtAddr;

use crate::exec::executable::PeFile;
use crate::mm::memory;
use alloc::sync::Arc;
use crate::exec::image::{Mapped, Sec};
use crate::exec::sxs;
use crate::fs::vfs::VFS;
use crate::nt::file::{ImageHold, SharedFile};

/// DLL images, bump-allocated, 64 KiB aligned.
const DLL_REGION: u64 = 0x2_0000_0000;
/// The startup routine (TLS callbacks, DllMains, then the EXE entry point).
pub const INIT_ENTRY: u64 = 0x3_0000_0000;
const INIT_REGION_SIZE: u64 = 0x1_0000;
/// Syscall thunks for built-in functions (read-execute once linked).
const THUNK_REGION: u64 = INIT_ENTRY + INIT_REGION_SIZE;
/// One 32-byte slot per unresolved import (writable: data imports land here).
const UNRESOLVED_REGION: u64 = 0x5_0000_0000;
/// LDR entries, strings, TLS blocks and the TLS pointer array (read-write, NX).
const LOADER_DATA_REGION: u64 = 0x6_0000_0000;
/// Pseudo module handles for DLLs that exist only as kernel built-ins
/// (never mapped: GetProcAddress recognises them).
const BUILTIN_HANDLE_BASE: u64 = 0x4_0000_0000;

/// Syscall IDs `UNRESOLVED_SYSCALL_BASE + n` mean "unresolved import n was
/// called" (`subsystem::WindowsSubsystem`).
pub const UNRESOLVED_SYSCALL_BASE: u64 = 0x0100_0000;

/// Forwarder chains longer than this are treated as broken.
const MAX_FORWARD_DEPTH: u32 = 16;

const SCN_CNT_CODE: u32 = 0x0000_0020;
const SCN_MEM_EXECUTE: u32 = 0x2000_0000;
const SCN_MEM_WRITE: u32 = 0x8000_0000;

const DLL_PROCESS_ATTACH: u64 = 1;

/// The page-table borrows every mapping goes through, plus the list of pages
/// mapped so far (rolled back by the loader if anything fails).
pub struct Mem<'a, M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>> {
    pub mapper: &'a mut M,
    pub fa: &'a mut F,
    pub pages: &'a mut Vec<u64>,
}

impl<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>> Mem<'_, M, F> {
    /// Map `count` zeroed pages at `va`.
    fn map_zeroed(&mut self, va: u64, count: u64, flags: PageTableFlags) -> Result<(), &'static str> {
        for i in 0..count {
            let addr = va + i * 4096;
            let frame = memory::allocate_frame().ok_or("out of memory mapping an image")?;
            memory::map_page_checked(Page::containing_address(VirtAddr::new(addr)), frame, flags, self.mapper, self.fa)?;
            self.pages.push(addr);
            unsafe { core::ptr::write_bytes(addr as *mut u8, 0, 4096) };
        }
        Ok(())
    }

    fn protect(&mut self, va: u64, flags: PageTableFlags) {
        let page = Page::<Size4KiB>::containing_address(VirtAddr::new(va));
        // Whose the page is stays as it was (nt/demand.rs).
        let owned = memory::translate_with_flags(va).map_or(PageTableFlags::empty(), |(_, f)| f & crate::nt::demand::OWNED);
        unsafe {
            let _ = self.mapper.update_flags(page, flags | owned).map(|f| f.flush());
        }
    }
}

const RW: PageTableFlags = PageTableFlags::PRESENT.union(PageTableFlags::WRITABLE).union(PageTableFlags::USER_ACCESSIBLE);

/// A region handed out from the bottom, mapping pages as it grows.
struct Bump {
    next: u64,
    mapped_end: u64,
    limit: u64,
}

impl Bump {
    const fn new(start: u64, limit: u64) -> Self {
        Bump { next: start, mapped_end: start, limit }
    }

    fn alloc<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>, size: u64, align: u64) -> Result<u64, &'static str> {
        let addr = (self.next + align - 1) & !(align - 1);
        let end = addr + size;
        if end > self.limit {
            return Err("loader region full");
        }
        if end > self.mapped_end {
            let pages = (end - self.mapped_end).div_ceil(4096);
            mem.map_zeroed(self.mapped_end, pages, RW)?;
            self.mapped_end += pages * 4096;
        }
        self.next = end;
        Ok(addr)
    }

    fn used(&self, start: u64) -> (u64, usize) {
        (start, (self.mapped_end - start) as usize)
    }
}

/// What an import of a symbol asks for.
#[derive(Clone, Copy)]
enum Sym<'s> {
    Name(&'s str),
    Ordinal(u16),
}

impl Sym<'_> {
    fn describe(&self) -> String {
        match self {
            Sym::Name(n) => String::from(*n),
            Sym::Ordinal(o) => format!("#{}", o),
        }
    }
}

/// Where a DLL name's symbols come from.
struct Provider {
    /// A loaded module (index into `Linker::modules`).
    real: Option<usize>,
    /// Built-in DLL names to try, in order (the requested name, then its host).
    builtin: Vec<String>,
    /// The name as imported, for log lines.
    label: String,
}

struct Module {
    /// Lower-case file name ("w1lib.dll").
    name: String,
    /// Where it was loaded from ("/SYSTEM/w1lib.dll").
    path: String,
    base: u64,
    size: u64,
    /// DllMain or the EXE entry point (absolute), 0 if none.
    entry: u64,
    is_exe: bool,
    pe: PeFile,
    deps: Vec<usize>,
    tls_index: Option<u32>,
    tls_callbacks: Vec<u64>,
    /// Its TLS template (start, end) and zero fill, for each new thread's
    /// block (native threads, `tls_templates`).
    tls_template: Option<(u64, u64, u64)>,
}

impl Module {
    /// Its tables, read where it is mapped.
    fn image(&self) -> Mapped {
        Mapped { base: self.base, size: self.size }
    }
    fn export_by_name(&self, name: &str) -> Option<u32> {
        self.image().export_by_name(self.pe.export_dir, name)
    }
}

/// The loader's own memory (never an address from a file).
fn write_u64(addr: u64, v: u64) {
    unsafe { core::ptr::write_unaligned(addr as *mut u64, v) }
}

/// Built-in function names that must run in user mode (they call back into
/// the program), mapped to the addresses the loader built for them.
pub struct UserModeOverrides {
    pub initterm: u64,
    pub initterm_e: u64,
}

pub struct Linker {
    modules: Vec<Module>,
    exe_dir: String,
    /// Its private assemblies' DLLs (exec/sxs.rs): (name, path).
    private: Vec<(String, String)>,
    /// Which folders the DLL being loaded, and what it needs, may come from
    /// (nt_abi::dll_dirs; 0: the system's and the program's), and the folder
    /// of the DLL itself, if that's one of them.
    dirs: u32,
    dll_dir: Option<String>,
    /// The file of the image section the caller has, which lets it load that
    /// one; and why a DLL that's there wasn't loaded.
    vouched: Option<Arc<SharedFile>>,
    refused: Option<nt_abi::NtStatus>,
    dll_next: u64,
    /// Ranges the process already uses besides modules (its VAD, for loads
    /// at run time): a DLL's preferred base must be clear of them too.
    pub taken: Vec<(u64, u64)>,
    init: Bump,
    thunks: Bump,
    unresolved_slots: Bump,
    data: Bump,
    thunk_by_id: BTreeMap<u32, u64>,
    unresolved_by_name: BTreeMap<String, u64>,
    /// "dll!name" for each unresolved stub, by index.
    pub unresolved: Vec<String>,
    tls_count: u32,
    overrides: UserModeOverrides,
    stats: Stats,
    /// PEB.Ldr, and the modules initialised so far, in order.
    ldr: u64,
    initialized: Vec<usize>,
    /// Pseudo handles handed out for built-in-only DLLs.
    builtin_handles: Vec<String>,
    /// A native app: native linking rules (see the top of this file).
    native: bool,
    /// A mesh kernel run (net/mesh_kernel.rs) or a cell (native/cell.rs):
    /// the startup routine calls this export of the EXE instead of its
    /// entry point.
    kernel: Option<KernelEntry>,
}

/// Where a mesh kernel run or a cell starts: `export(args[0], args[1],
/// args[2])` (veil_abi's VeilMeshKernelFn: input, len, sink; VeilCellFn:
/// the start block), then veil_exit with what it returns.
pub struct KernelEntry {
    pub export: String,
    pub args: [u64; 3],
}

/// `link`'s errors for a KernelEntry that isn't there.
pub const NO_SUCH_EXPORT: &str = "the module has no such export";
pub const EXPORT_NOT_CODE: &str = "the export isn't code in the module";

#[derive(Default)]
struct Stats {
    to_modules: usize,
    to_builtin: usize,
    unresolved: usize,
}

/// The DLL that implements an API-set contract, if `name` is one. VEILOS's
/// own DLLs host the contracts real Windows puts in kernelbase/ucrtbase;
/// kernel32 also hosts those of shlwapi, shcore and combase (COM, WinRT)
/// until those DLLs exist.
pub fn api_set_host(name: &str) -> Option<&'static str> {
    let n = name;
    if !(n.starts_with("api-ms-win-") || n.starts_with("ext-ms-win-")) {
        return None;
    }
    Some(if n.starts_with("api-ms-win-crt-") {
        "ucrtbase.dll"
    } else if n.starts_with("ext-ms-win-") {
        // Optional extensions (branding, shell helpers): not provided yet.
        return None;
    } else if n.starts_with("api-ms-win-mm-time-") {
        "winmm.dll"
    } else if n.starts_with("api-ms-win-rtcore-ntuser-") {
        "user32.dll"
    } else if let Some(n) = n.strip_prefix("api-ms-win-downlevel-") {
        // These say whose they are. Chromium gets CommandLineToArgvW from the
        // shell32 one, and takes a set without it as an empty command line.
        *["shell32", "shlwapi", "user32", "advapi32", "ole32", "version"]
            .iter()
            .zip(&["shell32.dll", "shlwapi.dll", "user32.dll", "advapi32.dll", "ole32.dll", "version.dll"])
            .find(|(host, _)| n.starts_with(**host))?
            .1
    } else {
        "kernel32.dll"
    })
}

/// The name behind an API-set ordinal: some contracts export functions by
/// ordinal only, and the host DLL's ordinals are its own.
fn api_set_ordinal(dll: &str, ordinal: u16) -> Option<&'static str> {
    let n = dll.to_ascii_lowercase();
    match ordinal {
        170 if n.starts_with("api-ms-win-shcore-path-l1-1-") => Some("PathIsNetworkPathW"),
        _ => None,
    }
}

/// Whether a module's ordinals are Windows' own: a program's own DLLs, and
/// those of ours numbered to match (comctl32, ws2_32, wsock32, oleaut32, shlwapi, uxtheme, shell32, winspool, d3d12, d2d1, mmdevapi,
/// xinput1_4, xinput1_3).
fn ordinals_are_windows(m: &Module) -> bool {
    !m.path.to_ascii_lowercase().starts_with("/system/")
        || matches!(m.name.as_str(), "comctl32.dll" | "ws2_32.dll" | "wsock32.dll" | "oleaut32.dll" | "shlwapi.dll" | "uxtheme.dll" | "shell32.dll" | "winspool.drv" | "d3d12.dll" | "d2d1.dll" | "mmdevapi.dll" | "dsound.dll" | "xinput1_4.dll" | "xinput1_3.dll")
}

/// Lower-case, with ".dll" added when there's no extension.
fn normalize(name: &str) -> String {
    let mut n = name.to_ascii_lowercase();
    if !n.contains('.') {
        n.push_str(".dll");
    }
    n
}

/// The first bytes of an image, exactly up to the end of its headers: parsing
/// them gives sections and directories, and nothing that needs the rest.
pub fn read_headers(file: &SharedFile) -> Result<Vec<u8>, &'static str> {
    let mut first = alloc::vec![0u8; 4096];
    let n = file.read_at(0, &mut first).map_err(|_| "can't read the image")?;
    first.truncate(n);
    let pe = first.get(0x3C..0x40).map(|b| u32::from_le_bytes(b.try_into().unwrap())).ok_or("image too small")? as usize;
    let at = pe + 24 + 60;
    let size = first.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).ok_or("truncated PE header")? as usize;
    if size > 1 << 20 {
        return Err("PE headers too large");
    }
    let mut headers = alloc::vec![0u8; size];
    let n = file.read_at(0, &mut headers).map_err(|_| "can't read the image")?;
    headers.truncate(n);
    Ok(headers)
}

impl Linker {
    /// The module an address is in, and how far into it.
    pub fn module_at(&self, address: u64) -> Option<(&str, u64)> {
        let m = self.modules.iter().find(|m| (m.base..m.base + m.size as u64).contains(&address))?;
        Some((&m.name, address - m.base))
    }

    /// Where each of its modules was loaded from (the files it runs, which
    /// must not change under it: the package installer checks).
    pub fn module_paths(&self) -> Vec<String> {
        self.modules.iter().map(|m| m.path.clone()).collect()
    }

    pub fn new(exe_path: &str) -> Self {
        let exe_dir = match exe_path.rfind('/') {
            Some(0) | None => String::from("/"),
            Some(i) => String::from(&exe_path[..i]),
        };
        Linker {
            modules: Vec::new(),
            exe_dir,
            private: Vec::new(),
            dirs: 0,
            dll_dir: None,
            vouched: None,
            refused: None,
            dll_next: DLL_REGION,
            taken: Vec::new(),
            init: Bump::new(INIT_ENTRY, INIT_ENTRY + INIT_REGION_SIZE),
            thunks: Bump::new(THUNK_REGION, UNRESOLVED_REGION),
            unresolved_slots: Bump::new(UNRESOLVED_REGION, LOADER_DATA_REGION),
            data: Bump::new(LOADER_DATA_REGION, LOADER_DATA_REGION + 0x1000_0000),
            thunk_by_id: BTreeMap::new(),
            unresolved_by_name: BTreeMap::new(),
            unresolved: Vec::new(),
            tls_count: 0,
            overrides: UserModeOverrides { initterm: 0, initterm_e: 0 },
            stats: Stats::default(),
            ldr: 0,
            initialized: Vec::new(),
            builtin_handles: Vec::new(),
            native: false,
            kernel: None,
        }
    }

    /// The linker for a native app at `exe_path`.
    pub fn new_native(exe_path: &str) -> Self {
        Linker { native: true, ..Self::new(exe_path) }
    }

    /// Start at a mesh kernel or a cell (an export of the EXE) instead of
    /// the EXE's entry point. Before `link`.
    pub fn set_kernel_entry(&mut self, k: KernelEntry) {
        self.kernel = Some(k);
    }

    /// Set the user-mode `_initterm`/`_initterm_e` (built with the TEB, after
    /// the EXE is mapped).
    pub fn set_user_mode_overrides(&mut self, o: UserModeOverrides) {
        self.overrides = o;
    }

    /// Map an image's headers and sections at `base` (writable for now) and
    /// apply its relocations. Returns SizeOfImage.
    fn map_image(file: &Arc<SharedFile>, headers: &[u8], pe: &mut PeFile, base: u64) -> Result<u64, &'static str> {
        let opt = u32::from_le_bytes(headers.get(0x3C..0x40).ok_or("image too small")?.try_into().unwrap()) as usize + 24;
        let field = |at: usize| headers.get(opt + at..opt + at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).ok_or("truncated PE header");
        let size_of_image = field(56)? as u64;
        let size_of_headers = field(60)?;
        let sections = pe.sections.iter().map(|s| Sec {
            va: s.virtual_address,
            vsize: s.virtual_size,
            raw_ptr: s.pointer_to_raw_data,
            raw_size: s.size_of_raw_data,
            chars: s.characteristics,
        }).collect();
        // Only pages that get touched are read from the file (nt/demand.rs).
        crate::nt::demand::add_image(base, size_of_image, file.clone(), size_of_headers, sections, base.wrapping_sub(pe.image_base), pe.reloc_dir);
        // The import table is in the image; reading it brings in those pages.
        pe.imports = Mapped { base, size: size_of_image }.imports(pe.import_dir)?;
        Ok(size_of_image)
    }

    /// Map the EXE. Low preferred bases are moved up out of the kernel's
    /// shared low 4 GiB.
    pub fn load_exe(&mut self, path: &str, file: &Arc<SharedFile>, headers: &[u8], mut pe: PeFile) -> Result<u64, &'static str> {
        let mut base = pe.image_base;
        if base < 0x1_0000_0000 {
            base |= 0x1_0000_0000;
            crate::trace_println!("[MODULES] low image base {:#x} moved to {:#x}", pe.image_base, base);
        }
        let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
        // ASLR (aslr.rs): this boot's place for this program, if it can move
        // and the place is free.
        let size_of_image = {
            let pe_off = u32::from_le_bytes(headers[0x3C..0x40].try_into().map_err(|_| "truncated PE header")?) as usize;
            u32::from_le_bytes(headers[pe_off + 24 + 56..pe_off + 24 + 60].try_into().map_err(|_| "truncated PE header")?) as u64
        };
        if !crate::mm::aslr::relocs_stripped(headers) {
            if let Some(moved) = (0..crate::mm::aslr::TRIES)
                .filter_map(|t| base.checked_add(crate::mm::aslr::exe_shift(&name, t)))
                .find(|&b| self.base_free(b, size_of_image))
            {
                base = moved;
            }
        }
        // Where the file says, then: which must be somewhere a program can
        // be. Its pages are about to be made the program's to use.
        if !self.base_free(base, size_of_image) {
            return Err("the program's image base can't be used");
        }
        let size = Self::map_image(file, headers, &mut pe, base)?;
        if !self.native {
            self.private = self.private_dlls(path, &Mapped { base, size });
        }
        let entry = if pe.entry_point != 0 { base + pe.entry_point } else { 0 };
        self.push_module(name, String::from(path), base, size, entry, true, pe);
        Ok(base)
    }

    /// What the manifest of the program mapped at `image` says of DLLs in
    /// folders of their own: the one inside it, else the one beside it.
    fn private_dlls(&self, path: &str, image: &Mapped) -> Vec<(String, String)> {
        let file = |path: &str| {
            let there = VFS.stat(path).is_some_and(|s| !s.is_dir && s.size <= sxs::MAX_MANIFEST as u64);
            there.then(|| VFS.read_file(path).ok()).flatten()
        };
        let dir = image.data_dir(2).filter(|d| d.0 != 0);
        let inside = dir.and_then(|(rva, _)| sxs::embedded(rva, &|rva, len| image.bytes(rva as u64, len)));
        let Some(text) = inside.or_else(|| file(&format!("{path}.manifest"))) else { return Vec::new() };
        let dlls = sxs::private_dlls(&self.exe_dir, &sxs::parse(&text), &file);
        for (name, path) in &dlls {
            crate::serial_println!("[MODULES] {} is {} (the program's manifest)", name, path);
        }
        dlls
    }

    /// The program's own file name ("w1test.exe").
    pub fn exe_name(&self) -> Option<String> {
        self.modules.iter().find(|m| m.is_exe).map(|m| m.name.clone())
    }

    /// Where the program was loaded from ("/tests/w1test.exe").
    pub fn exe_path(&self) -> Option<String> {
        self.modules.iter().find(|m| m.is_exe).map(|m| m.path.clone())
    }

    /// Is a module of this (lower-case) name loaded?
    pub fn has_module(&self, name: &str) -> bool {
        self.modules.iter().any(|m| m.name == name)
    }

    fn push_module(&mut self, name: String, path: String, base: u64, size: u64, entry: u64, is_exe: bool, pe: PeFile) -> usize {
        crate::trace_println!("[MODULES] {} at {:#x} ({} KiB)", name, base, size / 1024);
        self.modules.push(Module { name, path, base, size, entry, is_exe, pe, deps: Vec::new(), tls_index: None, tls_callbacks: Vec::new(), tls_template: None });
        self.modules.len() - 1
    }

    /// The DLL file for `name`: /SYSTEM first, then the folder of the DLL
    /// being loaded if that was asked for, then the EXE's folder; only those
    /// the program still looks in (`dirs`). A native app gets veil.dll from
    /// /SYSTEM and nothing else there (the Windows DLLs live there too), and
    /// its own DLLs from its folder.
    fn find_dll_file(&self, name: &str) -> Option<(String, Arc<SharedFile>, Vec<u8>, ImageHold)> {
        let system_only = ["/SYSTEM"];
        let own_only = [self.exe_dir.as_str()];
        let looked_in = |dir| self.dirs == 0 || self.dirs & dir != 0;
        let windows: Vec<&str> = [
            looked_in(nt_abi::dll_dirs::SYSTEM).then_some("/SYSTEM"),
            self.dll_dir.as_deref(),
            looked_in(nt_abi::dll_dirs::APPLICATION).then_some(self.exe_dir.as_str()),
        ].into_iter().flatten().collect();
        let dirs: &[&str] = match (self.native, name == veil_abi::DLL_NAME) {
            (false, _) => &windows,
            (true, true) => &system_only,
            (true, false) => &own_only,
        };
        let mut paths: Vec<String> = dirs.iter().map(|dir| format!("{}/{}", dir.trim_end_matches('/'), name)).collect();
        // A private assembly's comes after the system's, wherever else the
        // program looks.
        if let Some((_, path)) = self.private.iter().find(|p| p.0 == name) {
            paths.insert(dirs.iter().take_while(|dir| **dir == "/SYSTEM").count(), path.clone());
        }
        for path in paths {
            if !crate::security::token::may_load(&path) {
                continue;
            }
            if let Ok(file) = crate::nt::file::open_mapped(&path) {
                // Sealed before anything is read from it (load_found).
                let sealed = ImageHold::new(file.clone());
                if let Ok(headers) = read_headers(&file) {
                    return Some((path, file, headers, sealed));
                }
            }
        }
        None
    }

    /// Load the DLL `name` (already normalised) if it exists on disk.
    fn load_dll<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>, name: &str) -> Result<Option<usize>, &'static str> {
        if let Some(i) = self.modules.iter().position(|m| m.name == name) {
            return Ok(Some(i));
        }
        let Some((path, file, data, sealed)) = self.find_dll_file(name) else { return Ok(None) };
        self.load_found(mem, name, path, file, data, sealed)
    }

    /// Load the DLL at exactly `path`, as LoadLibrary does when given a full
    /// path. A system DLL already loaded stays the only copy of itself.
    fn load_dll_at<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>, path: &str, name: &str) -> Result<Option<usize>, &'static str> {
        let loaded = |m: &Module| {
            m.path.eq_ignore_ascii_case(path) || (m.name == name && m.path.to_ascii_uppercase().starts_with("/SYSTEM/"))
        };
        if let Some(i) = self.modules.iter().position(loaded) {
            return Ok(Some(i));
        }
        if !crate::security::token::may_load(path) {
            return Ok(None);
        }
        let Ok(file) = crate::nt::file::open_mapped(path) else { return Ok(None) };
        let sealed = ImageHold::new(file.clone());
        let Ok(data) = read_headers(&file) else { return Ok(None) };
        self.load_found(mem, name, String::from(path), file, data, sealed)
    }

    /// Load the file of the caller's image section.
    fn load_vouched<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>) -> Result<Option<usize>, nt_abi::NtStatus> {
        let Some(file) = self.vouched.clone() else { return Ok(None) };
        let path = file.path();
        if let Some(i) = self.modules.iter().position(|m| m.path.eq_ignore_ascii_case(&path)) {
            return Ok(Some(i));
        }
        let name = normalize(path.rsplit('/').next().unwrap_or(&path));
        let sealed = ImageHold::new(file.clone());
        let data = read_headers(&file).map_err(|_| nt_abi::status::INVALID_IMAGE_FORMAT)?;
        match self.load_found(mem, &name, path, file, data, sealed) {
            Ok(Some(i)) => Ok(Some(i)),
            Ok(None) => Err(self.refused.unwrap_or(nt_abi::status::INVALID_IMAGE_FORMAT)),
            Err(_) => Err(nt_abi::status::NO_MEMORY),
        }
    }

    /// Map the DLL file that was found, and bind what it imports. `_sealed`
    /// has kept the file from changing since its headers were read, until
    /// its mapping holds it (nt/demand.rs): what runs is what was read.
    fn load_found<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>, name: &str, path: String, file: Arc<SharedFile>, data: Vec<u8>, _sealed: ImageHold) -> Result<Option<usize>, &'static str> {
        let mut pe = match PeFile::parse(&data) {
            Ok(pe) => pe,
            Err(e) => {
                crate::trace_println!("[MODULES] {}: not a usable PE ({}), using built-ins", path, e);
                return Ok(None);
            }
        };
        let (size, stripped) = {
            let pe_off = u32::from_le_bytes(data[0x3C..0x40].try_into().map_err(|_| "truncated PE header")?) as usize;
            let opt = pe_off + 24;
            let size = u32::from_le_bytes(data[opt + 56..opt + 60].try_into().map_err(|_| "truncated PE header")?) as u64;
            // IMAGE_FILE_RELOCS_STRIPPED: the image can only run at its preferred base.
            let chars = u16::from_le_bytes(data[pe_off + 22..pe_off + 24].try_into().map_err(|_| "truncated PE header")?);
            (size, chars & 0x0001 != 0)
        };
        let vouched = self.vouched.as_ref().is_some_and(|v| Arc::ptr_eq(v, &file));
        if let Err(s) = crate::security::mitigation::image_allowed(&path, stripped, vouched) {
            self.refused = Some(s);
            return Ok(None);
        }
        let base = if stripped {
            let lo = pe.image_base;
            if !self.base_free(lo, size) {
                crate::trace_println!("[MODULES] {} can't move (relocations stripped) and its base {:#x} is taken", name, lo);
                return Ok(None);
            }
            lo
        } else if let Some(b) = (0..crate::mm::aslr::TRIES)
            .filter_map(|t| pe.image_base.checked_add(crate::mm::aslr::dll_shift(t)))
            .find(|&b| self.base_free(b, size))
        {
            // Its preferred base moved by one of this boot's ASLR shifts
            // (aslr.rs), as Windows does: then a DLL is at the same address in
            // every process of a boot (the MSYS2 runtime's heap, handed from
            // parent to child, holds pointers into it) and elsewhere after a
            // reboot.
            b
        } else if self.base_free(pe.image_base, size) {
            pe.image_base
        } else {
            let mut b = (self.dll_next + 0xFFFF) & !0xFFFF;
            while !self.base_free(b, size) {
                b = (b + 0x1_0000) & !0xFFFF;
            }
            self.dll_next = b + size;
            b
        };
        Self::map_image(&file, &data, &mut pe, base)?;
        let entry = if pe.entry_point != 0 { base + pe.entry_point } else { 0 };
        let idx = self.push_module(String::from(name), path, base, size, entry, false, pe);
        // Registered before its imports bind, so an import cycle ends here.
        self.bind_imports(mem, idx)?;
        self.load_forward_targets(mem, idx)?;
        Ok(Some(idx))
    }

    /// The DLLs module `idx`'s exports forward to, loaded now as its
    /// dependencies: then they're linked, given TLS indexes and initialized
    /// with it, rather than turning up unprepared when GetProcAddress
    /// follows a forwarder (crypt32 to sspicli, whose Rust runtime uses TLS).
    fn load_forward_targets<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>, idx: usize) -> Result<(), &'static str> {
        let (image, dir, range) = {
            let m = &self.modules[idx];
            (m.image(), m.pe.export_dir as u64, m.pe.export_dir_range)
        };
        let Some((lo, hi)) = range else { return Ok(()) };
        if dir == 0 {
            return Ok(());
        }
        let (Some(count), Some(functions)) = (image.u32(dir + 0x14), image.u32(dir + 0x1C)) else { return Ok(()) };
        let mut targets: Vec<String> = Vec::new();
        for i in 0..count.min(0x1_0000) as u64 {
            let Some(rva) = image.u32(functions as u64 + i * 4) else { break };
            if rva < lo || rva >= hi {
                continue;
            }
            let Some(target) = image.cstr(rva as u64) else { continue };
            if let Some(dot) = target.rfind('.') {
                let dll = normalize(&target[..dot]);
                if dll != self.modules[idx].name && !targets.contains(&dll) {
                    targets.push(dll);
                }
            }
        }
        for dll in targets {
            if let Some(dep) = self.provider(mem, &dll)?.real {
                if dep != idx && !self.modules[idx].deps.contains(&dep) {
                    self.modules[idx].deps.push(dep);
                }
            }
        }
        Ok(())
    }

    /// Can an image of `size` go at `base`? Not below 4 GiB, nor in the
    /// loader's own regions or the top of the address space, nor over a
    /// module, a range the process uses, or a slot shared with the kernel.
    fn base_free(&self, base: u64, size: u64) -> bool {
        let end = match base.checked_add(size) {
            Some(e) => e,
            None => return false,
        };
        let overlaps = |lo: u64, hi: u64| base < hi && lo < end;
        if base < 0x1_0000_0000 || base & 0xFFFF != 0 || end > 0x7F00_0000_0000 {
            return false;
        }
        // INIT_ENTRY..LOADER_DATA_REGION's end: startup code, thunks, stubs, loader data.
        if overlaps(INIT_ENTRY, LOADER_DATA_REGION + 0x1_0000_0000) {
            return false;
        }
        if self.modules.iter().any(|m| overlaps(m.base, m.base + m.size)) || self.taken.iter().any(|&(lo, hi)| overlaps(lo, hi)) {
            return false;
        }
        let mut p = base & !0x3FFF_FFFF;
        while p < end {
            if crate::mm::address_space::is_kernel_slot(p) {
                return false;
            }
            p += 0x4000_0000;
        }
        true
    }

    /// Where symbols imported from `requested` come from.
    fn provider<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>, requested: &str) -> Result<Provider, &'static str> {
        let name = normalize(requested);
        if self.native {
            // No API sets, no built-ins: the DLL itself, or the load fails.
            return match self.load_dll(mem, &name)? {
                Some(i) => Ok(Provider { real: Some(i), builtin: Vec::new(), label: name }),
                None => {
                    crate::serial_println!("[MODULES] native app: {} not found ({})", name,
                        if name == veil_abi::DLL_NAME { "in /SYSTEM" } else { "in the app's folder" });
                    Err(if name == veil_abi::DLL_NAME {
                        "veil.dll isn't installed in /SYSTEM"
                    } else {
                        "a native app imports a DLL that isn't in its folder (only veil.dll and its own DLLs are allowed)"
                    })
                }
            };
        }
        let host = api_set_host(&name);
        let mut real = None;
        if host.is_none() {
            real = self.load_dll(mem, &name)?;
        }
        if real.is_none() {
            if let Some(h) = host {
                real = self.load_dll(mem, h)?;
            }
        }
        let mut builtin = alloc::vec![name.clone()];
        if let Some(h) = host {
            builtin.push(String::from(h));
        }
        Ok(Provider { real, builtin, label: name })
    }

    /// Resolve every import of module `idx` and write its IAT.
    fn bind_imports<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>, idx: usize) -> Result<(), &'static str> {
        const BAD: &str = "an import runs outside the image";
        let image = self.modules[idx].image();
        let imports: Vec<(String, u32, u32)> = self.modules[idx].pe.imports.iter()
            .map(|d| (d.name.clone(), d.original_first_thunk, d.first_thunk)).collect();
        for (dll, oft, ft) in imports {
            let provider = self.provider(mem, &dll)?;
            if let Some(dep) = provider.real {
                if dep != idx && !self.modules[idx].deps.contains(&dep) {
                    self.modules[idx].deps.push(dep);
                }
            }
            let names = if oft != 0 { oft } else { ft } as u64;
            let slots = ft as u64;
            let mut i = 0u64;
            loop {
                let entry = image.u64(names + i * 8).ok_or(BAD)?;
                if entry == 0 {
                    break;
                }
                let name_buf;
                let sym = if entry & (1 << 63) != 0 {
                    match api_set_ordinal(&dll, entry as u16) {
                        Some(n) => Sym::Name(n),
                        None => Sym::Ordinal(entry as u16),
                    }
                } else {
                    name_buf = image.cstr((entry & 0x7FFF_FFFF) + 2).ok_or(BAD)?;
                    Sym::Name(&name_buf)
                };
                let addr = self.resolve(mem, &provider, sym, 0)?;
                if !image.set_u64(slots + i * 8, addr) {
                    return Err(BAD);
                }
                i += 1;
            }
        }
        Ok(())
    }

    /// The address an import of `sym` from `p` binds to.
    fn resolve<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>, p: &Provider, sym: Sym, depth: u32) -> Result<u64, &'static str> {
        // An unknown API-set ordinal would land on whatever the host DLL
        // numbers that way.
        if matches!(sym, Sym::Ordinal(_)) && api_set_host(&p.label).is_some() {
            return self.unresolved_stub(mem, &p.label, sym);
        }
        if let Some(m) = p.real {
            if let Some(addr) = self.export_address(mem, m, sym, depth)? {
                self.stats.to_modules += 1;
                return Ok(addr);
            }
        }
        if self.native {
            crate::serial_println!("[MODULES] native app: {}!{} isn't exported", p.label, sym.describe());
            return Err(if p.label == veil_abi::DLL_NAME {
                "a native app imports a call this kernel's veil.dll doesn't have (built for a newer VEILOS?)"
            } else {
                "a native app imports something its own DLL doesn't export"
            });
        }
        if let Some(addr) = self.builtin_address(mem, p, sym)? {
            self.stats.to_builtin += 1;
            return Ok(addr);
        }
        self.unresolved_stub(mem, &p.label, sym)
    }

    /// `sym` in module `m`'s export table, following forwarders.
    fn export_address<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>, m: usize, sym: Sym, depth: u32) -> Result<Option<u64>, &'static str> {
        let module = &self.modules[m];
        let rva = match sym {
            // ucrtbase's "_o_" entry points (api-ms-win-crt-private) are its
            // ordinary functions under another name.
            Sym::Name(n) => module.export_by_name(n).or_else(|| {
                n.strip_prefix("_o_").filter(|_| module.name == "ucrtbase.dll").and_then(|plain| module.export_by_name(plain))
            }),
            // Our own system DLLs are numbered by the linker, not as Windows
            // numbers them, except where they say so: an import by number
            // would land on some unrelated function. It's missing instead.
            Sym::Ordinal(_) if !ordinals_are_windows(module) => None,
            Sym::Ordinal(o) => module.image().export_by_ordinal(module.pe.export_dir, o),
        };
        let Some(rva) = rva else { return Ok(None) };
        let base = module.base;
        let forwarded = module.pe.export_dir_range.is_some_and(|(lo, hi)| rva >= lo && rva < hi);
        if !forwarded {
            return Ok(Some(base + rva as u64));
        }
        // A forwarder: "DLL.Name" or "DLL.#ordinal".
        let Some(target) = module.image().cstr(rva as u64) else { return Ok(None) };
        let from = module.name.clone();
        if depth >= MAX_FORWARD_DEPTH {
            crate::trace_println!("[MODULES] {}!{}: forwarder chain too long ({})", from, sym.describe(), target);
            return Ok(None);
        }
        let Some(dot) = target.rfind('.') else { return Ok(None) };
        let (dll, name) = (&target[..dot], &target[dot + 1..]);
        let provider = self.provider(mem, dll)?;
        let fsym = match name.strip_prefix('#').and_then(|o| o.parse::<u16>().ok()) {
            Some(o) => Sym::Ordinal(o),
            None => Sym::Name(name),
        };
        if let Some(t) = provider.real {
            if let Some(addr) = self.export_address(mem, t, fsym, depth + 1)? {
                return Ok(Some(addr));
            }
        }
        if !self.native {
            if let Some(addr) = self.builtin_address(mem, &provider, fsym)? {
                return Ok(Some(addr));
            }
        }
        crate::trace_println!("[MODULES] {}!{} forwards to {}, which isn't available", from, sym.describe(), target);
        Ok(None)
    }

    /// A kernel thunk for `sym` if a built-in DLL in `p` provides it.
    fn builtin_address<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>, p: &Provider, sym: Sym) -> Result<Option<u64>, &'static str> {
        let wanted = match sym {
            Sym::Name(n) => String::from(n),
            Sym::Ordinal(o) => format!("Ordinal#{}", o),
        };
        // These call back into the program, so they run in user mode.
        match wanted.as_str() {
            "_initterm" if self.overrides.initterm != 0 => return Ok(Some(self.overrides.initterm)),
            "_initterm_e" if self.overrides.initterm_e != 0 => return Ok(Some(self.overrides.initterm_e)),
            _ => {}
        }
        let id = {
            let reg = crate::exec::dll::DLL_REGISTRY.lock();
            p.builtin.iter()
                .filter_map(|n| reg.get_dll(n))
                .find_map(|d| d.symbols.iter().find(|s| s.name == wanted).map(|s| s.syscall_id as u32))
        };
        let Some(id) = id else { return Ok(None) };
        if let Some(&addr) = self.thunk_by_id.get(&id) {
            return Ok(Some(addr));
        }
        let addr = self.thunks.alloc(mem, 16, 16)?;
        let mut code = [0u8; 16];
        code[..6].copy_from_slice(&[0x49, 0x89, 0xCA, 0x48, 0xC7, 0xC0]); // mov r10, rcx; mov rax, imm32
        code[6..10].copy_from_slice(&id.to_le_bytes());
        code[10..13].copy_from_slice(&[0x0F, 0x05, 0xC3]); // syscall; ret
        // By way of the page's frame: the page itself is read-only once the
        // program runs, which can still ask for one (GetProcAddress).
        let Some((frame, _)) = memory::translate_with_flags(addr) else { return Err("the thunks' page is gone") };
        unsafe { core::ptr::copy_nonoverlapping(code.as_ptr(), (memory::get_phys_mem_offset() + frame).as_mut_ptr::<u8>(), 16) };
        mem.protect(addr, PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE);
        self.thunk_by_id.insert(id, addr);
        Ok(Some(addr))
    }

    /// A stub for an import nothing provides: called, it logs "dll!name" once
    /// and returns 0; used as data, it's 32 writable bytes.
    fn unresolved_stub<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>, dll: &str, sym: Sym) -> Result<u64, &'static str> {
        let key = format!("{}!{}", dll, sym.describe());
        if self.native {
            crate::serial_println!("[MODULES] native app: {} isn't available", key);
            return Err("a native app imports something that isn't available");
        }
        if let Some(&addr) = self.unresolved_by_name.get(&key) {
            return Ok(addr);
        }
        let id = UNRESOLVED_SYSCALL_BASE + self.unresolved.len() as u64;
        let addr = self.unresolved_slots.alloc(mem, 32, 32)?;
        let mut code = [0u8; 11];
        code[0] = 0xB8; // mov eax, imm32
        code[1..5].copy_from_slice(&(id as u32).to_le_bytes());
        code[5..11].copy_from_slice(&[0x49, 0x89, 0xCA, 0x0F, 0x05, 0xC3]); // mov r10, rcx; syscall; ret
        unsafe { core::ptr::copy_nonoverlapping(code.as_ptr(), addr as *mut u8, code.len()) };
        crate::trace_println!("[MODULES] unresolved: {}", key);
        self.unresolved_by_name.insert(key.clone(), addr);
        self.unresolved.push(key);
        self.stats.unresolved += 1;
        Ok(addr)
    }

    /// Bytes from the loader-data region, 16-aligned.
    fn data_alloc<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>, size: u64) -> Result<u64, &'static str> {
        self.data.alloc(mem, size.max(1), 16)
    }

    /// Give module `i` a TLS index if it has a TLS directory, and note its
    /// callbacks. Its data range and zero fill come back for making a block.
    fn assign_tls(&mut self, i: usize) -> Result<Option<(u64, u64, u64)>, &'static str> {
        // Checked: the index is written, and the template copied, by the kernel.
        let Some(tls) = self.modules[i].image().tls()? else { return Ok(None) };
        let index = self.tls_count;
        self.tls_count += 1;
        if tls.index != 0 {
            unsafe { core::ptr::write_unaligned(tls.index as *mut u32, index) };
        }
        let (start, end, zero_fill, cbs) = (tls.start, tls.end, tls.zero_fill, tls.callbacks);
        crate::trace_println!("[MODULES] {}: TLS index {}, {} bytes, {} callback(s)", self.modules[i].name, index, end.saturating_sub(start), cbs.len());
        self.modules[i].tls_index = Some(index);
        self.modules[i].tls_callbacks = cbs;
        self.modules[i].tls_template = Some((start, end, zero_fill));
        Ok(Some((start, end, zero_fill)))
    }

    /// Give every module with a TLS directory an index and a block for the
    /// main thread, and point TEB.ThreadLocalStoragePointer at them. The array
    /// is always there and full size: a DLL loaded later adds to it.
    fn setup_tls<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>, teb: u64, peb: u64) -> Result<(), &'static str> {
        let array = self.data_alloc(mem, nt_abi::layout::TLS_ARRAY_SLOTS as u64 * 8)?;
        for i in 0..self.modules.len() {
            let Some((start, end, zero_fill)) = self.assign_tls(i)? else { continue };
            let template = end.saturating_sub(start);
            let block = self.data_alloc(mem, template + zero_fill)?;
            if template > 0 {
                unsafe { core::ptr::copy_nonoverlapping(start as *const u8, block as *mut u8, template as usize) };
            }
            write_u64(array + self.modules[i].tls_index.unwrap_or(0) as u64 * 8, block);
        }
        write_u64(teb + 0x58, array); // TEB.ThreadLocalStoragePointer
        write_u64(peb + nt_abi::layout::PEB_MAIN_TLS_ARRAY as u64, array);
        Ok(())
    }

    /// Modules in initialisation order: dependencies before the modules that
    /// import them; the EXE last.
    fn init_order(&self) -> Vec<usize> {
        fn visit(l: &Linker, i: usize, seen: &mut Vec<bool>, out: &mut Vec<usize>) {
            if seen[i] {
                return;
            }
            seen[i] = true;
            for &d in &l.modules[i].deps {
                visit(l, d, seen, out);
            }
            out.push(i);
        }
        let mut seen = alloc::vec![false; self.modules.len()];
        let mut out = Vec::new();
        for i in 0..self.modules.len() {
            visit(self, i, &mut seen, &mut out);
        }
        // The EXE runs last, whatever its index.
        if let Some(p) = out.iter().position(|&i| self.modules[i].is_exe) {
            let exe = out.remove(p);
            out.push(exe);
        }
        out
    }

    /// The startup routine at INIT_ENTRY: TLS callbacks and DllMain for each
    /// module in `order`, then the EXE entry point (RCX = PEB), then
    /// ExitProcess with what it returned. Entered like a function
    /// (RSP = 8 mod 16).
    fn write_startup<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>, order: &[usize], peb: u64) -> Result<(), &'static str> {
        let mut code: Vec<u8> = Vec::new();
        code.extend_from_slice(&[0x48, 0x83, 0xEC, 0x28]); // sub rsp, 0x28
        let mut calls = 0;
        for &i in order {
            let m = &self.modules[i];
            let mut targets: Vec<u64> = m.tls_callbacks.clone();
            if !m.is_exe && m.entry != 0 {
                targets.push(m.entry);
            }
            for t in targets {
                code.extend_from_slice(&[0x48, 0xB9]); // mov rcx, imm64 (module handle)
                code.extend_from_slice(&m.base.to_le_bytes());
                code.extend_from_slice(&[0xBA]); // mov edx, imm32 (reason)
                code.extend_from_slice(&(DLL_PROCESS_ATTACH as u32).to_le_bytes());
                // lpReserved: non-NULL for DLLs loaded with the process, as
                // on Windows (Cygwin's DllMain tells static from dynamic
                // loading by it). Programs only test it, so: the PEB.
                code.extend_from_slice(&[0x49, 0xB8]); // mov r8, imm64
                code.extend_from_slice(&peb.to_le_bytes());
                code.extend_from_slice(&[0x48, 0xB8]); // mov rax, imm64
                code.extend_from_slice(&t.to_le_bytes());
                code.extend_from_slice(&[0xFF, 0xD0]); // call rax
                calls += 1;
            }
        }
        // The loader lock ntdll's DllMain took is let go.
        if let Some(done) = self.module_export(mem, "ntdll.dll", "LdrVeilStartupDone") {
            code.extend_from_slice(&[0x48, 0xB8]); // mov rax, imm64
            code.extend_from_slice(&done.to_le_bytes());
            code.extend_from_slice(&[0xFF, 0xD0]); // call rax
        }
        // APCs queued during the DllMains run now, before the entry point, as
        // Windows' loader runs them (Cygwin starts its signal thread so).
        // A native app has no kernel32 (and no APCs).
        if let Some(run_apcs) = self.module_export(mem, "kernel32.dll", "VeilRunApcs").filter(|_| !self.native) {
            code.extend_from_slice(&[0x48, 0xB8]); // mov rax, imm64
            code.extend_from_slice(&run_apcs.to_le_bytes());
            code.extend_from_slice(&[0xFF, 0xD0]); // call rax
        }
        let exe = self.modules.iter().find(|m| m.is_exe).ok_or("no EXE module")?;
        if let Some(k) = &self.kernel {
            // A mesh kernel or a cell: the EXE's own code only, so not a forwarder,
            // inside its image, and in a section that is code.
            let rva = exe.export_by_name(&k.export).ok_or(NO_SUCH_EXPORT)?;
            // Code means a section protect_images maps executable: a data
            // export is refused here instead of faulting when it runs.
            let forwarded = exe.pe.export_dir_range.is_some_and(|(lo, hi)| rva >= lo && rva < hi);
            let in_code = exe.pe.sections.iter().any(|s| {
                let len = s.virtual_size.max(s.size_of_raw_data) as u64;
                s.characteristics & (SCN_MEM_EXECUTE | SCN_CNT_CODE) != 0
                    && (rva as u64) >= s.virtual_address as u64
                    && (rva as u64) < s.virtual_address as u64 + len
            });
            if forwarded || !in_code || rva as u64 >= exe.size {
                return Err(EXPORT_NOT_CODE);
            }
            for (op, v) in [([0x48u8, 0xB9], k.args[0]), ([0x48, 0xBA], k.args[1]), ([0x49, 0xB8], k.args[2]), ([0x48, 0xB8], exe.base + rva as u64)] {
                code.extend_from_slice(&op); // mov rcx / rdx / r8 / rax, imm64
                code.extend_from_slice(&v.to_le_bytes());
            }
            code.extend_from_slice(&[0xFF, 0xD0]); // call rax
        } else {
            code.extend_from_slice(&[0x48, 0xB9]); // mov rcx, imm64 (PEB)
            code.extend_from_slice(&peb.to_le_bytes());
            code.extend_from_slice(&[0x48, 0xB8]); // mov rax, imm64 (EXE entry)
            code.extend_from_slice(&exe.entry.to_le_bytes());
            code.extend_from_slice(&[0xFF, 0xD0]); // call rax
        }
        // The entry point returned: NtTerminateProcess(-1, eax), or for a
        // native app veil_exit(eax).
        let exit_id = if self.native {
            code.extend_from_slice(&[0x41, 0x89, 0xC2]); // mov r10d, eax
            veil_abi::call::EXIT as u32
        } else {
            code.extend_from_slice(&[0x89, 0xC2]); // mov edx, eax
            code.extend_from_slice(&[0x49, 0x83, 0xCA, 0xFF]); // or r10, -1
            nt_abi::sys::NT_TERMINATE_PROCESS
        };
        code.extend_from_slice(&[0xB8]); // mov eax, imm32
        code.extend_from_slice(&exit_id.to_le_bytes());
        code.extend_from_slice(&[0x0F, 0x05]); // syscall
        code.extend_from_slice(&[0x0F, 0x0B]); // ud2: neither returns
        let addr = self.init.alloc(mem, code.len() as u64, 16)?;
        debug_assert_eq!(addr, INIT_ENTRY);
        unsafe { core::ptr::copy_nonoverlapping(code.as_ptr(), addr as *mut u8, code.len()) };
        crate::trace_println!("[MODULES] startup: {} init call(s), then {} entry {:#x}", calls, exe.name, exe.entry);
        Ok(())
    }

    /// A UNICODE_STRING buffer holding `s`; returns (buffer, byte length).
    fn utf16<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>, s: &str) -> Result<(u64, u16), &'static str> {
        let units: Vec<u16> = s.encode_utf16().collect();
        let buf = self.data_alloc(mem, (units.len() as u64 + 1) * 2)?;
        unsafe { crate::arch::usercopy::put_list(buf, &units) };
        Ok((buf, (units.len() * 2) as u16))
    }

    /// Fill PEB.Ldr's three module lists.
    fn write_ldr<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>, ldr: u64, order: &[usize]) -> Result<(), &'static str> {
        const ENTRY_SIZE: u64 = 0x120;
        let mut entries = Vec::with_capacity(self.modules.len());
        for i in 0..self.modules.len() {
            let e = self.data_alloc(mem, ENTRY_SIZE)?;
            let full = format!("C:{}", self.modules[i].path.replace('/', "\\"));
            let (full_buf, full_len) = self.utf16(mem, &full)?;
            let base_name = self.modules[i].path.rsplit('/').next().unwrap_or("").to_string();
            let (base_buf, base_len) = self.utf16(mem, &base_name)?;
            let m = &self.modules[i];
            unsafe {
                let p = e as *mut u8;
                core::ptr::write_unaligned(p.add(0x30) as *mut u64, m.base); // DllBase
                core::ptr::write_unaligned(p.add(0x38) as *mut u64, m.entry); // EntryPoint
                core::ptr::write_unaligned(p.add(0x40) as *mut u32, m.size as u32); // SizeOfImage
                for (off, buf, len) in [(0x48usize, full_buf, full_len), (0x58, base_buf, base_len)] {
                    core::ptr::write_unaligned(p.add(off) as *mut u16, len); // Length
                    core::ptr::write_unaligned(p.add(off + 2) as *mut u16, len + 2); // MaximumLength
                    core::ptr::write_unaligned(p.add(off + 8) as *mut u64, buf);
                }
                // Flags: LDRP_IMAGE_DLL for DLLs, LDRP_ENTRY_PROCESSED.
                core::ptr::write_unaligned(p.add(0x68) as *mut u32, if m.is_exe { 0 } else { 0x4 } | 0x4000);
                core::ptr::write_unaligned(p.add(0x6C) as *mut u16, 0xFFFF); // ObsoleteLoadCount: static
                core::ptr::write_unaligned(p.add(0x6E) as *mut u16, m.tls_index.map_or(0, |t| t as u16));
                let hash = e + 0x70; // HashLinks: empty
                write_u64(hash, hash);
                write_u64(hash + 8, hash);
            }
            entries.push(e);
        }
        // Each list is circular through its head in PEB_LDR_DATA; the links
        // sit at +0x00 (load order), +0x10 (memory order) and +0x20 (init order)
        // in each entry.
        let link = |head: u64, nodes: &[u64]| {
            let mut prev = head;
            for &n in nodes {
                write_u64(prev, n); // Flink
                write_u64(n + 8, prev); // Blink
                prev = n;
            }
            write_u64(prev, head);
            write_u64(head + 8, prev);
        };
        let load: Vec<u64> = entries.clone();
        let memory: Vec<u64> = entries.iter().map(|e| e + 0x10).collect();
        let init: Vec<u64> = order.iter().filter(|&&i| !self.modules[i].is_exe).map(|&i| entries[i] + 0x20).collect();
        link(ldr + 0x10, &load);
        link(ldr + 0x20, &memory);
        link(ldr + 0x30, &init);
        Ok(())
    }

    /// Final page protection for the modules from `first` on: headers
    /// read-only; each section read-only or writable, executable only if it is
    /// code. (Those before it are the program's by now: what VirtualProtect
    /// did to them stays.)
    fn protect_images<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&self, mem: &mut Mem<M, F>, first: usize) {
        // What isn't in yet takes its real protection when it comes in.
        crate::nt::demand::images_linked();
        for m in &self.modules[first..] {
            let pages = m.size.div_ceil(4096) as usize;
            // Per page: (writable, executable); pages no section covers stay read-only, NX.
            let mut want = alloc::vec![(false, false); pages];
            for s in &m.pe.sections {
                let len = (s.virtual_size.max(s.size_of_raw_data)) as u64;
                let first = s.virtual_address as u64 / 4096;
                let last = (s.virtual_address as u64 + len).div_ceil(4096);
                let w = s.characteristics & SCN_MEM_WRITE != 0;
                let x = s.characteristics & (SCN_MEM_EXECUTE | SCN_CNT_CODE) != 0;
                for p in first..last.min(pages as u64) {
                    want[p as usize].0 |= w;
                    want[p as usize].1 |= x;
                }
            }
            for (p, (w, x)) in want.into_iter().enumerate() {
                let mut flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
                if w {
                    flags |= PageTableFlags::WRITABLE;
                }
                if !x {
                    flags |= PageTableFlags::NO_EXECUTE;
                }
                mem.protect(m.base + p as u64 * 4096, flags);
            }
        }
        // Thunks and the startup routine: read-execute. Loader data: NX.
        let rx = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        for (start, len) in [self.thunks.used(THUNK_REGION), self.init.used(INIT_ENTRY)] {
            for p in 0..(len as u64 / 4096) {
                mem.protect(start + p * 4096, rx);
            }
        }
        let (start, len) = self.data.used(LOADER_DATA_REGION);
        for p in 0..(len as u64 / 4096) {
            mem.protect(start + p * 4096, RW | PageTableFlags::NO_EXECUTE);
        }
        // UNRESOLVED_REGION keeps RW and executable on purpose: each slot is
        // a stub that may be called (it logs the missing import) or used as
        // data (an unresolved variable import), so it must be both. It holds
        // only these loader-written slots, never program data.
    }

    /// Link the EXE (already mapped by `load_exe`): load its DLLs, bind every
    /// import, set up TLS, PEB.Ldr and the startup routine, protect the
    /// images. The program then starts at INIT_ENTRY.
    pub fn link<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>, teb: u64, peb: u64, ldr: u64) -> Result<(), &'static str> {
        let exe = self.modules.iter().position(|m| m.is_exe).ok_or("no EXE module")?;
        self.bind_imports(mem, exe)?;
        self.setup_tls(mem, teb, peb)?;
        let order = self.init_order();
        self.ldr = ldr;
        self.initialized = order.clone();
        self.write_ldr(mem, ldr, &order)?;
        self.write_startup(mem, &order, peb)?;
        self.protect_images(mem, 0);
        let names: Vec<&str> = order.iter().map(|&i| self.modules[i].name.as_str()).collect();
        crate::trace_println!("[MODULES] linked {} module(s), init order: {}", self.modules.len(), names.join(", "));
        crate::trace_println!("[MODULES] imports: {} from modules, {} built-in, {} unresolved",
            self.stats.to_modules, self.stats.to_builtin, self.stats.unresolved);
        Ok(())
    }

    /// LoadLibrary: load `name` (a file name or path) into the running
    /// process, it and what it needs from the folders `dirs` says
    /// (nt_abi::dll_dirs; 0: as at startup). `image`: the file itself, which
    /// the caller has a section of. Returns its base and the init calls (TLS
    /// callbacks, then DllMain, dependencies first) for the caller to run in
    /// user mode.
    pub fn load_at_runtime<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>, name: &str, dirs: u32, image: Option<Arc<SharedFile>>) -> Result<(u64, Vec<(u64, u64)>), nt_abi::NtStatus> {
        if dirs & nt_abi::dll_dirs::OF_THE_DLL != 0 {
            let path = crate::nt::file::vfs_path(name).filter(|_| name.contains(['\\', '/']));
            let Some(path) = path else { return Err(nt_abi::status::INVALID_PARAMETER) };
            self.dll_dir = path.rfind('/').map(|i| String::from(&path[..i.max(1)]));
        }
        self.dirs = dirs;
        self.vouched = image;
        self.refused = None;
        let r = self.load_from_dirs(mem, name);
        self.dirs = 0;
        self.dll_dir = None;
        self.vouched = None;
        match (r, self.refused) {
            (Err(nt_abi::status::DLL_NOT_FOUND), Some(why)) => Err(why),
            (r, _) => r,
        }
    }

    fn load_from_dirs<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>, name: &str) -> Result<(u64, Vec<(u64, u64)>), nt_abi::NtStatus> {
        let file = name.rsplit(|c| c == '\\' || c == '/').next().unwrap_or(name);
        let n = normalize(file);
        let first = self.modules.len();
        // A full path means that file. If nothing is there (C:\Windows\System32
        // doesn't exist here), the name is looked for as usual.
        let exact = match crate::nt::file::vfs_path(name) {
            _ if self.vouched.is_some() => self.load_vouched(mem)?,
            Some(path) if file.len() != name.len() => self.load_dll_at(mem, &path, &n).map_err(|_| nt_abi::status::NO_MEMORY)?,
            _ => None,
        };
        let p = match exact {
            Some(i) => Provider { real: Some(i), builtin: Vec::new(), label: n.clone() },
            None => self.provider(mem, &n).map_err(|_| nt_abi::status::NO_MEMORY)?,
        };
        let Some(idx) = p.real else {
            // Only the kernel's built-ins: a pseudo handle GetProcAddress knows.
            let reg = crate::exec::dll::DLL_REGISTRY.lock();
            if !p.builtin.iter().any(|b| reg.get_dll(b).is_some()) {
                return Err(nt_abi::status::DLL_NOT_FOUND);
            }
            drop(reg);
            let i = match self.builtin_handles.iter().position(|b| *b == n) {
                Some(i) => i,
                None => {
                    self.builtin_handles.push(n.clone());
                    self.builtin_handles.len() - 1
                }
            };
            return Ok((BUILTIN_HANDLE_BASE + i as u64 * 0x10000, Vec::new()));
        };
        if idx < first {
            return Ok((self.modules[idx].base, Vec::new())); // already loaded
        }
        // The newly loaded modules, dependencies first.
        fn visit(l: &Linker, i: usize, first: usize, seen: &mut [bool], out: &mut Vec<usize>) {
            if i < first || seen[i - first] {
                return;
            }
            seen[i - first] = true;
            for &d in &l.modules[i].deps {
                visit(l, d, first, seen, out);
            }
            out.push(i);
        }
        let mut seen = alloc::vec![false; self.modules.len() - first];
        let mut order = Vec::new();
        visit(self, idx, first, &mut seen, &mut order);
        let mut inits = Vec::new();
        for &i in &order {
            // The threads' blocks are ntdll's to make (LdrVeilTlsEnd), before these run.
            if let Err(e) = self.assign_tls(i) {
                crate::serial_println!("[MODULES] {}: {}", self.modules[i].name, e);
                return Err(nt_abi::status::INVALID_IMAGE_FORMAT);
            }
            if self.tls_count as usize > nt_abi::layout::TLS_ARRAY_SLOTS {
                crate::trace_println!("[MODULES] {}: out of TLS indexes", self.modules[i].name);
                return Err(nt_abi::status::NO_MEMORY);
            }
            let m = &self.modules[i];
            for &cb in &m.tls_callbacks {
                inits.push((cb, m.base));
            }
            if m.entry != 0 {
                inits.push((m.entry, m.base));
            }
        }
        self.initialized.extend_from_slice(&order);
        let (ldr, init_order) = (self.ldr, self.initialized.clone());
        self.write_ldr(mem, ldr, &init_order).map_err(|_| nt_abi::status::NO_MEMORY)?;
        self.protect_images(mem, first);
        crate::trace_println!("[MODULES] LoadLibrary {}: {} module(s) loaded, {} init call(s)", n, order.len(), inits.len());
        Ok((self.modules[idx].base, inits))
    }

    /// GetProcAddress: `sym` exported by the module at `base` (forwarders
    /// followed), or a built-in with that name. None if neither has it.
    pub fn proc_address<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>, base: u64, sym_name: Option<&str>, ordinal: u16) -> Option<u64> {
        let sym = match sym_name {
            Some(n) => Sym::Name(n),
            None => Sym::Ordinal(ordinal),
        };
        let name = if base >= BUILTIN_HANDLE_BASE && base < BUILTIN_HANDLE_BASE + 0x1_0000_0000 {
            self.builtin_handles.get(((base - BUILTIN_HANDLE_BASE) / 0x10000) as usize)?.clone()
        } else {
            let i = self.modules.iter().position(|m| m.base == base)?;
            if let Ok(Some(addr)) = self.export_address(mem, i, sym, 0) {
                return Some(addr);
            }
            self.modules[i].name.clone()
        };
        let mut builtin = alloc::vec![name.clone()];
        if let Some(h) = api_set_host(&name) {
            builtin.push(String::from(h));
        }
        let p = Provider { real: None, builtin, label: name };
        self.builtin_address(mem, &p, sym).ok().flatten()
    }

    /// An export of a loaded module by name ("ntdll.dll", "KiUserExceptionDispatcher"),
    /// without falling back to built-ins.
    pub fn module_export<M: Mapper<Size4KiB>, F: FrameAllocator<Size4KiB>>(&mut self, mem: &mut Mem<M, F>, dll: &str, sym: &str) -> Option<u64> {
        let i = self.modules.iter().position(|m| m.name == dll)?;
        self.export_address(mem, i, Sym::Name(sym), 0).ok().flatten()
    }

    /// Each module's TLS index, template (start, end) and zero fill: what a
    /// new thread's TLS blocks are made from (native/thread.rs).
    pub fn tls_templates(&self) -> Vec<(u32, u64, u64, u64)> {
        self.modules
            .iter()
            .filter_map(|m| Some((m.tls_index?, m.tls_template?.0, m.tls_template?.1, m.tls_template?.2)))
            .collect()
    }

    /// Every region the loader mapped, for the process's VAD (so VirtualAlloc
    /// never hands them out).
    pub fn regions(&self) -> Vec<(u64, usize)> {
        let mut r: Vec<(u64, usize)> = self.modules.iter().map(|m| (m.base, m.size as usize)).collect();
        for (start, b) in [(INIT_ENTRY, &self.init), (THUNK_REGION, &self.thunks), (UNRESOLVED_REGION, &self.unresolved_slots), (LOADER_DATA_REGION, &self.data)] {
            let (s, len) = b.used(start);
            if len > 0 {
                r.push((s, len));
            }
        }
        r
    }
}

/// Was the built-in function behind the old system call `id` linked into the
/// current process? Only names no DLL of ours exports are (`builtin_address`):
/// few are left, and the other old numbers aren't for programs to call.
pub fn links_builtin(proc: &crate::sched::process::Process, id: u64) -> bool {
    u32::try_from(id).is_ok_and(|id| proc.linker.lock().as_ref().is_some_and(|l| l.thunk_by_id.contains_key(&id)))
}

/// The "dll!name" behind a missing import's syscall in the current process,
/// from the linker's own list: DLLs loaded while it runs add to it.
pub fn unresolved_name(id: u64) -> Option<String> {
    let proc = crate::sched::process::PROCESSOR.lock().get_active()?;
    let linker = proc.linker.lock();
    linker.as_ref()?.unresolved.get((id - UNRESOLVED_SYSCALL_BASE) as usize).cloned()
}

/// The same the first time it's called; later calls return None, so each is
/// logged once.
pub fn unresolved_call(id: u64) -> Option<String> {
    let proc = crate::sched::process::PROCESSOR.lock().get_active()?;
    if !proc.missing_calls_seen.lock().insert(id) {
        return None;
    }
    unresolved_name(id)
}
