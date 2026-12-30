//! Threads, child processes and pipes (W6).
//!
//! CreateProcess finds the program as Windows does (the name as given, then
//! with ".exe", through the application's folder, the current directory,
//! the system folder and PATH), and gives it the caller's environment,
//! current directory and standard handles unless told otherwise. The
//! kernel loads it and hands back process and thread handles, which are
//! signalled when it ends.

use nt_abi::times::{KernelUserTimes, PROCESS_TIMES, THREAD_TIMES};
use nt_abi::{status, NtStatus, ProcessParams, ProcessResult, ThreadResult, CURRENT_PROCESS};

use crate::util::{wstr, WBuf};
use crate::{check, fail, Bool, Handle};

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn VeilCreateThread(start: u64, param: u64, flags: u64, result: *mut ThreadResult) -> NtStatus;
    fn VeilCreateProcess(params: *const ProcessParams, result: *mut ProcessResult) -> NtStatus;
    fn VeilCreatePipe(read: *mut Handle, write: *mut Handle, size: u64) -> NtStatus;
    fn NtTerminateThread(thread: Handle, code: NtStatus) -> NtStatus;
    fn NtResumeThread(thread: Handle, previous: *mut u32) -> NtStatus;
    fn NtSuspendThread(thread: Handle, previous: *mut u32) -> NtStatus;
    fn NtGetContextThread(thread: Handle, context: *mut u8) -> NtStatus;
    fn NtSetContextThread(thread: Handle, context: *const u8) -> NtStatus;
    fn NtWaitForMultipleObjects(count: u32, handles: *const Handle, kind: u32, alertable: u8, timeout: *const i64) -> NtStatus;
    fn NtQueryInformationProcess(process: Handle, class: u32, info: *mut u8, length: u32, ret: *mut u32) -> NtStatus;
    fn NtQueryInformationThread(thread: Handle, class: u32, info: *mut u8, length: u32, ret: *mut u32) -> NtStatus;
    fn NtOpenProcess(out: *mut Handle, access: u32, attributes: *const u8, client_id: *const u64) -> NtStatus;
    fn NtDuplicateObject(src_process: Handle, src: Handle, dst_process: Handle, dst: *mut Handle, access: u32, attributes: u32, options: u32) -> NtStatus;
    fn RtlExitUserThread(code: u32) -> !;
}

const STILL_ACTIVE: u32 = 259;
const WAIT_FAILED: u32 = u32::MAX;
const WAIT_TIMEOUT: u32 = 258;

// -----| threads |-----

#[no_mangle]
pub unsafe extern "system" fn CreateThread(_sa: usize, stack: usize, start: u64, param: u64, flags: u32, tid: *mut u32) -> Handle {
    let mut r = ThreadResult::default();
    // The stack size in the upper half (0: the default).
    let s = unsafe { VeilCreateThread(start, param, flags as u64 | (stack as u64 >> 12) << 32, &mut r) };
    if s != status::SUCCESS {
        fail(s);
        return 0;
    }
    if !tid.is_null() {
        unsafe { *tid = r.tid as u32 };
    }
    r.handle
}

#[no_mangle]
pub unsafe extern "system" fn CreateRemoteThread(process: Handle, sa: usize, stack: usize, start: u64, param: u64, flags: u32, tid: *mut u32) -> Handle {
    if process != CURRENT_PROCESS {
        fail(status::ACCESS_DENIED);
        return 0;
    }
    unsafe { CreateThread(sa, stack, start, param, flags, tid) }
}

#[no_mangle]
pub extern "system" fn ExitThread(code: u32) -> ! {
    unsafe { RtlExitUserThread(code) }
}

#[no_mangle]
pub extern "system" fn TerminateThread(thread: Handle, code: u32) -> Bool {
    check(unsafe { NtTerminateThread(thread, code as NtStatus) })
}

#[no_mangle]
pub extern "system" fn ResumeThread(thread: Handle) -> u32 {
    let mut prev = 0;
    let s = unsafe { NtResumeThread(thread, &mut prev) };
    if s != status::SUCCESS {
        fail(s);
        return u32::MAX;
    }
    prev
}

/// The thread runs none of the program's code once this returns.
#[no_mangle]
pub extern "system" fn SuspendThread(thread: Handle) -> u32 {
    let mut prev = 0;
    let s = unsafe { NtSuspendThread(thread, &mut prev) };
    if s != status::SUCCESS {
        fail(s);
        return u32::MAX;
    }
    prev
}

/// The registers `context`'s flags name, of a thread that's suspended (one that
/// isn't is stopped for a moment).
#[no_mangle]
pub unsafe extern "system" fn GetThreadContext(thread: Handle, context: *mut u8) -> Bool {
    crate::check(unsafe { NtGetContextThread(thread, context) })
}

