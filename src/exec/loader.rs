use crate::exec::executable::PeFile;
use crate::mm::memory;
use crate::sched::process::{Process, PROCESSOR};
use crate::nt::subsystem::WindowsSubsystem;
use x86_64::{VirtAddr, structures::paging::{Mapper, FrameAllocator, Size4KiB, Page, PageTableFlags}};
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::string::String;
use alloc::vec::Vec;

/// Where a process's own parts of the Windows environment are.
#[derive(Clone, Copy, Default)]
pub struct NtEnv {
    pub teb_base:       u64,
    pub peb_base:       u64,
    pub ldr_base:       u64,
    pub params_base:    u64,
}

// -----| pe loader implementation |-----

/// Public entry point.  Wraps the real loader so that a failure part-way
/// through leaves NOTHING mapped behind.
///
/// Previously every `?` after the first `map_page` leaked the pages mapped so
/// far and left the image half-resident, which guaranteed a collision (and,
/// before the map_page fix, a kernel panic) on the next attempt.
/// Held from the start of `load_and_spawn_pe` until `on_process_exit` has
/// released the process's memory.
///

/// Load a PE into a fresh address space and queue it to run.
///
/// The whole load runs with the new process's page tables active
/// (`address_space::with`), so the loader's mappings and its writes to user
/// addresses land in that process alone, and `Process::new` records its CR3.
pub fn load_and_spawn_pe(
    path: &str,
    frame_allocator: &mut impl FrameAllocator<Size4KiB>,
) -> Result<Arc<Process>, &'static str> {
    load_and_spawn_pe_with_args(path, "", frame_allocator)
}

/// Like `load_and_spawn_pe`, with `args` after the program's name on its
/// command line.
pub fn load_and_spawn_pe_with_args(
    path: &str,
    args: &str,
    frame_allocator: &mut impl FrameAllocator<Size4KiB>,
) -> Result<Arc<Process>, &'static str> {
    load_and_spawn_pe_in(path, args, None, None, frame_allocator)
}

/// The same, held in `mode` ("Open in Security Mode", RUN SECURITY), or
/// (None) in the system's mode; starting in `folder`, or (None) its own.
pub fn load_and_spawn_pe_in(
    path: &str,
    args: &str,
    mode: Option<crate::security::policy::PolicyMode>,
    folder: Option<&str>,
    frame_allocator: &mut impl FrameAllocator<Size4KiB>,
) -> Result<Arc<Process>, &'static str> {
    let dos_path = alloc::format!("C:{}", path.replace('/', "\\"));
    let command_line = if args.is_empty() { alloc::format!("\"{}\"", dos_path) } else { alloc::format!("\"{}\" {}", dos_path, args) };
    let options = LaunchOptions { command_line: Some(command_line), mode, current_dir: folder.map(|f| alloc::format!("C:{}", f.replace('/', "\\"))), ..LaunchOptions::default() };
    load_and_spawn_pe_with(path, options, frame_allocator)
}

/// Which console a program gets.
#[derive(Default)]
pub enum ConsoleChoice {
    /// A console program gets a new console (the caller shows it).
    #[default]
    New,
    /// It shares this one (CreateProcess from a console program).
    Inherit(Arc<crate::nt::console::Console>),
    /// None (DETACHED_PROCESS).
    None,
}

/// Why a sandboxed program can't start a native app.
pub const NATIVE_IN_SANDBOX: &str = "a native app can't run in a sandbox";

/// How a program is started (CreateProcess); the default is RUN's.
#[derive(Default)]
pub struct LaunchOptions {
    /// The whole command line (default: the quoted DOS path).
    pub command_line: Option<String>,
    /// Its current directory (default: the program's folder).
    pub current_dir: Option<String>,
    /// Its environment block (default: the system's).
    pub environment: Option<Vec<u16>>,
    /// "NAME=value"s added to the system's block (not to `environment`).
    pub extra_env: Vec<String>,
    pub console: ConsoleChoice,
    /// The objects its standard handles refer to, and the access each has to
    /// its own (default: its console's).
    pub std_objects: Option<[Option<(crate::nt::objects::KernelObjectRef, u32)>; 3]>,
    /// Its first thread waits for NtResumeThread.
    pub suspended: bool,
    /// Its priority class (nt_abi::priority; 0: normal).
    pub priority_class: u8,
    pub parent_pid: u32,
    /// Its token says its user is an administrator, if they are one.
    pub as_admin: bool,
    /// The caller's handles, copied to the same values (bInheritHandles).
    pub inherited: Option<crate::nt::objects::HandleTable>,
    /// STARTUPINFO's dwFlags and lpReserved2 bytes, for GetStartupInfo.
    pub startup_flags: u32,
    pub runtime_data: Vec<u8>,
    /// Its window station and desktop (default: what's on the screen).
    pub place: Option<crate::nt::winsta::Place>,
    /// Its place in a job (default: none).
    pub job: spin::Mutex<crate::nt::job::Place>,
    /// Run a mesh kernel of this native module for another node
    /// (net/mesh_kernel.rs): no abilities, a memory budget, started at the
    /// kernel's export with its input instead of at the entry point.
    pub kernel: Option<crate::native::mesh::KernelLaunch>,
    /// Run it as a cell of a native app (native/cell.rs, sec.cells): the
    /// app's own exe, started at an export, with the abilities, memory
    /// limit and channel the app gave it, in the app's mode.
    pub cell: Option<crate::native::cell::CellLaunch>,
    /// Run it in this mode whatever the system's ("Open in Security Mode",
    /// NATIVE_ABI_DESIGN.md §10): it is held there until the user lets it
    /// follow. None: its parent's mode if the parent is held, else it
    /// follows the system's.
    pub mode: Option<crate::security::policy::PolicyMode>,
    /// The token it runs with (security/token.rs). None: a copy of its
    /// parent's.
    pub token: Option<Arc<crate::security::token::Token>>,
    /// The mitigation policies it starts with.
    pub mitigations: crate::security::mitigation::Wanted,
}

/// A process on the list whose start isn't finished: taken off again if a
/// later step fails (a cell with no such export, no memory). It never runs, so nothing
/// would end it, and the reaper takes only ended ones: it stayed listed for
/// the rest of the boot, with page tables that had been freed.
struct Listed(Option<u32>);

impl Drop for Listed {
    fn drop(&mut self) {
        let Some(pid) = self.0 else { return };
        let gone = PROCESSOR.lock().take_out(pid);
        if let Some(p) = &gone {
            p.terminate(-1);
        }
        crate::sched::process::THREAD_MANAGER.lock().remove_threads_for_pid(pid);
        let tick = crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed);
        crate::sched::scheduler::SCHEDULER.lock().on_process_exit(pid, 0, tick);
    }
}

/// Load `path` into a fresh address space with `options` and queue its
/// first thread to run (unless suspended).
pub fn load_and_spawn_pe_with(
    path: &str,
    options: LaunchOptions,
    frame_allocator: &mut impl FrameAllocator<Size4KiB>,
) -> Result<Arc<Process>, &'static str> {
    let args = &options;
    let Some(cr3) = crate::mm::address_space::create() else {
        return Err("Out of memory for page tables");
    };

    let result = crate::sched::kthread::with_cr3(cr3, || {
        let mut mapper = unsafe { memory::get_mapper() }; // the new process's tables
        let mut scratch: Vec<u64> = Vec::new();
        // SMAP (smp.rs): building a process writes its image, stack, TEB and PEB.
        let result = crate::arch::smp::user_access(|| load_and_spawn_pe_inner(path, args, &mut mapper, frame_allocator, &mut scratch));
        if result.is_err() && !scratch.is_empty() {
            crate::trace_println!(
                "[LOADER] Load failed — rolling back {} mapped pages", scratch.len()
            );
            for &addr in scratch.iter() {
                let page = Page::containing_address(VirtAddr::new(addr));
                let _ = memory::unmap_and_free_page(page, &mut mapper);
            }
        }
        if result.is_err() {
            crate::nt::demand::release_active();
        }
        result
    });

    if result.is_err() {
        crate::mm::address_space::destroy(cr3);
    }
    result
}

/// What runs 32-bit programs (win32/wow64).
const WOW_HOST: &str = "/SYSTEM/wow64.exe";

/// SizeOfImage, from headers PeFile::parse has taken.
fn image_size(headers: &[u8]) -> u64 {
    let at = u32::from_le_bytes(headers[0x3C..0x40].try_into().unwrap()) as usize + 24 + 56;
    headers.get(at..at + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()) as u64).next_multiple_of(4096)
}

/// Map a 32-bit program's image in the active address space, at the address
/// it's made for if there's room: where it is.
fn map_guest(vad: &mut crate::nt::memory::VadSpace, file: &Arc<crate::nt::file::SharedFile>, headers: &[u8], pe: &PeFile) -> Result<u64, &'static str> {
    const PAGE_EXECUTE_READ: u32 = 0x20;
    let size = image_size(headers);
    let hold = crate::nt::file::ImageHold::new(file.clone());
    let section = Arc::new(crate::nt::objects::SectionObject::of_image(size, PAGE_EXECUTE_READ, hold, false));
    let fits = size != 0 && pe.image_base & 0xFFFF == 0 && vad.may_map(pe.image_base, size as usize) && vad.is_free(pe.image_base, size as usize);
    if !fits && crate::mm::aslr::relocs_stripped(headers) {
        crate::serial_println!("[LOADER] 32-bit program made for {:#x}, where something else is, and it can't move", pe.image_base);
        return Err("the program's image base can't be used");
    }
    let want = if fits { pe.image_base } else { 0 };
    let base = vad.record_view(want, size as usize, PAGE_EXECUTE_READ, section, 0, None, false).map_err(|_| "no room for the program's image")?;
    let image = crate::exec::modules::ready_image(file, headers, pe, base)?;
    crate::nt::demand::add_ready_image(crate::nt::demand::ImageUse::View, base, image);
    crate::serial_println!("[LOADER] 32-bit program at {:#x} ({} KiB)", base, size / 1024);
    Ok(base)
}