#[no_mangle]
pub unsafe extern "system" fn SetThreadContext(thread: Handle, context: *const u8) -> Bool {
    crate::check(unsafe { NtSetContextThread(thread, context) })
}

/// THREAD_BASIC_INFORMATION: exit status, TEB, process and thread ids.
pub(crate) fn thread_info(thread: Handle) -> Option<[u64; 6]> {
    let mut info = [0u64; 6];
    let s = unsafe { NtQueryInformationThread(thread, 0, info.as_mut_ptr() as *mut u8, 48, core::ptr::null_mut()) };
    if s != status::SUCCESS {
        fail(s);
        return None;
    }
    Some(info)
}

/// PROCESS_BASIC_INFORMATION: exit status, PEB, affinity, priority, id, parent.
fn process_info(process: Handle) -> Option<[u64; 6]> {
    let mut info = [0u64; 6];
    let s = unsafe { NtQueryInformationProcess(process, 0, info.as_mut_ptr() as *mut u8, 48, core::ptr::null_mut()) };
    if s != status::SUCCESS {
        fail(s);
        return None;
    }
    Some(info)
}

#[no_mangle]
pub unsafe extern "system" fn GetExitCodeThread(thread: Handle, code: *mut u32) -> Bool {
    match thread_info(thread) {
        Some(i) => {
            let s = i[0] as u32;
            unsafe { *code = if s == status::PENDING as u32 { STILL_ACTIVE } else { s } };
            1
        }
        None => 0,
    }
}

#[no_mangle]
pub extern "system" fn GetThreadId(thread: Handle) -> u32 {
    thread_info(thread).map_or(0, |i| i[3] as u32)
}

#[no_mangle]
pub extern "system" fn GetProcessIdOfThread(thread: Handle) -> u32 {
    thread_info(thread).map_or(0, |i| i[2] as u32)
}

#[no_mangle]
pub extern "system" fn SetThreadPriorityBoost(_thread: Handle, _disable: Bool) -> Bool {
    1
}

#[no_mangle]
pub extern "system" fn SetThreadAffinityMask(_thread: Handle, _mask: usize) -> usize {
    1
}

#[no_mangle]
pub unsafe extern "system" fn SetThreadDescription(_thread: Handle, _name: *const u16) -> i32 {
    0
}

#[no_mangle]
pub unsafe extern "system" fn GetThreadTimes(t: Handle, created: *mut u64, exited: *mut u64, kernel: *mut u64, user: *mut u64) -> Bool {
    let mut times = KernelUserTimes::default();
    let s = unsafe { NtQueryInformationThread(t, THREAD_TIMES, &mut times as *mut _ as *mut u8, size_of::<KernelUserTimes>() as u32, core::ptr::null_mut()) };
    unsafe { give_times(s, &times, [created, exited, kernel, user]) }
}

#[no_mangle]
pub unsafe extern "system" fn GetProcessTimes(p: Handle, created: *mut u64, exited: *mut u64, kernel: *mut u64, user: *mut u64) -> Bool {
    let mut times = KernelUserTimes::default();
    let s = unsafe { NtQueryInformationProcess(p, PROCESS_TIMES, &mut times as *mut _ as *mut u8, size_of::<KernelUserTimes>() as u32, core::ptr::null_mut()) };
    unsafe { give_times(s, &times, [created, exited, kernel, user]) }
}

/// What was asked for, to the caller. (FILETIMEs: only 4-aligned.) VEILOS
/// doesn't tell kernel time from user time: it's all user time (nt_abi::times).
unsafe fn give_times(s: NtStatus, times: &KernelUserTimes, to: [*mut u64; 4]) -> Bool {
    if !status::is_success(s) {
        return fail(s);
    }
    for (p, v) in to.into_iter().zip([times.created, times.exited, times.kernel, times.user]) {
        if !p.is_null() {
            unsafe { p.write_unaligned(v) };
        }
    }
    1
}

// -----| waiting |-----

#[no_mangle]
pub unsafe extern "system" fn WaitForMultipleObjectsEx(count: u32, handles: *const Handle, all: Bool, ms: u32, alertable: Bool) -> u32 {
    if alertable != 0 {
        return crate::apc::alertable(ms, |t| unsafe { WaitForMultipleObjectsEx(count, handles, all, t, 0) });
    }
    let timeout: i64 = -(ms as i64) * 10_000;
    let t = if ms == u32::MAX { core::ptr::null() } else { &timeout as *const i64 };
    let s = unsafe { NtWaitForMultipleObjects(count, handles, if all != 0 { 0 } else { 1 }, 0, t) };
    match s {
        status::TIMEOUT => WAIT_TIMEOUT,
        s if (0..64).contains(&s) => s as u32,
        s => {
            fail(s);
            WAIT_FAILED
        }
    }
}

#[no_mangle]
pub unsafe extern "system" fn WaitForMultipleObjects(count: u32, handles: *const Handle, all: Bool, ms: u32) -> u32 {
    unsafe { WaitForMultipleObjectsEx(count, handles, all, ms, 0) }
}

// -----| processes |-----

#[no_mangle]
pub unsafe extern "system" fn GetExitCodeProcess(process: Handle, code: *mut u32) -> Bool {
    match process_info(process) {
        Some(i) => {
            let s = i[0] as u32;
            unsafe { *code = if s == status::PENDING as u32 { STILL_ACTIVE } else { s } };
            1
        }
        None => 0,
    }
}

#[no_mangle]
pub extern "system" fn GetProcessId(process: Handle) -> u32 {
    process_info(process).map_or(0, |i| i[4] as u32)
}

#[no_mangle]
pub extern "system" fn TerminateProcess(process: Handle, code: u32) -> Bool {
    check(unsafe { crate::NtTerminateProcess(process, code as NtStatus) })
}

/// Is `path` an existing file (not a directory)?
fn is_file(path: &[u16]) -> bool {
    let mut b = WBuf::new();
    b.extend(path);
    let attrs = unsafe { crate::file::GetFileAttributesW(b.as_ptr()) };
    attrs != u32::MAX && attrs & 0x10 == 0
}

/// `name` made absolute in `out` (GetFullPathName).
fn full_path(name: &[u16], out: &mut WBuf) -> bool {
    let mut b = WBuf::new();
    b.extend(name);
    let n = unsafe { crate::file::GetFullPathNameW(b.as_ptr(), out.buf.len() as u32, out.buf.as_mut_ptr(), core::ptr::null_mut()) };
    if n == 0 || n as usize >= out.buf.len() {
        return false;
    }
    out.len = n as usize;
    true
}

fn ends_with_exe(name: &[u16]) -> bool {
    let n = name.len();
    n >= 4 && name[n - 4] == b'.' as u16 && crate::util::eq_ignore_case(&name[n - 3..], &[b'e' as u16, b'x' as u16, b'e' as u16])
}

/// Try `dir\name` (and with ".exe") as a program.
fn try_in(dir: &[u16], name: &[u16], out: &mut WBuf) -> bool {
    for ext in [false, true] {
        if ext && ends_with_exe(name) {
            continue;
        }
        let mut candidate = WBuf::new();
        candidate.extend(dir);
        if !dir.is_empty() && dir[dir.len() - 1] != b'\\' as u16 {
            candidate.push(b'\\' as u16);
        }
        candidate.extend(name);
        if ext {
            candidate.push_str(".exe");
        }
        let mut full = WBuf::new();
        if full_path(candidate.as_slice(), &mut full) && is_file(full.as_slice()) {
            *out = full;
            return true;
        }
    }
    false
}

/// Find the program `name` names: as a path if it has one, else through the
/// usual folders and PATH.
fn find_program(name: &[u16], out: &mut WBuf) -> bool {
    let has_path = name.iter().any(|&c| c == b'\\' as u16 || c == b'/' as u16 || c == b':' as u16);
    if has_path {
        return try_in(&[], name, out);
    }
    // The application's own folder.
    let mut exe = [0u16; 520];
    let n = unsafe { crate::module::GetModuleFileNameW(0, exe.as_mut_ptr(), exe.len() as u32) } as usize;
    if let Some(slash) = exe[..n].iter().rposition(|&c| c == b'\\' as u16) {
        if try_in(&exe[..slash], name, out) {
            return true;
        }
    }
    // The current directory, then the system folder.
    let mut cwd = [0u16; 520];
    let n = unsafe { crate::file::GetCurrentDirectoryW(cwd.len() as u32, cwd.as_mut_ptr()) } as usize;
    if try_in(&cwd[..n], name, out) {
        return true;
    }
    let system: [u16; 9] = [b'C' as u16, b':' as u16, b'\\' as u16, b'S' as u16, b'Y' as u16, b'S' as u16, b'T' as u16, b'E' as u16, b'M' as u16];
    if try_in(&system, name, out) {
        return true;
    }
    // PATH.
    let key: [u16; 5] = [b'P' as u16, b'A' as u16, b'T' as u16, b'H' as u16, 0];
    let mut path = [0u16; 2048];
    let n = unsafe { crate::env::GetEnvironmentVariableW(key.as_ptr(), path.as_mut_ptr(), path.len() as u32) } as usize;
    if n > 0 && n < path.len() {
        for dir in path[..n].split(|&c| c == b';' as u16).filter(|d| !d.is_empty()) {
            if try_in(dir, name, out) {
                return true;
            }
        }
    }
    false
}