/// The environment of a program that isn't handed one: what the system says,
/// and what's set for the PC and for the user (installers add their folders to
/// Path there). An administrator's program doesn't get those: any program may
/// change them, and Path says which programs and DLLs are found.
fn first_environment(process: &Process, extra: &[String]) -> Vec<u16> {
    let (user, home) = crate::nt::ipc::profile_of(process.uid.load(core::sync::atomic::Ordering::Relaxed));
    let cpus = crate::arch::smp::CPU_COUNT.load(core::sync::atomic::Ordering::Relaxed);
    let mut vars = alloc::vec![
        String::from("ALLUSERSPROFILE=C:\\ProgramData"),
        alloc::format!("APPDATA={}\\AppData\\Roaming", home),
        String::from("CommonProgramFiles=C:\\Program Files\\Common Files"),
        String::from("CommonProgramW6432=C:\\Program Files\\Common Files"),
        String::from("COMPUTERNAME=VEILOS"),
        String::from(if crate::gui::open_with::own_cmd() { "ComSpec=C:\\cmd.exe" } else { "ComSpec=C:\\SYSTEM\\cmd.exe" }),
        String::from("HOMEDRIVE=C:"),
        alloc::format!("HOMEPATH={}", &home[2..]),
        alloc::format!("LOCALAPPDATA={}\\AppData\\Local", home),
        alloc::format!("NUMBER_OF_PROCESSORS={}", cpus),
        String::from("OS=Windows_NT"),
        String::from("Path=C:\\SYSTEM;C:\\"),
        String::from("PATHEXT=.COM;.EXE;.BAT;.CMD"),
        String::from("PROCESSOR_ARCHITECTURE=AMD64"),
        String::from("ProgramData=C:\\ProgramData"),
        String::from("ProgramFiles=C:\\Program Files"),
        String::from("ProgramW6432=C:\\Program Files"),
        String::from("PROMPT=$P$G"),
        String::from("PUBLIC=C:\\ProgramData\\Public"),
        String::from("SystemDrive=C:"),
        String::from("SystemRoot=C:\\"),
        String::from("TEMP=C:\\tmp"),
        String::from("TMP=C:\\tmp"),
        alloc::format!("USERNAME={}", user),
        alloc::format!("USERPROFILE={}", home),
        String::from("windir=C:\\"),
    ];
    if !process.token.lock().raised() {
        for key in [r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment", r"HKU\.DEFAULT\Environment"] {
            for (name, kind, data) in crate::nt::registry::kernel_values(key).unwrap_or_default() {
                add_variable(&mut vars, &name, kind, &data);
            }
        }
    }
    let mut block: Vec<u16> = Vec::new();
    for v in vars.iter().chain(extra) {
        block.extend(v.encode_utf16());
        block.push(0);
    }
    block
}

/// A variable's value among "NAME=value"s.
fn variable<'a>(vars: &'a [String], name: &str) -> Option<&'a str> {
    vars.iter().filter_map(|v| v.split_once('=')).find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v)
}

/// One the registry has: Path goes after what's there, folder by folder; the
/// folders for temporary files may be others; what else the system says stays.
fn add_variable(vars: &mut Vec<String>, name: &str, kind: u32, data: &[u8]) {
    const SZ: u32 = 1;
    const EXPAND_SZ: u32 = 2;
    if name.is_empty() || name.contains(['=', '\0']) || !matches!(kind, SZ | EXPAND_SZ) {
        return;
    }
    let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).take(32_000).collect();
    let text = String::from_utf16_lossy(&units);
    // %NAME% is that variable, if there is one.
    let mut value = String::new();
    let mut rest = &text[..];
    while let Some((before, after)) = rest.split_once('%').filter(|_| kind == EXPAND_SZ) {
        value += before;
        match after.split_once('%').and_then(|(n, more)| variable(vars, n).map(|v| (v, more))) {
            Some((v, more)) => {
                value += v;
                rest = more;
            }
            None => {
                value.push('%');
                rest = after;
            }
        }
    }
    value += rest;
    let at = vars.iter().position(|v| v.split_once('=').is_some_and(|(n, _)| n.eq_ignore_ascii_case(name)));
    match at {
        Some(i) if name.eq_ignore_ascii_case("Path") => {
            for folder in value.split(';').filter(|f| !f.is_empty()) {
                let had = vars[i][5..].split(';').any(|f| f.trim_end_matches('\\').eq_ignore_ascii_case(folder.trim_end_matches('\\')));
                if !had && vars[i].len() + folder.len() < 32_000 {
                    vars[i].push(';');
                    vars[i] += folder;
                }
            }
        }
        Some(i) if name.eq_ignore_ascii_case("TEMP") || name.eq_ignore_ascii_case("TMP") => vars[i] = alloc::format!("{name}={value}"),
        Some(_) => {}
        None if vars.len() < 512 => vars.push(alloc::format!("{name}={value}")),
        None => {}
    }
}

/// Zeroed pages for the program, `bytes` of them, owned like the rest.
fn extra_pages(
    bytes: usize,
    mapper: &mut impl Mapper<Size4KiB>,
    frame_allocator: &mut impl FrameAllocator<Size4KiB>,
    mapped_pages: &mut Vec<u64>,
) -> Result<u64, &'static str> {
    let pages = (bytes as u64).div_ceil(0x1000);
    let base = alloc_teb_range(pages);
    for i in 0..pages {
        let addr = base + i * 0x1000;
        let frame = memory::allocate_frame().ok_or("No frame for process parameters")?;
        memory::map_page(
            Page::containing_address(VirtAddr::new(addr)),
            frame,
            PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE | PageTableFlags::NO_EXECUTE,
            mapper,
            frame_allocator,
        );
        mapped_pages.push(addr);
        unsafe { core::ptr::write_bytes(addr as *mut u8, 0, 4096) };
    }
    Ok(base)
}