/// Find the program a command line starts with. Quoted, it's what is between
/// the quotes. Otherwise it ends at a space, and as its name may have spaces
/// too, each longer one is tried until there is such a file:
/// `C:\Program Files\App\remove.exe /S` tries `C:\Program` first.
fn find_in_line(line: &[u16], out: &mut WBuf) -> bool {
    let blank = |c: &u16| *c == b' ' as u16 || *c == b'\t' as u16;
    let Some(start) = line.iter().position(|c| !blank(c)) else { return false };
    let rest = &line[start..];
    if rest[0] == b'"' as u16 {
        let body = &rest[1..];
        let end = body.iter().position(|&c| c == b'"' as u16).unwrap_or(body.len());
        return find_program(&body[..end], out);
    }
    (1..=rest.len()).any(|end| (end == rest.len() || blank(&rest[end])) && !blank(&rest[end - 1]) && find_program(&rest[..end], out))
}

const CREATE_UNICODE_ENVIRONMENT: u32 = 0x400;
const CREATE_NEW_CONSOLE: u32 = 0x10;
const DETACHED_PROCESS: u32 = 0x8;
const STARTF_USESTDHANDLES: u32 = 0x100;

/// An ANSI environment block as UTF-16 (allocated; free with util::free).
unsafe fn widen_environment(env: *const u8) -> *mut u16 {
    let mut n = 0;
    while unsafe { *env.add(n) } != 0 || unsafe { *env.add(n + 1) } != 0 {
        n += 1;
    }
    n += 2;
    let out = crate::util::alloc(n * 2) as *mut u16;
    for i in 0..n {
        unsafe { *out.add(i) = *env.add(i) as u16 };
    }
    out
}

#[no_mangle]
pub unsafe extern "system" fn CreateProcessW(
    application: *const u16,
    command_line: *mut u16,
    _process_sa: usize,
    _thread_sa: usize,
    inherit: Bool,
    flags: u32,
    environment: *const u8,
    current_dir: *const u16,
    startup: *const u8,
    info: *mut u8,
) -> Bool {
    unsafe { create(0, application, command_line, inherit, flags, environment, current_dir, startup, info) }
}

/// For shell32's "runas": CreateProcessW of a program that has its own
/// console, if any, and an administrator's token. If the user isn't one,
/// ERROR_ELEVATION_REQUIRED.
#[no_mangle]
pub unsafe extern "system" fn VeilCreateProcessAsAdministrator(command_line: *mut u16, current_dir: *const u16, startup: *const u8, info: *mut u8) -> Bool {
    let flags = CREATE_NEW_CONSOLE as u64 | nt_abi::AS_ADMINISTRATOR;
    unsafe { create_with(0, core::ptr::null(), command_line, 0, flags, core::ptr::null(), current_dir, startup, info) }
}

/// Start a program with `token` (0: like the caller's).
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn create(
    token: Handle,
    application: *const u16,
    command_line: *mut u16,
    inherit: Bool,
    flags: u32,
    environment: *const u8,
    current_dir: *const u16,
    startup: *const u8,
    info: *mut u8,
) -> Bool {
    unsafe { create_with(token, application, command_line, inherit, flags as u64, environment, current_dir, startup, info) }
}

/// `all_flags`: CreateProcess's, and VEILOS's own above them.
#[allow(clippy::too_many_arguments)]
unsafe fn create_with(
    token: Handle,
    application: *const u16,
    command_line: *mut u16,
    inherit: Bool,
    all_flags: u64,
    environment: *const u8,
    current_dir: *const u16,
    startup: *const u8,
    info: *mut u8,
) -> Bool {
    let flags = all_flags as u32;
    // The program.
    let mut image = WBuf::new();
    let found = if !application.is_null() {
        let name = unsafe { wstr(application) };
        try_in(&[], name, &mut image)
    } else if !command_line.is_null() {
        let line = unsafe { wstr(command_line) };
        find_in_line(line, &mut image)
    } else {
        false
    };
    if !found {
        crate::SetLastError(2); // ERROR_FILE_NOT_FOUND
        return 0;
    }

    // Its command line: as given, or the application name.
    let mut line = WBuf::new();
    if command_line.is_null() {
        line.push(b'"' as u16);
        line.extend(image.as_slice());
        line.push(b'"' as u16);
    }

    // Its current directory and environment: the caller's unless given.
    let mut cwd = WBuf::new();
    if current_dir.is_null() {
        let n = unsafe { crate::file::GetCurrentDirectoryW(cwd.buf.len() as u32, cwd.buf.as_mut_ptr()) };
        cwd.len = n as usize;
    } else {
        cwd.extend(unsafe { wstr(current_dir) });
    }
    let mut owned_env: *mut u16 = core::ptr::null_mut();
    let env: u64 = if environment.is_null() {
        owned_env = crate::env::GetEnvironmentStringsW();
        owned_env as u64
    } else if flags & CREATE_UNICODE_ENVIRONMENT != 0 {
        environment as u64
    } else {
        owned_env = unsafe { widen_environment(environment) };
        owned_env as u64
    };

    // Standard handles: those in STARTUPINFO, else (sharing the console)
    // the caller's own.
    let use_given = !startup.is_null() && unsafe { *(startup.add(60) as *const u32) } & STARTF_USESTDHANDLES != 0;
    let (std_handles, use_std) = if use_given {
        unsafe { ([*(startup.add(80) as *const u64), *(startup.add(88) as *const u64), *(startup.add(96) as *const u64)], 1) }
    } else if flags & (CREATE_NEW_CONSOLE | DETACHED_PROCESS) == 0 {
        (
            [crate::GetStdHandle(-10i32 as u32), crate::GetStdHandle(-11i32 as u32), crate::GetStdHandle(-12i32 as u32)],
            1,
        )
    } else {
        ([0; 3], 0)
    };

    // STARTUPINFOEX's attribute list: a pseudo-console to run in.
    let pseudo = if flags & EXTENDED_STARTUPINFO_PRESENT != 0 && !startup.is_null() {
        let list = unsafe { *(startup.add(104) as *const *const u8) };
        unsafe { attribute(list, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE) }.unwrap_or(0)
    } else {
        0
    };
    // Which handles it inherits, if not all, and the jobs it starts in.
    let given = |which: usize| {
        let list = if flags & EXTENDED_STARTUPINFO_PRESENT != 0 && !startup.is_null() { unsafe { *(startup.add(104) as *const *const u8) } } else { core::ptr::null() };
        unsafe { array_attribute(list, which) }
    };
    let (handles, handle_count) = given(PROC_THREAD_ATTRIBUTE_HANDLE_LIST);
    let (jobs, job_count) = given(PROC_THREAD_ATTRIBUTE_JOB_LIST);
    // What it gives up from the start: one or two numbers, or (the second) one
    // of 32 bits.
    let mitigations = match given(PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY) {
        (0, _) => [0; 2],
        (p, n) => unsafe { [*(p as *const u64), if n > 1 { *(p as *const u64).add(1) } else { 0 }] },
    };
    let no_children = match given(PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY) {
        (0, _) => 0,
        // PROCESS_CREATION_CHILD_PROCESS_RESTRICTED; not OVERRIDE, 2.
        (p, _) => (unsafe { *(p as *const u32) } & 3 == 1) as u64,
    };
    // An AppContainer to start it in, and whether as a less privileged one.
    let mut boxed: Handle = 0;
    if let (what @ 1.., _) = given(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES) {
        let s = unsafe { crate::container::boxed(token, what as *const u8, &mut boxed) };
        if s != status::SUCCESS {
            if !owned_env.is_null() {
                if environment.is_null() { crate::env::FreeEnvironmentStringsW(owned_env) } else { crate::util::free(owned_env as *mut u8); 1 };
            }
            return fail(s);
        }
    }
    let less_privileged = match given(PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY) {
        (0, _) => 0,
        // PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT.
        (p, _) => (unsafe { *(p as *const u32) } & 1) as u64,
    };
    // There, the caller's console handles mean nothing: the program gets the
    // pseudo-console's (redirected ones pass on, as on Windows).
    let std_handles = if pseudo != 0 && !use_given {
        std_handles.map(|h| if crate::console::is_console_handle(h) { 0 } else { h })
    } else {
        std_handles
    };

    let params = ProcessParams {
        image: image.as_ptr() as u64,
        // As given, however long; `line` holds just the program's own name.
        command_line: if command_line.is_null() { line.as_ptr() as u64 } else { command_line as u64 },
        current_directory: if cwd.len > 0 { cwd.as_ptr() as u64 } else { 0 },
        environment: env,
        flags: all_flags,
        std_handles: std_handles.map(|h| if h == crate::INVALID_HANDLE_VALUE { 0 } else { h }),
        use_std_handles: use_std,
        inherit_handles: (inherit != 0) as u64,
        startup_flags: if startup.is_null() { 0 } else { (unsafe { *(startup.add(60) as *const u32) }) as u64 },
        runtime_data: if startup.is_null() { 0 } else { unsafe { *(startup.add(72) as *const u64) } },
        runtime_size: if startup.is_null() { 0 } else { (unsafe { *(startup.add(66) as *const u16) }) as u64 },
        console: pseudo,
        handles,
        handle_count,
        jobs,
        job_count,
        token: if boxed != 0 { boxed } else { token } as u64,
        mitigations,
        no_children,
        less_privileged,
        desktop: if startup.is_null() { 0 } else { unsafe { *(startup.add(16) as *const u64) } }, // lpDesktop
    };
    let mut result = ProcessResult::default();
    let s = unsafe { VeilCreateProcess(&params, &mut result) };
    if boxed != 0 {
        unsafe { crate::NtClose(boxed) };
    }
    if !owned_env.is_null() {
        if environment.is_null() {
            crate::env::FreeEnvironmentStringsW(owned_env);
        } else {
            crate::util::free(owned_env as *mut u8);
        }
    }
    if s != status::SUCCESS {
        return fail(s);
    }
    if !info.is_null() {
        unsafe {
            *(info as *mut u64) = result.process;
            *(info.add(8) as *mut u64) = result.thread;
            *(info.add(16) as *mut u32) = result.pid as u32;
            *(info.add(20) as *mut u32) = result.tid as u32;
        }
    }
    1
}