fn load_and_spawn_pe_inner(
    path: &str,
    options: &LaunchOptions,
    mapper: &mut impl Mapper<Size4KiB>,
    frame_allocator: &mut impl FrameAllocator<Size4KiB>,
    mapped_pages: &mut Vec<u64>,
) -> Result<Arc<Process>, &'static str> {
    crate::serial_println!("\n[LOADER] >>> LOADING EXECUTABLE: {}", path);

    // 1. Read binary data from VFS
    let file = crate::nt::file::open_mapped(path).map_err(|_| "Failed to read PE file from VFS")?;
    // Sealed (fs/vfs.rs) before its headers and manifest are read, until the
    // load ends; by then its mapping holds it for as long as it runs. What
    // runs, and the abilities it gets, are what's on the disk.
    let _sealed = crate::nt::file::ImageHold::new(file.clone());
    let data = crate::exec::modules::read_headers(&file)?;
    crate::sched::kthread::turn();

    // 2. Parse PE Headers
    let pe = match PeFile::parse(&data) {
        Ok(p) => p,
        Err(e) => return Err(e),
    };
    pe.print_info();

    let subsystem = {
        let opt = u32::from_le_bytes(data[0x3C..0x40].try_into().map_err(|_| "truncated PE")?) as usize + 24;
        data.get(opt + 68..opt + 70).map(|b| u16::from_le_bytes([b[0], b[1]]))
    };
    // The mode it runs in (NATIVE_ABI_DESIGN.md §10): the one asked for, or
    // its parent's if the parent is held in one (a program held in Security
    // Mode can't start a helper that escapes it), else the system's. Decided
    // now: the manifest's profile, the stack's and heap's places and the
    // first disk writes depend on it. A mesh kernel run follows the system.
    // A cell is in its app's mode, whatever that becomes (follow_app below).
    let held_mode = match (&options.kernel, &options.cell) {
        (Some(_), _) | (_, Some(_)) => None,
        (None, None) => options.mode.or_else(|| crate::security::policy::held(options.parent_pid)),
    };
    let performance = match &options.cell {
        Some(c) => c.app.performance(),
        None => held_mode.map_or_else(crate::security::policy::performance, |m| m == crate::security::policy::PolicyMode::Performance),
    };
    // A native VEILOS app (veilpack, NATIVE_ABI_DESIGN.md): its manifest
    // says what it may do, fixed now for the mode it starts in.
    let x86 = crate::exec::executable::is_x86(&data);
    let native = if subsystem == Some(veil_abi::SUBSYSTEM_VEIL) {
        if x86 {
            return Err("a native app must be a 64-bit (PE32+) image");
        }
        // Its calls go by its manifest, not by a token: a sandbox that could
        // start one would have the network, windows and more by it.
        if crate::security::token::starts_confined(options.token.as_deref(), options.parent_pid) {
            return Err(NATIVE_IN_SANDBOX);
        }
        let mut app = native_app(path, &file, &data, &pe, performance)?;
        if options.kernel.is_some() {
            // A mesh kernel run has no abilities at all, whatever its
            // manifest declares (NATIVE_ABI_DESIGN.md §5): memory, its input
            // and its output only. No console and no windows either.
            app.strip();
            app.console = false;
            app.ui_scripts.clear();
        }
        if let Some(c) = &options.cell {
            // A cell runs the very file its app was loaded from (one renamed
            // away and replaced since is refused), as the app it is part
            // of, with only what the app gave it (native/cell.rs).
            if !Arc::ptr_eq(&file, &c.exe) {
                return Err(CELL_EXE_CHANGED);
            }
            app = c.app.clone();
        }
        Some(app)
    } else {
        None
    };
    if (options.kernel.is_some() || options.cell.is_some()) && native.is_none() {
        return Err("a mesh kernel's or a cell's module must be a native app");
    }
    // A Windows program packed with `veilpack pack --windows`: its manifest
    // says which native calls it may make, through the bridge
    // (NATIVE_ABI_DESIGN.md §8). Without one it makes none.
    let bridged = if native.is_none() && !x86 && matches!(subsystem, Some(2) | Some(3)) {
        windows_app(path, &file, &pe, subsystem == Some(3), performance)?
    } else {
        None
    };
    // IMAGE_SUBSYSTEM_WINDOWS_CUI: a console program gets a console, and a
    // terminal window to show it (apps::open_file_absolute). A native app
    // (its subsystem is veilpack's SUBSYSTEM_VEIL) has one unless its
    // manifest says it has none (`console = false`: its windows are all it
    // shows, native/ui.rs).
    let is_console = match &native {
        Some(app) => app.console,
        None => subsystem == Some(3),
    };
    // perf.memory in force from the start: its memory comes in up front
    // (nt/demand.rs), the image and stack included. A switch or a drop turns
    // it on or off later (native/grants.rs).
    if native.as_ref().or(bridged.as_ref()).is_some_and(|a| a.abilities() & veil_abi::ability::PERF_MEMORY != 0) {
        crate::nt::demand::set_up_front(crate::mm::address_space::active(), true);
    }

    // 3. Map the EXE (headers + sections, relocated). Its DLLs are loaded and
    //    every import bound once the NT environment exists (3c below).
    let mut stack = crate::nt::memory::VadSpace::new();
    // A 32-bit program (nt_abi::wow): its image goes where it's made for, and
    // what starts is the 64-bit program that runs it.
    let (file, data, pe, guest) = if x86 {
        if !crate::mm::address_space::open_low(crate::mm::address_space::active()) {
            return Err("Out of memory for page tables");
        }
        stack = crate::nt::memory::VadSpace::new_low();
        let base = map_guest(&mut stack, &file, &data, &pe)?;
        let host = crate::nt::file::open_mapped(WOW_HOST).map_err(|_| "32-bit programs can't run: wow64.exe is missing")?;
        let headers = crate::exec::modules::read_headers(&host)?;
        let host_pe = PeFile::parse(&headers)?;
        (host, headers, host_pe, Some((base, crate::exec::image::Mapped { base, size: image_size(&data) })))
    } else {
        (file, data, pe, None)
    };
    let _host_sealed = guest.is_some().then(|| crate::nt::file::ImageHold::new(file.clone()));
    let exe_entry_rva = pe.entry_point;
    let mut linker = if let Some((_, image)) = &guest {
        let mut linker = crate::exec::modules::Linker::new_wow(path, stack.ranges());
        linker.private_dlls(path, image);
        linker
    } else if native.is_some() {
        crate::exec::modules::Linker::new_native(path)
    } else {
        crate::exec::modules::Linker::new(path)
    };
    let mapped_image_base = {
        linker.load_exe(path, &file, &data, pe)?
    };
    crate::sched::kthread::turn();

    // 4. Set up Stack (Small 64KB stack for now)
    // To prevent overlapping processes from hitting PageAlreadyMapped over same execution runs
    static PROC_COUNT: core::sync::atomic::AtomicU64 =
        core::sync::atomic::AtomicU64::new(0);
    let proc_idx = PROC_COUNT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    
    // What the EXE reserves (SizeOfStackReserve; MSYS2 programs ask for 2 MiB),
    // at least Windows' default 1 MiB, at most 64 MiB. It comes in as zero
    // pages when touched.
    let reserve = {
        let opt = u32::from_le_bytes(data[0x3C..0x40].try_into().map_err(|_| "truncated PE")?) as usize + 24;
        let pe32plus = data.get(opt..opt + 2) == Some(&[0x0B, 0x02][..]);
        let r = if pe32plus { data.get(opt + 72..opt + 80).map(|b| u64::from_le_bytes(b.try_into().unwrap())).unwrap_or(0) } else { 0 };
        r.clamp(0x10_0000, 0x400_0000).next_multiple_of(0x1_0000)
    };
    let stack_size = reserve;
    // A mesh kernel run's or a cell's image and stack come out of its
    // memory budget first (its .bss is in SizeOfImage).
    let budget = match (&options.kernel, &options.cell) {
        (Some(k), _) => Some(k.run.budget.clone()),
        (None, Some(c)) => Some(c.budget.clone()),
        (None, None) => None,
    };
    if let Some(b) = &budget {
        let opt = u32::from_le_bytes(data[0x3C..0x40].try_into().map_err(|_| "truncated PE")?) as usize + 24;
        let image = data.get(opt + 56..opt + 60).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap())) as u64;
        if !b.charge(image.next_multiple_of(4096) + reserve) {
            return Err(OVER_MEMORY_LIMIT);
        }
    }
    // Security Mode: a random place in the slot (aslr.rs).
    let stack_base = if guest.is_some() {
        // (With a gap above, below whatever comes next.)
        stack.reserve_view((stack_size + 0x1_0000) as usize).ok_or("No memory for stack")?
    } else {
        0x7000_0000_0000 + (proc_idx * 0x1000_0000) + crate::mm::aslr::stack_offset(0x1000_0000, stack_size, performance)
    };
    // The process itself comes later, and takes the range into its VAD then.
    if !stack.record_stack(stack_base, stack_size as usize) {
        return Err("No memory for stack");
    }
    let stack_top = stack_base + stack_size;

    // ── Windows x64 ABI: simulate a `call` to the entry point ───────────────
    //
    // On real Windows, the loader jumps to the entry point via a `call`
    // instruction, which:
    //   1. Pushes an 8-byte return address, decrementing RSP by 8.
    //   2. Leaves RSP at (16n + 8) alignment — required at every function entry
    //      by the x64 ABI (so that after the callee does `push rbp`, RSP is
    //      16-byte aligned again).
    //   3. Means the callee's four shadow-space slots live at
    //      [RSP+8] .. [RSP+32], all below the original stack_top.
    //
    // Our `iretq` sets RSP directly to stack_top (the unmapped page boundary),
    // so the very first prologue instruction — `mov [rsp+8], rcx` — writes 8
    // bytes above RSP into unmapped memory, causing an immediate page fault.
    //
    // Fix: write a NULL return address 8 bytes below stack_top to simulate the
    // `call`, then launch with RSP pointing at it.  We also subtract a further
    // 32 bytes for the four required shadow-space slots, so the full 40-byte
    // region the CRT startup touches ([RSP] .. [RSP+39]) is within the mapped
    // stack pages.
    //
    //   stack_top  (0x...10000) — unmapped, the page above
    //   stack_top - 8           ← launch RSP here, holds NULL return address
    //   stack_top - 16          \
    //   stack_top - 24           } shadow space (home params for entry fn)
    //   stack_top - 32           |
    //   stack_top - 40          /  ← lowest address touched by CRT prolog
    //   ...                     (rest of 64 KB stack, all mapped)
    //
    let launch_rsp = stack_top - 40;
    unsafe {
        // NULL return address at [launch_rsp] — the entry function will never
        // actually ret, but the slot must be accessible or the prolog faults.
        (launch_rsp as *mut u64).write_unaligned(0);
        // Zero the shadow-space slots too so stale data can't confuse the CRT.
        ((launch_rsp + 8)  as *mut u64).write_unaligned(0);
        ((launch_rsp + 16) as *mut u64).write_unaligned(0);
        ((launch_rsp + 24) as *mut u64).write_unaligned(0);
        ((launch_rsp + 32) as *mut u64).write_unaligned(0);
    }
    crate::trace_println!(
        "[LOADER] Stack: base={:#X} top={:#X} launch_rsp={:#X} (ABI-adjusted, -40 bytes)",
        stack_base, stack_top, launch_rsp
    );

    // 5. Create Process
    let pid = PROCESSOR.lock().alloc_pid();
    // Held in its mode from now (security::policy), before anything checks
    // it; let go again if the start fails before the process is complete.
    let mut hold = HoldGuard(None);
    if let Some(c) = &options.cell {
        crate::security::policy::follow_app(pid, c.cell.app_pid)?;
        hold.0 = Some(pid);
    }
    if let Some(m) = held_mode {
        crate::security::policy::hold(pid, Some(m))?;
        hold.0 = Some(pid);
        crate::serial_println!("[LOADER] {} runs in {} Mode (the system is in {} Mode)", path,
            crate::security::policy::mode_name(m), crate::security::policy::mode_name(crate::security::policy::system()));
    }
    // Named by its file ("notepad.exe"): PS, the Task Manager, and the
    // scheduler's per-program profiles (all were "WindowsApp").
    let image = path.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("WindowsApp");
    // Where it starts (native/hw.rs): its manifest's placement inside the
    // user's APP_PLACEMENT. A mesh kernel run has none.
    let placed = match (&native, &options.kernel, &options.cell) {
        (Some(app), None, None) => crate::native::hw::initial(app),
        (None, _, _) => bridged.as_ref().and_then(crate::native::hw::initial),
        _ => None,
    };
    let mut native_started = native.as_ref().map(|app| match (&options.kernel, &options.cell) {
        (Some(k), _) => crate::native::log::kernel_note(app, &k.export, &k.from),
        (None, Some(c)) => crate::native::log::cell_note(app, c.export(), c.cell.app_pid),
        (None, None) => crate::native::log::start_note(app),
    });
    let mut bridge_started = bridged.as_ref().map(crate::native::log::start_note);
    if let Some(p) = &placed {
        let what = crate::native::hw::describe(p);
        crate::serial_println!("[LOADER] {} placed on {}", path, what);
        if let Some(note) = native_started.as_mut().or(bridge_started.as_mut()) {
            crate::native::log::note_placement(note, &what);
        }
    }
    let subsystem_box: Box<dyn crate::nt::subsystem::Subsystem> = match (native, &options.kernel) {
        (Some(app), Some(k)) => Box::new(crate::native::VeilSubsystem::new_kernel(app, k.run.clone())),
        (Some(app), None) => Box::new(match &options.cell {
            Some(c) => crate::native::VeilSubsystem::new_cell(app, c.cell.clone(), c.budget.clone()),
            None => crate::native::VeilSubsystem::new(app, placed).with_exe(file.clone()),
        }),
        (None, _) => Box::new(match bridged {
            Some(app) => WindowsSubsystem::with_bridge(app, placed),
            None => WindowsSubsystem::new(),
        }),
    };
    let mut process_inner = Process::new(pid, image, subsystem_box);
    process_inner.placed_cpus.store(placed.map_or(0, |p| p.cpus), core::sync::atomic::Ordering::Relaxed);
    // The startup routine runs TLS callbacks and DllMains, then jumps to the
    // EXE's own entry point (modules::Linker::link).
    process_inner.entry_point = crate::exec::modules::INIT_ENTRY;
    process_inner.stack_top   = launch_rsp;  // launch RSP, not the raw top
    
    // Set up initial register state for User Mode execution
    {
        let mut reg = process_inner.registers.lock();
        reg.rip = process_inner.entry_point;
        reg.rsp = launch_rsp;  // ABI-adjusted: points at the null return address
        reg.rflags = 0x202; // IF bit set
    }
    
    process_inner.image_base = mapped_image_base;
    if is_console {
        process_inner.console = match &options.console {
            ConsoleChoice::New => Some(crate::nt::console::Console::new(pid)),
            ConsoleChoice::Inherit(c) => Some(c.clone()),
            ConsoleChoice::None => None,
        };
    }
    process_inner.parent_pid.store(options.parent_pid, core::sync::atomic::Ordering::Relaxed);
    // Security Mode: the parent's capabilities, or the signed-in user's (security/mode.rs).
    *process_inner.capabilities.lock() = crate::security::mode::caps_for_new(options.parent_pid);
    process_inner.uid.store(crate::security::access::uid_for_new(options.parent_pid), core::sync::atomic::Ordering::Relaxed);
    {
        let parent = (options.parent_pid != 0).then(|| PROCESSOR.lock().find(options.parent_pid)).flatten();
        crate::security::token::start(&process_inner, options.token.clone(), parent.as_deref());
        if options.as_admin || linker.wants_admin {
            crate::security::token::raise(&process_inner);
        }
        options.mitigations.apply(&process_inner);
    }
    if options.kernel.is_some() {
        // A mesh kernel run is nobody's: no user here asked for it, and it
        // holds no capability (its abilities are none as well).
        *process_inner.capabilities.lock() = crate::security::capability::CapabilitySet::new(0);
        process_inner.uid.store(crate::security::access::Actor::NOBODY.uid, core::sync::atomic::Ordering::Relaxed);
    }
    // Security Mode: heaps and VirtualAlloc start at a random place, or
    // where the parent's did (aslr.rs).
    {
        let parent = (options.parent_pid != 0)
            .then(|| PROCESSOR.lock().find(options.parent_pid))
            .flatten()
            .and_then(|p| {
                let vad = p.vad.lock();
                (!vad.is_low()).then(|| vad.bottom_up_offset())
            });
        let offset = crate::mm::aslr::bottom_up_offset(parent, crate::mm::aslr::high_entropy(&data), performance && !options.mitigations.random_places());
        let mut vad = process_inner.vad.lock();
        *vad = stack;
        vad.set_bottom_up(offset);
    }
    crate::security::mode::audit_start(options.parent_pid, pid, &alloc::format!("starts pid {} ({})", pid, path));
    process_inner.stack_base = stack_base;
    // mapped_pages is transferred to the process at the very end of this
    // function, once nothing else can fail — until then the caller's rollback
    // list owns it.
    let process = Arc::new(process_inner);
    PROCESSOR.lock().set_active(process.clone());
    let mut listed = Listed(Some(pid));

    // Register the main Win32 thread with the ThreadManager so the
    // OffloadBroker can enumerate it and evaluate best-effort eligibility.
    {
        use crate::sched::process::{THREAD_MANAGER, ThreadSubsystem};
        let node_caps = crate::net::distributed::CAP_EXEC;
        let short_name = path.split('/').last().unwrap_or(path);
        THREAD_MANAGER.lock().spawn_worker(
            pid,
            short_name,
            if native_started.is_some() { ThreadSubsystem::Native } else { ThreadSubsystem::Win32 },
            process.entry_point,
            0x8000,
            node_caps,
        );
    }

    // Notify the scheduler (Adaptive Scheduling)
    // Keyed by its file name, as quantum_mult_for looks it up (by the
    // process's name): with the path here, its profile was never found.
    crate::sched::scheduler::SCHEDULER.lock().on_process_launch(pid, image, crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed));

    // 7. Allocate a minimal TEB (Thread Environment Block) + fake PEB so that
    //    MSVC CRT startup code using gs:[offset] lands in valid memory instead
    //    of reading/crashing at raw kernel addresses.
    //
    //    Layout (two contiguous pages):
    //      teb_base + 0x0000 : TEB  (Thread Environment Block)
    //      teb_base + 0x1000 : PEB  (Process Environment Block, minimal stub)
    //
    //    Key TEB fields (64-bit offsets, all others zeroed):
    //      0x00  ExceptionList  = 0xFFFFFFFFFFFFFFFF  (end-of-chain sentinel)
    //      0x08  StackBase      = stack_top           (top / high address)
    //      0x10  StackLimit     = stack_base          (bottom / low address)
    //      0x30  Self           = teb_base            (NtCurrentTeb())
    //      0x40  PID
    //      0x48  TID = 1
    //      0x60  PEB pointer    = teb_base + 0x1000

    // -----| NT Environment Setup |-----
    //
    // The process's TEB, PEB and what they lead to, in ENV_PAGES pages (below).
    // Additionally, a shared KUSER_SHARED_DATA page is mapped at the canonical
    // Windows address (0x7FFE_0000) if not already present.

    // The pool only ever moves forward.  That is deliberate: reusing a VA
    // while a previous process still has it mapped is exactly the class of bug
    // that made relaunching an app unpredictable.  Frames are reclaimed on
    // teardown (see memory::deallocate_frame); only the 48-bit address space
    // is consumed, a few pages per launch.
    // Layout (ENV_PAGES pages; pool slots never reused):
    //   +0x0000 TEB (two pages: TLS slots sit at 0x1480)
    //   +0x2000 PEB
    //   +0x3000 PEB_LDR_DATA
    //   +0x4000 RTL_USER_PROCESS_PARAMETERS, its strings after PARAMS_SIZE
    //   +0x5000 environment block (two pages)
    const ENV_PAGES: u64 = 7;
    crate::sched::kthread::turn();
    let teb_base = alloc_teb_range(ENV_PAGES);
    for i in 0..ENV_PAGES {
        let page  = Page::containing_address(VirtAddr::new(teb_base + i * 0x1000));
        let frame = memory::allocate_frame().ok_or("No frame for TEB/PEB")?;
        memory::map_page(
            page, frame,
            PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE | PageTableFlags::NO_EXECUTE,
            mapper, frame_allocator,
        );
        mapped_pages.push(page.start_address().as_u64());
        unsafe { core::ptr::write_bytes((teb_base + i * 0x1000) as *mut u8, 0, 4096); }
    }

    let peb_base = teb_base + 0x2000;
    let ldr_base = teb_base + 0x3000;
    let params_base = teb_base + 0x4000;
    let env_base = teb_base + 0x5000;
    {
        let mut vad = process.vad.lock();
        vad.record_image(teb_base, (ENV_PAGES * 0x1000) as usize);
    }

    // -----| TEB |-----
    let main_tid = crate::nt::process::alloc_tid();
    unsafe {
        use nt_abi::layout::*;
        let b = teb_base as *mut u8;
        let w = |o: usize, v: u64| core::ptr::write_unaligned(b.add(o) as *mut u64, v);
        w(0x00, u64::MAX);                  // ExceptionList: end of chain
        w(0x08, stack_top);                 // StackBase (high)
        w(0x10, stack_base);                // StackLimit (low)
        w(0x1478, stack_base);              // DeallocationStack: the whole reserve
        w(0x30, teb_base);                  // Self
        w(TEB_PROCESS_ID, pid as u64);      // ClientId.UniqueProcess
        w(TEB_THREAD_ID, main_tid as u64); // ClientId.UniqueThread
        w(TEB_PEB, peb_base);
    }

    // -----| PEB |-----
    // The process heap (PEB.ProcessHeap) is created by ntdll when it loads.
    unsafe {
        use nt_abi::layout::*;
        let p = peb_base as *mut u8;
        (p.add(0x08) as *mut u64).write_unaligned(u64::MAX);          // Mutant
        // FastPebLock: a CRITICAL_SECTION (kernel32's layout) in the PEB's own
        // page, past the PEB. Programs lock it to change the current
        // directory in the process parameters (Cygwin does).
        let lock = peb_base + 0xF00;
        core::ptr::write_bytes(lock as *mut u8, 0, 40);
        ((lock + 8) as *mut i32).write_unaligned(-1);                  // LockCount
        (p.add(0x38) as *mut u64).write_unaligned(lock);
        (p.add(PEB_IMAGE_BASE) as *mut u64).write_unaligned(mapped_image_base);
        (p.add(PEB_LDR) as *mut u64).write_unaligned(ldr_base);
        (p.add(PEB_PROCESS_PARAMETERS) as *mut u64).write_unaligned(params_base);
        (p.add(0x118) as *mut u32).write_unaligned(10);              // OSMajorVersion
        (p.add(0x11C) as *mut u32).write_unaligned(0);               // OSMinorVersion
        (p.add(0x120) as *mut u16).write_unaligned(19041);           // OSBuildNumber
        (p.add(0x122) as *mut u16).write_unaligned(2);               // OSPlatformId = VER_PLATFORM_WIN32_NT
        (p.add(0xB8) as *mut u32).write_unaligned(crate::arch::smp::CPU_COUNT.load(core::sync::atomic::Ordering::Relaxed)); // NumberOfProcessors
        // ImageSubsystem and its version, from the optional header: cmd.exe
        // reads a child's to decide whether to wait for it (not for GUI ones).
        let img = guest.as_ref().map_or(mapped_image_base, |g| g.0);
        if guest.is_some() {
            (p.add(nt_abi::wow::PEB_IMAGE) as *mut u64).write_unaligned(img);
        }
        if crate::mm::memory::user_ptr_ok(img, 0x40) {
            let nt = img + ((img + 0x3C) as *const u32).read_unaligned() as u64;
            let opt = nt + 0x18;
            if crate::mm::memory::user_ptr_ok(opt, 0x48) {
                (p.add(0x128) as *mut u32).write_unaligned(((opt + 0x44) as *const u16).read_unaligned() as u32); // ImageSubsystem
                (p.add(0x12C) as *mut u32).write_unaligned(((opt + 0x30) as *const u16).read_unaligned() as u32); // ImageSubsystemMajorVersion
                (p.add(0x130) as *mut u32).write_unaligned(((opt + 0x32) as *const u16).read_unaligned() as u32); // ImageSubsystemMinorVersion
            }
        }
    }

    // -----| PEB_LDR_DATA |----- (modules.rs fills the lists)
    unsafe {
        let l = ldr_base as *mut u8;
        (l.add(0x00) as *mut u32).write_unaligned(0x58);
        (l.add(0x04) as *mut u32).write_unaligned(1);
        for head in [0x10usize, 0x20, 0x30] {
            (l.add(head) as *mut u64).write_unaligned(ldr_base + head as u64);
            (l.add(head + 8) as *mut u64).write_unaligned(ldr_base + head as u64);
        }
    }

    // -----| RTL_USER_PROCESS_PARAMETERS |-----
    // DOS paths: VEILOS "/dir/x.exe" is "C:\dir\x.exe". The current
    // directory starts as the program's folder.
    let dos_path = alloc::format!("C:{}", path.replace('/', "\\"));
    let exe_dir = match &options.current_dir {
        Some(d) if d.ends_with('\\') => d.clone(),
        Some(d) => alloc::format!("{}\\", d),
        None => match dos_path.rfind('\\') {
            Some(i) => String::from(&dos_path[..=i]),
            None => String::from("C:\\"),
        },
    };
    let command_line = options.command_line.clone().unwrap_or_else(|| alloc::format!("\"{}\"", dos_path));
    // The command line and a large environment get pages of their own: Windows
    // allows 32767 characters of each, and rustc's linker lines use them.
    let line_units: Vec<u16> = command_line.encode_utf16().take(32_766).collect();
    let line_base = extra_pages((line_units.len() + 1) * 2, mapper, frame_allocator, mapped_pages)?;
    let made;
    let environment: &[u16] = match &options.environment {
        Some(block) => block,
        None => {
            // TEMP and USERPROFILE name folders: they have to be there
            // (Cygwin mounts /tmp on TEMP). Already there is fine.
            for dir in ["/tmp", "/home"] {
                if crate::fs::vfs::VFS.list_dir(dir).is_err() {
                    let _ = crate::fs::vfs::VFS.create_dir(dir);
                }
            }
            made = first_environment(&process, &options.extra_env);
            &made
        }
    };
    let env_base = match environment.len() {
        n if n > 0x1000 - 2 => extra_pages((n + 2) * 2, mapper, frame_allocator, mapped_pages)?,
        _ => env_base,
    };
    unsafe {
        use nt_abi::layout::*;
        let pp = params_base as *mut u8;
        (pp.add(0x00) as *mut u32).write_unaligned(PARAMS_SIZE as u32); // MaximumLength
        (pp.add(0x04) as *mut u32).write_unaligned(PARAMS_SIZE as u32); // Length
        (pp.add(0x08) as *mut u32).write_unaligned(1);                  // Flags: PROCESS_PARAMETERS_NORMALIZED
        let mut next = params_base + PARAMS_SIZE as u64;
        // A UNICODE_STRING at `field` holding `text`, with room for `capacity` units.
        let mut put = |field: usize, text: &str, capacity: usize| {
            let units: Vec<u16> = text.encode_utf16().collect();
            let cap = capacity.max(units.len() + 1);
            core::ptr::copy_nonoverlapping(units.as_ptr(), next as *mut u16, units.len());
            (pp.add(field) as *mut u16).write_unaligned((units.len() * 2) as u16);
            (pp.add(field + 2) as *mut u16).write_unaligned((cap * 2) as u16);
            (pp.add(field + 8) as *mut u64).write_unaligned(next);
            next += (cap as u64 * 2 + 15) & !15;
        };
        put(PARAMS_CURRENT_DIRECTORY, &exe_dir, 261);
        put(PARAMS_IMAGE_PATH_NAME, &dos_path, 0);
        core::ptr::copy_nonoverlapping(line_units.as_ptr(), line_base as *mut u16, line_units.len());
        (pp.add(PARAMS_COMMAND_LINE) as *mut u16).write_unaligned((line_units.len() * 2) as u16);
        (pp.add(PARAMS_COMMAND_LINE + 2) as *mut u16).write_unaligned(((line_units.len() + 1) * 2) as u16);
        (pp.add(PARAMS_COMMAND_LINE + 8) as *mut u64).write_unaligned(line_base);

        // Environment: "NAME=value\0" ... "\0".
        let at = env_base as *mut u16;
        core::ptr::copy_nonoverlapping(environment.as_ptr(), at, environment.len());
        at.add(environment.len()).write_unaligned(0);
        at.add(environment.len() + 1).write_unaligned(0);
        (pp.add(PARAMS_ENVIRONMENT) as *mut u64).write_unaligned(env_base);
        (pp.add(PARAMS_ENVIRONMENT_SIZE) as *mut u64).write_unaligned((environment.len() as u64 + 1) * 2);
    }

    // Inherited handles first, so they keep their values.
    if let Some(table) = &options.inherited {
        *process.handles.lock() = table.duplicate_all();
    }
    unsafe {
        use nt_abi::layout::{PARAMS_RUNTIME_DATA, PARAMS_WINDOW_FLAGS};
        let pp = params_base as *mut u8;
        (pp.add(PARAMS_WINDOW_FLAGS) as *mut u32).write_unaligned(options.startup_flags);
        // lpReserved2 goes in the params page's spare room, past the strings
        // (the page's last 1 KiB).
        let n = options.runtime_data.len().min(1024);
        if n > 0 {
            let at = params_base + 0x1000 - 1024;
            core::ptr::copy_nonoverlapping(options.runtime_data.as_ptr(), at as *mut u8, n);
            (pp.add(PARAMS_RUNTIME_DATA) as *mut u16).write_unaligned(n as u16);
            (pp.add(PARAMS_RUNTIME_DATA + 2) as *mut u16).write_unaligned(n as u16);
            (pp.add(PARAMS_RUNTIME_DATA + 8) as *mut u64).write_unaligned(at);
        }
    }

    // Standard handles (StandardInput/Output/Error): the objects the caller
    // gave (CreateProcess), else a console program's all refer to its
    // console; a GUI program has none (0), as on Windows.
    {
        use nt_abi::layout::{PARAMS_STD_ERROR, PARAMS_STD_INPUT, PARAMS_STD_OUTPUT};
        let mut handles = process.handles.lock();
        for (i, offset) in [PARAMS_STD_INPUT, PARAMS_STD_OUTPUT, PARAMS_STD_ERROR].into_iter().enumerate() {
            let object = match (&options.std_objects, &process.console) {
                (Some(objects), _) => objects[i].clone(),
                // Input: the console; output and errors: its active screen buffer.
                (None, Some(console)) if i == 0 => Some((crate::nt::objects::KernelObjectRef::Console(console.clone()), 0x001F_01FF)),
                (None, Some(console)) => Some((crate::nt::objects::KernelObjectRef::ConsoleBuffer(console.active()), 0x001F_01FF)),
                (None, None) => None,
            };
            let h = object.map_or(0, |(o, access)| handles.allocate_ref(o, access, 0));
            unsafe { ((params_base as usize + offset) as *mut u64).write_unaligned(h as u64) };
        }
    }

    // -----| KUSER_SHARED_DATA (0x7FFE_0000) |-----
    // One shared frame, mapped read-only into every process (kusd.rs). Not
    // in mapped_pages: it outlives the process.
    crate::nt::kusd::map_into(mapper, frame_allocator)?;

    let env = NtEnv {
        teb_base,
        peb_base,
        ldr_base,
        params_base,
    };
    *process.nt_env.lock() = env;

    crate::trace_println!("[LOADER] TEB={:#X}  PEB={:#X}  Ldr={:#X}  KUSD=0x7FFE0000", teb_base, peb_base, ldr_base);

    // ── 3c. Load DLLs and bind every import ─────────────────────────────────
    // Runs HERE, after the NT environment is built: TLS and PEB.Ldr need the
    // TEB and PEB. Also protects each section (read-only, NX).
    // A mesh kernel run: its sink (veil_abi::MeshSink, `write` filled in
    // once veil.dll is loaded) and its input, in pages of its own, charged
    // to its budget; the startup routine calls the kernel with them.
    let kernel_sink = match &options.kernel {
        Some(k) => {
            const INPUT_AT: u64 = 32;
            let bytes = INPUT_AT as usize + k.input.len();
            if !k.run.budget.charge((bytes as u64).next_multiple_of(4096)) {
                return Err(OVER_MEMORY_LIMIT);
            }
            let at = extra_pages(bytes, mapper, frame_allocator, mapped_pages)?;
            unsafe { core::ptr::copy_nonoverlapping(k.input.as_ptr(), (at + INPUT_AT) as *mut u8, k.input.len()) };
            linker.set_kernel_entry(crate::exec::modules::KernelEntry {
                export: k.export.clone(),
                args: [at + INPUT_AT, k.input.len() as u64, at],
            });
            Some(at)
        }
        None => None,
    };
    // A cell: its start block (veil_abi::CellStart) in a page of its own,
    // filled in once its channel is mapped (below, after the images are in
    // the VAD, so the channel can't land on one).
    let cell_start = match &options.cell {
        Some(c) => {
            if !c.budget.charge(4096) {
                return Err(OVER_MEMORY_LIMIT);
            }
            let at = extra_pages(core::mem::size_of::<veil_abi::CellStart>(), mapper, frame_allocator, mapped_pages)?;
            linker.set_kernel_entry(crate::exec::modules::KernelEntry { export: String::from(c.export()), args: [at, 0, 0] });
            Some(at)
        }
        None => None,
    };
    {
        let mut mem = crate::exec::modules::Mem { mapper: &mut *mapper, fa: &mut *frame_allocator, pages: &mut *mapped_pages, vad: None };
        crate::sched::kthread::turn();
        linker.link(&mut mem, teb_base, peb_base, ldr_base)?;
        // Where the kernel sends this process's exceptions (nt/exception.rs),
        // and where its threads after the first start (nt/process.rs).
        let dispatcher = linker.module_export(&mut mem, "ntdll.dll", "KiUserExceptionDispatcher").unwrap_or(0);
        process.exception_dispatcher.store(dispatcher, core::sync::atomic::Ordering::Release);
        // A native app's threads start in veil.dll (native/thread.rs).
        let thread_start = if native_started.is_some() {
            linker.module_export(&mut mem, veil_abi::DLL_NAME, veil_abi::THREAD_START_EXPORT).unwrap_or(0)
        } else {
            linker.module_export(&mut mem, "ntdll.dll", "RtlUserThreadStart").unwrap_or(0)
        };
        process.thread_entry.store(thread_start, core::sync::atomic::Ordering::Release);
        if let Some(sink) = kernel_sink {
            let write = linker.module_export(&mut mem, veil_abi::DLL_NAME, veil_abi::MESH_OUTPUT_EXPORT)
                .ok_or("this node's veil.dll can't take a mesh kernel's output (it's older than the kernel)")?;
            unsafe { (sink as *mut veil_abi::MeshSink).write_unaligned(veil_abi::MeshSink { write, ctx: 0 }) };
        }
    }
    *process.place.lock() = options.place.clone();
    // Its first thread (its stack and TEB belong to the process).
    process.threads.lock().push(Arc::new(crate::nt::process::ThreadObj::new(
        pid,
        main_tid,
        crate::nt::process::Start { rip: crate::exec::modules::INIT_ENTRY, rsp: launch_rsp, teb: teb_base, rcx: 0, rdx: 0, r8: 0 },
        options.suspended,
        Vec::new(),
    )));
    // VirtualAlloc must never hand out what the loader mapped.
    {
        let mut vad = process.vad.lock();
        for (base, size) in linker.regions() {
            vad.record_image(base, size);
        }
    }
    // A cell's end of its channel, shared with its app.
    if let (Some(c), Some(at)) = (&options.cell, cell_start) {
        const PAGE_READWRITE: u32 = 0x04;
        let section = c.section();
        let mapped = c.cell.mapped;
        let view = process.vad.lock().record_view(0, mapped as usize, PAGE_READWRITE, section.clone(), 0, None, false).map_err(|_| OVER_MEMORY_LIMIT)?;
        crate::nt::demand::add_section_view(
            view,
            mapped,
            section,
            0,
            PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE,
            false,
        );
        unsafe { (at as *mut veil_abi::CellStart).write_unaligned(c.start_block(view)) };
    }
    // Ended by somebody while others had their turns: with no thread yet, it's
    // off the list already, and nothing would end it again.
    crate::sched::kthread::turn();
    if !process.is_alive() {
        return Err("it was ended while it started");
    }
    // Kept for LoadLibrary / GetProcAddress.
    *process.linker.lock() = Some(linker);

    // Everything that can fail has now succeeded — hand ownership of the page
    // list to the process so teardown (not rollback) reclaims it.
    {
        let mut owned = process.mapped_pages.lock();
        owned.clear();
        owned.extend_from_slice(mapped_pages);
    }
    mapped_pages.clear();
    if let Some(note) = native_started.or(bridge_started) {
        crate::native::log::started(&process, note);
        // What follows its grants in force (perf.slice) applies from its
        // first thread.
        crate::native::grants_started(&process);
    }

    // 8. Spawn the Process Execution Task onto the Async Executor.
    crate::trace_println!("[LOADER] Spawning Execution Fiber for Pid={}...", pid);
    if options.priority_class != 0 {
        process.priority_class.store(options.priority_class, core::sync::atomic::Ordering::Relaxed);
    }
    // In its job before it runs a thing.
    core::mem::take(&mut *options.job.lock()).take(&process);
    if !options.suspended {
        process.live_threads.store(1, core::sync::atomic::Ordering::Release);
        crate::userland::vnr::spawn_fiber(process_execution_task(process.clone(), teb_base));
    }

    crate::trace_println!("[LOADER] Successfully prepared Windows executable at {:#X}", mapped_image_base + exe_entry_rva);
    // The process exists now: its hold ends when it is reaped
    // (native::mode::process_gone).
    hold.0 = None;
    listed.0 = None;
    Ok(process)
}