#[no_mangle]
pub unsafe extern "system" fn CreateProcessA(
    application: *const u8,
    command_line: *mut u8,
    process_sa: usize,
    thread_sa: usize,
    inherit: Bool,
    flags: u32,
    environment: *const u8,
    current_dir: *const u8,
    startup: *const u8,
    info: *mut u8,
) -> Bool {
    let app = (!application.is_null()).then(|| unsafe { crate::util::widen(application) });
    let mut line = (!command_line.is_null()).then(|| unsafe { crate::util::widen(command_line) });
    let dir = (!current_dir.is_null()).then(|| unsafe { crate::util::widen(current_dir) });
    // STARTUPINFOA is STARTUPINFOW but for its strings; of those lpDesktop, at
    // 16, is the one that's used. (An EX one is 112 bytes.)
    let desktop;
    let mut info_w = [0u64; 14];
    let startup = if startup.is_null() {
        startup
    } else {
        unsafe {
            let size = if flags & EXTENDED_STARTUPINFO_PRESENT != 0 { 112 } else { 104 };
            core::ptr::copy_nonoverlapping(startup, info_w.as_mut_ptr() as *mut u8, size);
            if info_w[2] != 0 {
                desktop = crate::util::widen(info_w[2] as *const u8);
                info_w[2] = desktop.as_ptr() as u64;
            }
        }
        info_w.as_ptr() as *const u8
    };
    unsafe {
        CreateProcessW(
            app.as_ref().map_or(core::ptr::null(), |a| a.as_ptr()),
            line.as_mut().map_or(core::ptr::null_mut(), |l| l.buf.as_mut_ptr()),
            process_sa,
            thread_sa,
            inherit,
            flags,
            environment,
            dir.as_ref().map_or(core::ptr::null(), |d| d.as_ptr()),
            startup,
            info,
        )
    }
}

/// STARTUPINFO for this process: the flags and C runtime data its parent
/// gave, and its standard handles.
#[no_mangle]
pub unsafe extern "system" fn GetStartupInfoW(info: *mut u8) {
    unsafe {
        use nt_abi::layout::{PARAMS_RUNTIME_DATA, PARAMS_WINDOW_FLAGS};
        let pp = crate::process_parameters();
        core::ptr::write_bytes(info, 0, 104);
        *(info as *mut u32) = 104;
        *(info.add(60) as *mut u32) = *(pp.add(PARAMS_WINDOW_FLAGS) as *const u32);
        *(info.add(66) as *mut u16) = *(pp.add(PARAMS_RUNTIME_DATA) as *const u16);
        *(info.add(72) as *mut u64) = *(pp.add(PARAMS_RUNTIME_DATA + 8) as *const u64);
        *(info.add(64) as *mut u16) = 1; // SW_SHOWNORMAL
        *(info.add(80) as *mut u64) = crate::GetStdHandle(-10i32 as u32);
        *(info.add(88) as *mut u64) = crate::GetStdHandle(-11i32 as u32);
        *(info.add(96) as *mut u64) = crate::GetStdHandle(-12i32 as u32);
    }
}

#[no_mangle]
pub unsafe extern "system" fn GetStartupInfoA(info: *mut u8) {
    unsafe { GetStartupInfoW(info) }
}

// -----| pipes and handles |-----

#[no_mangle]
pub unsafe extern "system" fn CreatePipe(read: *mut Handle, write: *mut Handle, sa: usize, size: u32) -> Bool {
    let ok = check(unsafe { VeilCreatePipe(read, write, size as u64) });
    if ok != 0 {
        unsafe {
            apply_inherit(*read, sa);
            apply_inherit(*write, sa);
        }
    }
    ok
}

/// A new handle goes to children only if its SECURITY_ATTRIBUTES ask. A pipe's
/// reader sees the end only once every write handle is closed, so a child
/// handed the write end of its own stdin would wait forever.
/// (Events, mutexes and the like still start out inheritable: a stray copy of
/// those changes nothing a program can see.)
pub fn apply_inherit(h: Handle, sa: usize) {
    // SECURITY_ATTRIBUTES: length, descriptor, bInheritHandle.
    let inherit = sa != 0 && unsafe { *((sa + 16) as *const u32) } != 0;
    SetHandleInformation(h, HANDLE_FLAG_INHERIT, if inherit { HANDLE_FLAG_INHERIT } else { 0 });
}