/// Why a start failed, for the native call that asked for it.
pub const OVER_MEMORY_LIMIT: &str = "the module needs more than its memory limit";
pub const CELL_EXE_CHANGED: &str = "the app's exe was replaced since it started";

/// A failed start (load_and_spawn_pe_with's error) as a native status.
pub fn launch_status(e: &str) -> veil_abi::Status {
    use veil_abi::status;
    match e {
        crate::exec::modules::NO_SUCH_EXPORT | crate::exec::modules::EXPORT_NOT_CODE => status::NOT_FOUND,
        OVER_MEMORY_LIMIT | "Out of memory for page tables" | "No frames for stack" | "No frame for process parameters" => status::NO_MEMORY,
        CELL_EXE_CHANGED => status::BUSY,
        _ => status::IO_ERROR,
    }
}

/// A new process's hold (security::policy::hold), let go if its start fails.
struct HoldGuard(Option<u32>);

impl Drop for HoldGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            let _ = crate::security::policy::hold(pid, None);
        }
    }
}

/// The native app at `path` as the kernel runs it: its `.veil` manifest
/// read and checked, and the abilities it has for the mode it starts in
/// (NATIVE_ABI_DESIGN.md §7, §9), fixed from now on. Refused: no manifest or
/// a bad one, a newer ABI than this kernel's, delay-loaded imports (a native
/// app has no loader of its own to resolve them with).
fn native_app(
    path: &str,
    file: &crate::nt::file::SharedFile,
    headers: &[u8],
    pe: &PeFile,
    performance: bool,
) -> Result<crate::native::App, &'static str> {
    let opt = u32::from_le_bytes(headers[0x3C..0x40].try_into().map_err(|_| "truncated PE")?) as usize + 24;
    if headers.get(opt..opt + 2) != Some(&[0x0B, 0x02][..]) {
        return Err("a native app must be a 64-bit (PE32+) image");
    }
    // Data directory 13: delay-load imports.
    let count = headers.get(opt + 108..opt + 112).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
    if count > 13 {
        let at = opt + 112 + 13 * 8;
        let dir = headers.get(at..at + 8).map_or([0u8; 8], |b| b.try_into().unwrap());
        if dir != [0u8; 8] {
            return Err("a native app can't have delay-loaded imports");
        }
    }

    let app = read_manifest(path, file, pe, "this native app has no .veil manifest section (pack it with veilpack)", performance)?
        .ok_or("this native app has more than one .veil section")?;
    crate::serial_println!(
        "[LOADER] native app {} ({}), {} Mode, abilities: {}",
        app.id, path, if app.performance() { "Performance" } else { "Security" },
        crate::native::ability_names(app.abilities())
    );
    Ok(app)
}

/// The app the program at `path` would start as, its `.veil` manifest read
/// and checked as a start checks it, without starting it: for the package
/// installer (native/package.rs). A Windows program without a manifest
/// isn't an app.
pub fn app_of(path: &str) -> Result<crate::native::App, &'static str> {
    let file = crate::nt::file::open_mapped(path).map_err(|_| "can't read the program")?;
    let data = crate::exec::modules::read_headers(&file)?;
    let pe = PeFile::parse(&data)?;
    let opt = u32::from_le_bytes(data.get(0x3C..0x40).ok_or("truncated PE")?.try_into().map_err(|_| "truncated PE")?) as usize + 24;
    let subsystem = data.get(opt + 68..opt + 70).map(|b| u16::from_le_bytes([b[0], b[1]]));
    if subsystem == Some(veil_abi::SUBSYSTEM_VEIL) {
        native_app(path, &file, &data, &pe, false)
    } else {
        windows_app(path, &file, &pe, false, false)?.ok_or("the program has no .veil manifest (veilpack pack)")
    }
}

/// A Windows program's manifest, if it has one (`veilpack pack --windows`):
/// what it may do through the bridge (NATIVE_ABI_DESIGN.md §8), fixed for
/// the mode it starts in. None without a `.veil` section; a bad manifest
/// refuses the start, as for a native app. Its console comes from its PE
/// subsystem (`console`), not from the manifest.
fn windows_app(
    path: &str,
    file: &crate::nt::file::SharedFile,
    pe: &PeFile,
    console: bool,
    performance: bool,
) -> Result<Option<crate::native::App>, &'static str> {
    if !pe.sections.iter().any(|s| s.name == veil_abi::SECTION_NAME) {
        return Ok(None);
    }
    let mut app = read_manifest(path, file, pe, "", performance)?.ok_or("this program has more than one .veil section")?;
    app.console = console;
    crate::serial_println!(
        "[LOADER] Windows program {} ({}) uses the native bridge, {} Mode, abilities: {}",
        app.id, path, if app.performance() { "Performance" } else { "Security" },
        crate::native::ability_names(app.abilities())
    );
    Ok(Some(app))
}