#[no_mangle]
pub unsafe extern "system" fn DuplicateHandle(
    src_process: Handle,
    src: Handle,
    dst_process: Handle,
    dst: *mut Handle,
    access: u32,
    inherit: Bool,
    options: u32,
) -> Bool {
    let attributes = if inherit != 0 { 2 } else { 0 }; // OBJ_INHERIT
    check(unsafe { NtDuplicateObject(src_process, src, dst_process, dst, access, attributes, options) })
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtSetInformationObject(h: Handle, class: u32, info: *const u8, length: u32) -> NtStatus;
    fn NtQueryObject(h: Handle, class: u32, info: *mut u8, length: u32, ret: *mut u32) -> NtStatus;
}

#[no_mangle]
pub unsafe extern "system" fn OpenProcess(access: u32, inherit: Bool, pid: u32) -> Handle {
    // OBJECT_ATTRIBUTES: its length, and Attributes at 24 (OBJ_INHERIT).
    let mut attributes = [0u8; 48];
    attributes[0] = 48;
    if inherit != 0 {
        attributes[24] = 2;
    }
    let client = [pid as u64, 0];
    let mut h: Handle = 0;
    let s = unsafe { NtOpenProcess(&mut h, access, attributes.as_ptr(), client.as_ptr()) };
    if s != status::SUCCESS {
        fail(s);
        return 0;
    }
    h
}

const HANDLE_FLAG_INHERIT: u32 = 1;

/// Whether CreateProcess(bInheritHandles) gives children this handle.
/// (Handles start out inheritable; ProtectFromClose isn't kept.)
#[no_mangle]
pub extern "system" fn SetHandleInformation(h: Handle, mask: u32, flags: u32) -> Bool {
    if mask & HANDLE_FLAG_INHERIT == 0 {
        return 1;
    }
    let info = [(flags & HANDLE_FLAG_INHERIT != 0) as u8, 0];
    check(unsafe { NtSetInformationObject(h, 4, info.as_ptr(), 2) })
}

#[no_mangle]
pub unsafe extern "system" fn GetHandleInformation(h: Handle, flags: *mut u32) -> Bool {
    let mut info = [0u8; 2];
    let s = unsafe { NtQueryObject(h, 4, info.as_mut_ptr(), 2, core::ptr::null_mut()) };
    if s != status::SUCCESS {
        return fail(s);
    }
    if !flags.is_null() {
        unsafe { *flags = info[0] as u32 };
    }
    1
}

/// Programs are looked for in the current directory too (unless
/// NoDefaultCurrentDirectoryInExePath is set, which VEILOS doesn't use).
#[no_mangle]
pub extern "system" fn NeedCurrentDirectoryForExePathW(_name: *const u16) -> Bool {
    1
}

#[no_mangle]
pub extern "system" fn NeedCurrentDirectoryForExePathA(_name: *const u8) -> Bool {
    1
}

// -----| process/thread attribute lists (STARTUPINFOEX) |-----
//
// Kept as given: a 24-byte header (room, used) and 24 bytes per attribute
// (number, size, value). The pseudo-console, the handle list and the job list
// change how VEILOS starts a program; the others (parent process, mitigation
// policy, ...) are kept and unused.

const EXTENDED_STARTUPINFO_PRESENT: u32 = 0x0008_0000;
const PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE: usize = 0x0002_0016;
const PROC_THREAD_ATTRIBUTE_EXTENDED_FLAGS: usize = 0x0006_0001;
const EXTENDED_PROCESS_CREATION_FLAG_ELEVATION_HANDLED: u32 = 1;
const PROC_THREAD_ATTRIBUTE_HANDLE_LIST: usize = 0x0002_0002;
const PROC_THREAD_ATTRIBUTE_JOB_LIST: usize = 0x0002_000D;
const PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY: usize = 0x0002_0007;
const PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY: usize = 0x0002_000E;
const PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES: usize = 0x0002_0009;
const PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY: usize = 0x0002_000F;
/// Which CPUs it's best on: hints, and VEILOS has its own ways.
const PROC_THREAD_ATTRIBUTE_PREFERRED_NODE: usize = 0x0002_0004;
const PROC_THREAD_ATTRIBUTE_GROUP_AFFINITY: usize = 0x0003_0003;
const PROC_THREAD_ATTRIBUTE_IDEAL_PROCESSOR: usize = 0x0003_0005;
/// COMPONENT_KTM: no kernel transactions. There are none.
const PROC_THREAD_ATTRIBUTE_COMPONENT_FILTER: usize = 0x0002_001A;