/// The `.veil` manifest of the program at `path`, read and checked, as the
/// app it describes: both of its profiles, the one for `performance` (the
/// mode it starts in) in force. Err(`missing`) without a `.veil` section,
/// Ok(None) with more than one.
fn read_manifest(
    path: &str,
    file: &crate::nt::file::SharedFile,
    pe: &PeFile,
    missing: &'static str,
    performance: bool,
) -> Result<Option<crate::native::App>, &'static str> {
    let mut found = pe.sections.iter().filter(|s| s.name == veil_abi::SECTION_NAME);
    let section = found.next().ok_or(missing)?;
    if found.next().is_some() {
        return Ok(None);
    }
    let size = (section.size_of_raw_data as usize).min(veil_abi::manifest::MAX_SIZE);
    let mut bytes = alloc::vec![0u8; size];
    let n = file.read_at(section.pointer_to_raw_data as u64, &mut bytes).map_err(|_| "can't read the native app's manifest")?;
    bytes.truncate(n);
    let manifest = veil_abi::Manifest::parse(&bytes).map_err(|e| {
        crate::serial_println!("[LOADER] {}: bad manifest: {:?}", path, e);
        e.describe()
    })?;
    let wanted = manifest.header.abi_version;
    if wanted >> 16 != veil_abi::ABI_VERSION >> 16 || wanted > veil_abi::ABI_VERSION {
        crate::serial_println!("[LOADER] {}: needs native ABI {:#x}, this kernel has {:#x}", path, wanted, veil_abi::ABI_VERSION);
        return Err("this program's manifest needs a newer VEILOS");
    }

    let folder = match path.rsplit_once('/') {
        Some(("", _)) | None => String::from("/"),
        Some((dir, _)) => String::from(dir),
    };
    let app = crate::native::App {
        id: String::from(manifest.id),
        name: String::from(manifest.name),
        version: String::from(manifest.version),
        folder,
        base: manifest.header.abilities,
        security_grants: manifest.header.security_grants,
        performance_grants: manifest.header.performance_grants,
        mode: crate::native::App::mode_for(
            manifest.header.abilities,
            manifest.header.security_grants,
            manifest.header.performance_grants,
            performance,
        ),
        console: manifest.header.flags & veil_abi::manifest_flags::NO_CONSOLE == 0,
        ui_scripts: manifest.ui_scripts().map(String::from).collect(),
        placement: manifest.header.placement,
        exe: String::from(path),
        cell: None,
        endpoints: alloc::sync::Arc::new(crate::native::net::Endpoints::from_manifest(&manifest)),
    };
    Ok(Some(app))
}