/// An attribute that's an array of handles: where it is and how many.
unsafe fn array_attribute(list: *const u8, which: usize) -> (u64, u64) {
    if list.is_null() {
        return (0, 0);
    }
    let used = unsafe { *(list.add(4) as *const u32) } as usize;
    (0..used)
        .find_map(|i| unsafe {
            let e = list.add(24 + i * 24) as *const u64;
            (*e as usize == which).then(|| (*e.add(2), *e.add(1) / 8))
        })
        .unwrap_or((0, 0))
}

/// An attribute's value in a list (the pointer-sized value itself).
unsafe fn attribute(list: *const u8, which: usize) -> Option<u64> {
    if list.is_null() {
        return None;
    }
    let used = unsafe { *(list.add(4) as *const u32) } as usize;
    (0..used).find_map(|i| unsafe {
        let e = list.add(24 + i * 24) as *const u64;
        (*e as usize == which).then(|| *e.add(2))
    })
}

#[no_mangle]
pub unsafe extern "system" fn InitializeProcThreadAttributeList(list: *mut u8, count: u32, _flags: u32, size: *mut usize) -> Bool {
    // Windows' size: a 24-byte header and 24 bytes per attribute.
    let need = 24 + count as usize * 24;
    if list.is_null() || unsafe { *size } < need {
        unsafe { *size = need };
        crate::SetLastError(122); // ERROR_INSUFFICIENT_BUFFER
        return 0;
    }
    unsafe {
        core::ptr::write_bytes(list, 0, need);
        *(list as *mut u32) = count;
    }
    1
}

#[no_mangle]
pub unsafe extern "system" fn UpdateProcThreadAttribute(list: *mut u8, _flags: u32, which: usize, value: *const u8, size: usize, _previous: *mut u8, _ret: *mut usize) -> Bool {
    if list.is_null() {
        crate::SetLastError(87);
        return 0;
    }
    // ("I see to elevation myself", as cmd.exe says of all it starts: nothing
    // here is started with more rights than its parent, so that's kept. The
    // other flags there ask for something.)
    let handles_elevation = which == PROC_THREAD_ATTRIBUTE_EXTENDED_FLAGS && size == 4 && !value.is_null()
        && unsafe { (value as *const u32).read_unaligned() } & !EXTENDED_PROCESS_CREATION_FLAG_ELEVATION_HANDLED == 0;
    // One that isn't kept is refused: whoever asks may count on it.
    if !handles_elevation && !matches!(
        which,
        PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE | PROC_THREAD_ATTRIBUTE_HANDLE_LIST | PROC_THREAD_ATTRIBUTE_JOB_LIST
            | PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES | PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY
            | PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY | PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY | PROC_THREAD_ATTRIBUTE_COMPONENT_FILTER
            | PROC_THREAD_ATTRIBUTE_PREFERRED_NODE | PROC_THREAD_ATTRIBUTE_GROUP_AFFINITY | PROC_THREAD_ATTRIBUTE_IDEAL_PROCESSOR
    ) {
        let line = alloc::format!("[KERNEL32] UpdateProcThreadAttribute({which:#x}) isn't implemented yet\0");
        unsafe { OutputDebugStringA(line.as_ptr()) };
        crate::SetLastError(50); // ERROR_NOT_SUPPORTED
        return 0;
    }
    let (room, used) = unsafe { (*(list as *const u32) as usize, *(list.add(4) as *const u32) as usize) };
    if used >= room {
        crate::SetLastError(122);
        return 0;
    }
    unsafe {
        let e = list.add(24 + used * 24) as *mut u64;
        *e = which as u64;
        *e.add(1) = size as u64;
        // lpValue as given: the HPCON itself, or the address of the value.
        *e.add(2) = value as u64;
        *(list.add(4) as *mut u32) = used as u32 + 1;
    }
    1
}

#[no_mangle]
pub extern "system" fn DeleteProcThreadAttributeList(_list: *mut u8) {}

// -----| debug output |-----

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn VeilDebugPrint(text: *const u8, length: usize) -> NtStatus;
}

/// OutputDebugString: to the kernel's log (there's no debugger to hear it).
#[no_mangle]
pub unsafe extern "system" fn OutputDebugStringA(text: *const u8) {
    if !text.is_null() {
        unsafe { VeilDebugPrint(text, crate::util::alen(text)) };
    }
}

#[no_mangle]
pub unsafe extern "system" fn OutputDebugStringW(text: *const u16) {
    if text.is_null() {
        return;
    }
    let mut out = [0u8; 1024];
    let mut n = 0;
    for &u in unsafe { wstr(text) } {
        if n < out.len() {
            out[n] = if u < 0x80 { u as u8 } else { b'?' };
            n += 1;
        }
    }
    unsafe { VeilDebugPrint(out.as_ptr(), n) };
}