async fn process_execution_task(process: Arc<Process>, teb_base: u64) {
    crate::trace_println!(
        "[SCHED] Launching Pid={} ({}) → entry={:#X} stack={:#X} teb={:#X}",
        process.pid, process.name, process.entry_point, process.stack_top, teb_base
    );
    crate::task::yield_now().await;
    // Signal to the timer ISR that a user process is now running so it
    // takes over display duties from gui_refresh_task.
    crate::arch::interrupts::USER_PROCESS_ACTIVE.store(true, core::sync::atomic::Ordering::Relaxed);

    // Its first thread, on the least-loaded CPU (nt/process.rs), so the
    // executor (GUI, input, network) keeps running.
    let _ = teb_base;
    let main = process.threads.lock().first().cloned();
    if let Some(main) = main {
        crate::nt::process::start_thread(process, main);
    }
}

/// Everything that must happen once a user process stops running, regardless
/// of *how* it stopped (ExitProcess, page fault, GPF, #UD, ...) and regardless
/// of which CPU it was running on.
///
/// This used to live inline in the single-CPU branch of
/// `process_execution_task`, so on an SMP boot none of it ran: windows were
/// never destroyed, the process was never marked dead, USER_PROCESS_ACTIVE
/// stayed true and no memory was ever reclaimed.
///
/// It takes a while for a large program: others have their turns meanwhile.
/// The caller holds no spinlock.
pub fn on_process_exit(process: &Arc<Process>) {
    crate::sched::kthread::taking_turns(|| tear_down(process))
}

fn tear_down(process: &Arc<Process>) {
    // 0. Release any spinlock the long-jump skipped over.  See
    //    lock_guard::release_all_for_cpu() for why this exists.
    crate::exec::loader::release_leaked_locks();

    crate::arch::interrupts::USER_PROCESS_ACTIVE.store(false, core::sync::atomic::Ordering::Relaxed);

    // Invalidate this CPU's long-jump slot: with the process gone, a stray
    // ring-3 fault must NOT jump back onto a stack frame that no longer exists.
    invalidate_exec_context();

    // 1. Mark dead (idempotent — the fault handler / ExitProcess may have
    //    already done it).
    if process.is_alive() {
        process.terminate(0);
    }
    crate::nt::job::count_time(process);
    // Kept for whoever has a handle to it (GetProcessTimes).
    process.cycles.store(crate::sched::kthread::cpu_time(process.pid), core::sync::atomic::Ordering::Release);
    process.exited.store(crate::nt::kusd::system_time(), core::sync::atomic::Ordering::Release);
    // Its CPU-time slot goes back (the Task Manager's figures).
    crate::sched::kthread::forget_cpu_time(process.pid);
    // A drag it started is over (nt::clip).
    crate::nt::clip::process_gone(process.pid as u32);

    // 2. Its windows, registry handles, desktops and display objects.
    crate::nt::user::process_exited(process.pid);
    crate::nt::registry::process_exited(process.pid as u32);
    crate::native::log::process_exited(process.pid as u32);
    crate::security::mode::process_exited(process.pid as u32);
    crate::nt::winsta::process_exited(process);
    crate::nt::dxgk::kmt::process_exited(process.pid as u32, process.exit_code.try_lock().and_then(|c| *c));

    // The adaptive scheduler learns from the session that started at launch
    // (scheduler.rs); the profiles are saved every 30 s (flush_if_due).
    if let Some(mut s) = crate::sched::scheduler::SCHEDULER.try_lock() {
        let tick = crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed);
        s.on_process_exit(process.pid as u32, 0, tick);
    }

    // 3. Drop the process's worker threads.
    if let Some(mut tm) = crate::sched::process::THREAD_MANAGER.try_lock() {
        tm.remove_threads_for_pid(process.pid);
    }

    // 4. Tell its console window (if it owns it: a child shares its
    //    parent's), then close its NT handles and VADs.
    if let Some(console) = process.console.as_ref().filter(|c| c.pid() == process.pid) {
        // (Not locked meanwhile: `finish` gives others their turns.)
        let code = *process.exit_code.lock();
        console.finish(code);
    }
    // A native app's files (native/file.rs) are closed and written back.
    process.subsystem.on_exit(process);
    // Its unfinished I/O first: none of it ends in its memory from here on.
    process.io.close();
    let handles = process.handles.try_lock().map(|mut h| h.take_all());
    if handles.is_none() {
        crate::trace_println!("[EXIT] pid {}: handle table busy, handles left open", process.pid);
    }
    // One at a time: what a handle was the last to hold goes with it.
    for h in handles.into_iter().flatten() {
        drop(h);
        crate::sched::kthread::turn();
    }
    if let Some(mut vad) = process.vad.try_lock() { vad.release_all(); }
    process.linker.lock().take();
    crate::sched::kthread::turn();

    // The keyboard stays where it is. If a window of this program had it, it
    // went to the topmost one left when that window was closed (above); if
    // not, somebody is typing in another program.

    // 5. Release the address space.  reap_zombies() will also run, but doing
    //    it here means the frames are back on the free list immediately —
    //    relaunching the same EXE no longer has to wait up to a second for
    //    the reaper, and no longer collides with its own stale mapping.
    //    First nobody may be at work in it any more (Process::in_memory).
    let nobody = process.space.end();
    if nobody {
        release_process_memory(process);
        crate::sched::kthread::turn();
    } else {
        crate::serial_println!("[EXIT] pid {}: a CPU is still at work in its memory, which stays", process.pid);
    }

    // 6. Drop the page tables. release_process_memory needed them active; now
    //    move this CPU (and this thread's record) back to the kernel's tables.
    crate::sched::kthread::set_current_cr3(0);
    crate::mm::address_space::activate(0);
    if nobody {
        crate::mm::address_space::destroy(process.cr3);
    }

    // Reset LAST_USER_MODE_TICK so the timer ISR's recently_in_user_mode
    // grace period ends immediately, preventing the ISR from painting
    // alongside gui_refresh_task after clean process exit.
    crate::arch::interrupts::LAST_USER_MODE_TICK.store(0, core::sync::atomic::Ordering::Relaxed);

    crate::trace_println!(
        "[EXIT] Pid={} torn down. {} frames on free list.",
        process.pid, crate::mm::memory::free_frame_count()
    );
}

/// Unmap every page the process owns and return the frames to the allocator.
pub fn release_process_memory(process: &Arc<Process>) {
    crate::nt::demand::release_active();
    let pages: alloc::vec::Vec<u64> = {
        let mut owned = match process.mapped_pages.try_lock() {
            Some(g) => g,
            None => return,
        };
        core::mem::take(&mut *owned)
    };
    if pages.is_empty() { return; }

    let mut mapper = unsafe { memory::get_mapper() };
    let mut freed = 0usize;
    for (i, addr) in pages.into_iter().enumerate() {
        if i % 256 == 0 {
            crate::sched::kthread::turn();
        }
        let page = Page::containing_address(VirtAddr::new(addr));
        if memory::unmap_and_free_page(page, &mut mapper).is_ok() { freed += 1; }
    }
    crate::trace_println!("[EXIT] Released {} pages for pid {}", freed, process.pid);
}

// =====================================================================
// -----| Ring-3 launch / long-jump context |-----
// =====================================================================
//
// One saved kernel context per user thread (kthread::UserCtx).
// launch_into_usermode() fills it in; return_from_usermode() jumps back
// through it from a syscall or a fault.
//
// The slot is guarded by a validity flag. Without it, a stray ring-3 fault
// at a moment when no process was live would `jmp` onto a dead stack frame
// and corrupt the kernel in an unattributable way.

pub const MAX_EXEC_CPUS: usize = 8;

/// The CPU index lock tracking (lock_guard) is keyed by.
#[inline]
pub fn current_exec_cpu() -> usize {
    crate::arch::smp::cpu_index().min(MAX_EXEC_CPUS - 1)
}

/// Clear the running thread's long-jump slot once its process is gone.
pub fn invalidate_exec_context() {
    if crate::sched::kthread::current_pid() != 0 {
        unsafe { (*crate::sched::kthread::current_user()).jump_valid = false };
    }
}

/// True if the running thread has a live launch context to return to.
pub fn has_exec_context() -> bool {
    crate::sched::kthread::current_pid() != 0 && unsafe { (*crate::sched::kthread::current_user()).jump_valid }
}

/// Long-jump out of ring-3 back into the kernel context that launched it.
///
/// Callers are fault handlers and ExitProcess.  Because this is a raw `jmp`
/// that unwinds nothing, every spinlock held at this instant would stay
/// locked forever — so we force-release the tracked ones first.  See
/// `lock_guard`.
/// End process `pid` from outside: its thread stops the next time a timer
/// interrupt finds it in user mode (within a tick), or as any syscall returns
/// (`kill_if_requested`), which one that is waiting then does at once
/// (nt::process::STOPPED). Its exit code must already be set.
pub fn request_kill(pid: u32) {
    crate::sched::kthread::kill_pid(pid);
}

/// Called with the running thread in ring 3 (timer ISRs), or at the end of any
/// syscall (interrupts::syscall_dispatch), never inside one, whose stack would
/// be left with no Drop run:
/// carries out a pending `request_kill` the way ExitProcess would.
/// Returns if nothing is pending.
pub fn kill_if_requested() {
    if crate::sched::kthread::current_pid() != 0 && crate::sched::kthread::take_kill() {
        crate::arch::interrupts::USER_PROCESS_ACTIVE.store(false, core::sync::atomic::Ordering::Relaxed);
        unsafe { return_from_usermode() }
    }
}

pub unsafe fn return_from_usermode() -> ! {
    let cpu_id = current_exec_cpu();

    // Release anything the abandoned kernel frame was holding.  This is the
    // fix for "app crashes → desktop freezes": a bad user pointer inside a
    // syscall used to leave WINDOWS (or PROCESSOR, or the heap) locked.
    lock_guard::release_all_for_cpu(cpu_id);

    let user = crate::sched::kthread::current_user();
    // ...and the process a system call held (kthread::UserCtx::syscall_proc).
    // Never its last reference: the thread's start routine holds another
    // until it has run thread_stopped.
    drop(unsafe { (*user).syscall_proc.take() });
    // Nobody looks for its registers on this stack from now on.
    crate::nt::suspend::gone(user);
    if crate::sched::kthread::current_pid() == 0 || !unsafe { (*user).jump_valid } {
        // Nothing to return to.  Jumping would be worse than stopping.
        crate::trace_println!(
            "[LOADER] return_from_usermode() on CPU {} with no valid context — halting CPU",
            cpu_id
        );
        crate::arch::interrupts::USER_PROCESS_ACTIVE
            .store(false, core::sync::atomic::Ordering::Relaxed);
        unsafe { core::arch::asm!("sti") };
        loop { x86_64::instructions::hlt(); }
    }

    // Consume the context: a second fault must not reuse it.
    unsafe { (*user).jump_valid = false };

    unsafe {
        let ctx_ptr = (*user).jump.as_mut_ptr();
        core::arch::asm!(
            "mov rbx, [rdi + 0]",
            "mov rbp, [rdi + 8]",
            "mov r12, [rdi + 16]",
            "mov r13, [rdi + 24]",
            "mov r14, [rdi + 32]",
            "mov r15, [rdi + 40]",
            "mov rsp, [rdi + 48]",
            "mov rcx, [rdi + 56]",
            "jmp rcx",
            in("rdi") ctx_ptr,
            options(noreturn)
        );
    }
}

/// Force-release locks abandoned by a long-jump on the current CPU.
pub fn release_leaked_locks() {
    lock_guard::release_all_for_cpu(current_exec_cpu());
}

// =====================================================================
// -----| lock_guard: spinlocks that survive a long-jump |-----
// =====================================================================
//
// `return_from_usermode()` is a raw `jmp` — no unwinding, no Drop.  Any
// spin::Mutex held by the syscall handler at that moment stays locked for
// the rest of the boot.  In practice that meant one bad pointer from a
// Win32 app permanently wedged WINDOWS and the desktop stopped drawing
// windows (or the timer ISR spun on it with interrupts off, which looks
// like a total freeze).
//
// Syscall handlers take their locks through `lock_tracked()`.  The guard
// registers a force-unlock thunk in a small per-CPU table and deregisters
// it on normal Drop.  If the frame is abandoned instead, the long-jump
// path walks the table and releases everything in reverse order.
pub mod lock_guard {
    use core::sync::atomic::{AtomicUsize, Ordering};

    const MAX_TRACKED: usize = 8;

    #[derive(Clone, Copy)]
    struct Entry {
        ptr:      usize,
        unlocker: Option<unsafe fn(usize)>,
    }

    struct Table(core::cell::UnsafeCell<[[Entry; MAX_TRACKED]; super::MAX_EXEC_CPUS]>);
    unsafe impl Sync for Table {}

    static TABLE: Table = Table(core::cell::UnsafeCell::new(
        [[Entry { ptr: 0, unlocker: None }; MAX_TRACKED]; super::MAX_EXEC_CPUS]
    ));

    static DEPTH: [AtomicUsize; super::MAX_EXEC_CPUS] =
        [const { AtomicUsize::new(0) }; super::MAX_EXEC_CPUS];

    unsafe fn unlock_thunk<T>(ptr: usize) {
        let m = unsafe { &*(ptr as *const spin::Mutex<T>) };
        unsafe { m.force_unlock() };
    }

    /// RAII guard that both dereferences like a MutexGuard and keeps the
    /// lock in the per-CPU release table.
    pub struct TrackedGuard<'a, T: 'a> {
        guard: Option<spin::MutexGuard<'a, T>>,
        cpu:   usize,
        slot:  usize,
    }

    impl<'a, T> core::ops::Deref for TrackedGuard<'a, T> {
        type Target = T;
        fn deref(&self) -> &T { self.guard.as_ref().unwrap() }
    }
    impl<'a, T> core::ops::DerefMut for TrackedGuard<'a, T> {
        fn deref_mut(&mut self) -> &mut T { self.guard.as_mut().unwrap() }
    }

    impl<'a, T> Drop for TrackedGuard<'a, T> {
        fn drop(&mut self) {
            // Deregister first, then release: if we are unwinding normally
            // the entry must not outlive the guard.
            let depth = DEPTH[self.cpu].load(Ordering::Acquire);
            if depth == self.slot + 1 {
                DEPTH[self.cpu].store(self.slot, Ordering::Release);
            }
            unsafe {
                (*TABLE.0.get())[self.cpu][self.slot] = Entry { ptr: 0, unlocker: None };
            }
            drop(self.guard.take());
        }
    }

    /// Acquire `m`, recording it so a long-jump can release it.
    pub fn lock_tracked<T>(m: &'static spin::Mutex<T>) -> TrackedGuard<'static, T> {
        let cpu  = super::current_exec_cpu();
        let slot = DEPTH[cpu].load(Ordering::Acquire);
        let guard = m.lock();

        if slot < MAX_TRACKED {
            unsafe {
                (*TABLE.0.get())[cpu][slot] = Entry {
                    ptr: m as *const _ as usize,
                    unlocker: Some(unlock_thunk::<T>),
                };
            }
            DEPTH[cpu].store(slot + 1, Ordering::Release);
            TrackedGuard { guard: Some(guard), cpu, slot }
        } else {
            // Table full — degrade to an untracked lock rather than failing.
            crate::serial_println!("[LOCK] tracking table full on CPU {}", cpu);
            TrackedGuard { guard: Some(guard), cpu, slot: MAX_TRACKED - 1 }
        }
    }

    /// Release every lock still registered for `cpu`, newest first.
    ///
    /// SAFETY-ish: this is only ever reached on a path where the owning
    /// kernel frame has been abandoned, so nobody can still be using the
    /// protected data.
    pub fn release_all_for_cpu(cpu: usize) {
        if cpu >= super::MAX_EXEC_CPUS { return; }
        let depth = DEPTH[cpu].swap(0, Ordering::AcqRel);
        if depth == 0 { return; }
        crate::serial_println!("[LOCK] force-releasing {} abandoned lock(s) on CPU {}", depth, cpu);
        for i in (0..depth.min(MAX_TRACKED)).rev() {
            let entry = unsafe { (*TABLE.0.get())[cpu][i] };
            if let (Some(f), true) = (entry.unlocker, entry.ptr != 0) {
                unsafe { f(entry.ptr) };
            }
            unsafe {
                (*TABLE.0.get())[cpu][i] = Entry { ptr: 0, unlocker: None };
            }
        }
    }
}

/// Address space for a TEB (and, for a process, its environment pages):
/// `pages` pages plus a guard page. The pool only moves forward.
pub fn alloc_teb_range(pages: u64) -> u64 {
    static TEB_POOL_BASE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0x7FF_0000_0000);
    TEB_POOL_BASE.fetch_add((pages + 1) * 0x1000, core::sync::atomic::Ordering::Relaxed)
}

/// Transition from ring 0 to ring 3.
pub unsafe fn launch_into_usermode(entry: u64, stack_top: u64, teb_base: u64) {
    unsafe { launch_into_usermode_with(entry, stack_top, teb_base, 0, 0, 0) }
}

/// Enter ring 3 at `entry` with RSP `stack_top`, GS_BASE `teb_base`, and
/// RCX/RDX/R8 holding the first three arguments.
pub unsafe fn launch_into_usermode_with(entry: u64, stack_top: u64, teb_base: u64, arg0: u64, arg1: u64, arg2: u64) {
    unsafe { launch_with_registers(&crate::nt::suspend::Registers::at(entry, stack_top, [arg0, arg1, arg2]), teb_base) }
}

/// Enter ring 3 with these registers and GS_BASE `teb_base`.
pub unsafe fn launch_with_registers(registers: &crate::nt::suspend::Registers, teb_base: u64) {
    unsafe {
    let uds = crate::arch::gdt::get_selectors().user_data_selector.0 as u64;
    let user = crate::sched::kthread::current_user();
    let ctx_ptr = (*user).jump.as_mut_ptr();
    // Popped from the stack below: a copy of its own, in this frame.
    let registers = registers.clone();

    // Syscalls and interrupts from ring 3 enter on this thread's own stack,
    // below this frame (which the long jump returns to).
    let rsp: u64;
    core::arch::asm!("mov {}, rsp", out(reg) rsp, options(nomem, nostack, preserves_flags));
    crate::sched::kthread::set_kernel_entry_stack((rsp - 512) & !0xF);

    // Arm the long-jump slot *before* entering ring 3 — the very first
    // instruction of the entry point can fault.
    (*user).jump_valid = true;

    // syscall_entry swapgs's into the per-CPU block. If the previous process
    // left via a long-jump out of a syscall, the exit swapgs never ran and
    // KERNEL_GS_BASE still holds that process's TEB — fix it before ring 3.
    crate::arch::smp::reset_kernel_gs_base();

    crate::trace_println!(
        "[LOADER] iretq   entry={:#X}  rsp={:#X}  gs.base={:#X}",
        registers.trap.rip, registers.trap.rsp, teb_base
    );
    core::arch::asm!(
        "mov [rdi + 0], rbx",
        "mov [rdi + 8], rbp",
        "mov [rdi + 16], r12",
        "mov [rdi + 24], r13",
        "mov [rdi + 32], r14",
        "mov [rdi + 40], r15",
        "mov [rdi + 48], rsp",
        "lea rax, [rip + 2f]",
        "mov [rdi + 56], rax",

        "mov ds, si",
        "mov es, si",
        "mov gs, si",

        "mov ecx, 0xC0000101",
        "mov eax, r14d",
        "mov rdx, r14",
        "shr rdx, 32",
        "wrmsr",

        // As exception::common_entry's way back.
        "mov rsp, r15",
        "fxrstor [rsp]",
        "add rsp, 512",
        "pop r15", "pop r14", "pop r13", "pop r12", "pop r11", "pop r10", "pop r9", "pop r8",
        "pop rdi", "pop rsi", "pop rbp", "pop rbx", "pop rdx", "pop rcx", "pop rax",
        "add rsp, 16",
        "iretq",
        "2:",
        in("rdi") ctx_ptr,
        in("rsi") uds,
        in("r14") teb_base,
        in("r15") &registers,
        out("rax") _,
        out("rcx") _,
        out("rdx") _,
        clobber_abi("C")
    );

    // Control reaches here only via return_from_usermode(), which already
    // cleared the flag.  Clearing again is harmless and documents intent.
    (*crate::sched::kthread::current_user()).jump_valid = false;
    }
}
