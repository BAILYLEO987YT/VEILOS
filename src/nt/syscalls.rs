// =============================================================================
// VEILOS: NT system services for VEILOS's own ntdll.dll (WIN32_DESIGN.md)
// =============================================================================
//
// The numbers and structure layouts are shared with ntdll through the
// `nt_abi` crate. Arguments 1-4 arrive in registers (r10 copied to the first
// argument, rdx, r8, r9); the rest are read from the caller's stack with
// `interrupts::syscall_stack_arg`. Every service returns an NTSTATUS.
//
// Waiting services (console reads, delays, object waits) give the CPU to
// other threads while they wait and end the process if it's killed meanwhile.

use alloc::sync::Arc;
use alloc::vec::Vec;
use nt_abi::{status, sys, IoStatusBlock, NtStatus, CURRENT_PROCESS};

use crate::arch::interrupts::syscall_stack_arg as stack;
use crate::nt::file::{out_ok, ptr_ok};
use crate::nt::memory::{MEM_REPLACE_PLACEHOLDER, MEM_RESERVE_PLACEHOLDER};
use crate::nt::objects::KernelObjectRef;
use crate::sched::process::Process;

/// True for the syscall numbers this module serves.
pub fn handles(id: u64) -> bool {
    (sys::BASE as u64..sys::END as u64).contains(&id)
}

pub fn dispatch(id: u64, a0: u64, a1: u64, a2: u64, a3: u64) -> u64 {
    if !crate::nt::sysprof::on() {
        return dispatch_inner(id, a0, a1, a2, a3);
    }
    let t0 = crate::arch::time::rdtsc();
    let r = dispatch_inner(id, a0, a1, a2, a3);
    crate::nt::sysprof::record((id - sys::BASE as u64) as usize, crate::arch::time::rdtsc().wrapping_sub(t0));
    r
}

fn dispatch_inner(id: u64, a0: u64, a1: u64, a2: u64, a3: u64) -> u64 {
    // Borrowed from the thread's record, where the dispatcher holds it for
    // the call: NtTerminateProcess and NtTerminateThread don't return, and a
    // reference of this frame's own would keep the ended process in memory
    // for the rest of the boot (430 KB for each program run).
    let Some(proc) = crate::sched::process::syscall_process() else {
        return ret(status::INVALID_HANDLE);
    };
    if let Err(s) = permitted(proc, id as u32, a0, a1, a2, a3) {
        return ret(s);
    }
    // Said before anything is done: how it went couldn't be, after.
    if status_block(id as u32, a1, a2, a3).is_some_and(|iosb| iosb != 0 && !out_ok(iosb, core::mem::size_of::<IoStatusBlock>())) {
        return ret(status::ACCESS_VIOLATION);
    }
    let s = match id as u32 {
        sys::NT_TERMINATE_PROCESS => terminate_process(proc, a0, a1 as NtStatus),
        sys::NT_WRITE_FILE => io(proc, a0, a1, a2, a3, true),
        sys::NT_READ_FILE => io(proc, a0, a1, a2, a3, false),
        sys::NT_CREATE_IO_COMPLETION => {
            if out_ok(a0, 8) {
                let port = KernelObjectRef::Port(Arc::new(crate::nt::io::PortHandle::new()));
                let h = proc.handles.lock().allocate_ref(port, a1 as u32, 0);
                unsafe { (a0 as *mut u64).write_unaligned(h as u64) };
                status::SUCCESS
            } else {
                status::ACCESS_VIOLATION
            }
        }
        sys::NT_SET_IO_COMPLETION => crate::nt::io::set_completion(proc, a0, a1, a2, a3, stack(4).unwrap_or(0)),
        sys::NT_REMOVE_IO_COMPLETION_EX => crate::nt::io::remove_completions(proc, a0, a1, a2, a3, stack(4).unwrap_or(0)),
        sys::NT_CANCEL_IO_FILE => crate::nt::io::cancel_io(proc, a0, 0, a1, true),
        sys::NT_CANCEL_IO_FILE_EX => crate::nt::io::cancel_io(proc, a0, a1, a2, false),
        sys::NT_CANCEL_SYNCHRONOUS_IO_FILE => crate::nt::io::cancel_synchronous(proc, a0, a1, a2),
        sys::NT_FS_CONTROL_FILE => fs_control(proc, a0, a1, a2, a3),
        sys::NT_FLUSH_VIRTUAL_MEMORY => crate::nt::section::flush_view(proc, a0, a1, a2, a3),
        sys::NT_COMPARE_OBJECTS => crate::nt::objects::compare(proc, a0, a1),
        sys::NT_SET_THREAD_EXECUTION_STATE => crate::sys::awake::set_thread(proc, a0 as u32, a1),
        sys::VEIL_POWER_REQUEST => crate::sys::awake::call(proc, a0, a1, a2),
        sys::NT_OPEN_PROCESS_TOKEN | sys::NT_OPEN_PROCESS_TOKEN_EX | sys::NT_OPEN_THREAD_TOKEN | sys::NT_OPEN_THREAD_TOKEN_EX
        | sys::NT_DUPLICATE_TOKEN | sys::NT_FILTER_TOKEN | sys::NT_QUERY_INFORMATION_TOKEN | sys::NT_SET_INFORMATION_TOKEN
        | sys::NT_ACCESS_CHECK | sys::NT_CREATE_LOW_BOX_TOKEN
        | sys::NT_QUERY_SECURITY_OBJECT | sys::NT_SET_SECURITY_OBJECT => crate::security::token::call(proc, id as u32, a0, a1, a2, a3),
        sys::VEIL_IO_DONE => crate::nt::io::io_done(proc, a0, a1, a2, a3, stack(4).unwrap_or(0)),
        sys::NT_CLOSE => close(proc, a0),
        sys::NT_DELAY_EXECUTION => delay_execution(a1),
        sys::NT_ALLOCATE_VIRTUAL_MEMORY => allocate_vm(proc, a0, a1, a3),
        sys::NT_FREE_VIRTUAL_MEMORY => free_vm(proc, a0, a1, a2, a3),
        sys::NT_ALLOCATE_VIRTUAL_MEMORY_EX => allocate_vm_ex(proc, a0, a1, a2, a3),
        sys::NT_PROTECT_VIRTUAL_MEMORY => protect_vm(proc, a0, a1, a2, a3),
        sys::NT_QUERY_VIRTUAL_MEMORY => query_vm(proc, a0, a1, a2, a3),
        sys::NT_CREATE_FILE => {
            let r = crate::nt::file::create_file(proc, a0, a1, a2, a3);
            trace_name(proc, "open", a2, r);
            r
        }
        sys::NT_OPEN_FILE => {
            let r = crate::nt::file::open_file(proc, a0, a1, a2, a3);
            trace_name(proc, "open", a2, r);
            r
        }
        sys::NT_QUERY_FULL_ATTRIBUTES_FILE => {
            let r = crate::nt::file::query_full_attributes(proc, a0, a1);
            trace_name(proc, "full attributes", a0, r);
            r
        }
        sys::NT_QUERY_INFORMATION_FILE => {
            let class = stack(4).unwrap_or(0) as u32;
            let r = match crate::nt::pipe::query(proc, a0, a1, a2, a3 as u32 as usize, class) {
                Some(r) => r,
                None => with_file(proc, a0, |f| crate::nt::file::query_information(f, access_of(proc, a0), a1, a2, a3 as u32 as usize, class)),
            };
            if proc.trace_syscalls.load(core::sync::atomic::Ordering::Relaxed) {
                crate::serial_println!("[FILE] pid {}: query {:#x} class {} -> {:#x}", proc.pid, a0, class, r as u32);
            }
            r
        }
        sys::NT_SET_INFORMATION_FILE => set_file(proc, a0, a1, a2, a3 as u32 as usize, stack(4).unwrap_or(0) as u32),
        sys::NT_QUERY_DIRECTORY_FILE => with_file(proc, a0, |f| crate::nt::file::query_directory(proc, f)),
        sys::NT_QUERY_ATTRIBUTES_FILE => {
            let r = crate::nt::file::query_attributes(proc, a0, a1);
            trace_name(proc, "attributes", a0, r);
            r
        }
        sys::NT_DELETE_FILE => crate::nt::file::delete(proc, a0),
        sys::VEIL_AT_RESTART => crate::nt::file::at_restart(proc, a0, a1, a2 as u32 != 0),
        sys::NT_CREATE_JOB_OBJECT => crate::nt::job::create(proc, a0, a1, a2, false),
        sys::NT_OPEN_JOB_OBJECT => crate::nt::job::create(proc, a0, a1, a2, true),
        sys::NT_ASSIGN_PROCESS_TO_JOB_OBJECT => crate::nt::job::assign(proc, a0, a1),
        sys::NT_SET_INFORMATION_JOB_OBJECT => crate::nt::job::set(proc, a0, a1 as u32, a2, a3 as u32 as usize),
        sys::NT_QUERY_INFORMATION_JOB_OBJECT => crate::nt::job::query(proc, a0, a1 as u32, a2, a3 as u32 as usize, stack(4).unwrap_or(0)),
        sys::NT_TERMINATE_JOB_OBJECT => crate::nt::job::terminate(proc, a0, a1 as i32),
        sys::NT_SET_INFORMATION_THREAD => crate::nt::priority::set_thread(proc, a0, a1 as u32, a2, a3 as u32),
        sys::NT_SET_INFORMATION_PROCESS => crate::nt::priority::set_process(proc, a0, a1 as u32, a2, a3 as u32),
        sys::NT_IS_PROCESS_IN_JOB => crate::nt::job::holds(proc, a0, a1),
        sys::NT_LOCK_FILE => match object(proc, a0) {
            Some(KernelObjectRef::File(f)) => crate::nt::file::lock(proc, f, access_of(proc, a0), a1, a2, a3),
            Some(_) => status::INVALID_DEVICE_REQUEST,
            None => status::INVALID_HANDLE,
        },
        sys::NT_NOTIFY_CHANGE_DIRECTORY_FILE => match object(proc, a0) {
            Some(KernelObjectRef::File(f)) => crate::nt::file::notify_change(proc, f, access_of(proc, a0), a1, a2, a3),
            Some(_) => status::INVALID_DEVICE_REQUEST,
            None => status::INVALID_HANDLE,
        },
        sys::NT_UNLOCK_FILE => with_file(proc, a0, |f| crate::nt::file::unlock(proc, f, a1, a2, a3)),
        sys::NT_FLUSH_BUFFERS_FILE => match object(proc, a0) {
            Some(KernelObjectRef::Pipe(end)) => crate::nt::pipe::flush(proc, end, a1),
            _ => with_file(proc, a0, |f| crate::nt::file::flush(f, a1)),
        },
        sys::NT_DEVICE_IO_CONTROL_FILE => match object(proc, a0) {
            Some(KernelObjectRef::Device(d)) => crate::nt::ntos::io::program_device_control(
                &d,
                stack(4).unwrap_or(0),
                stack(5).unwrap_or(0) as u32,
                stack(6).unwrap_or(0),
                stack(7).unwrap_or(0) as u32 as usize,
                stack(8).unwrap_or(0),
                stack(9).unwrap_or(0) as u32 as usize,
            ),
            Some(_) => status::OBJECT_TYPE_MISMATCH,
            None => status::INVALID_HANDLE,
        },
        sys::NT_CREATE_EVENT => crate::nt::ipc::create_event(proc, a0, a1, a2, a3, stack(4).unwrap_or(0)),
        sys::NT_SET_EVENT => set_event(proc, a0, a1, true),
        sys::NT_RESET_EVENT => set_event(proc, a0, a1, false),
        sys::NT_WAIT_FOR_SINGLE_OBJECT => crate::nt::process::wait_single(proc, a0, a2),
        sys::NT_WAIT_FOR_MULTIPLE_OBJECTS => crate::nt::process::wait_multiple(proc, a0, a1, a2),
        sys::NT_TERMINATE_THREAD => crate::nt::process::terminate_thread(proc, a0, a1),
        sys::NT_QUERY_INFORMATION_PROCESS => crate::nt::process::query_process(proc, a0, a1, a2, a3),
        sys::NT_READ_VIRTUAL_MEMORY => crate::nt::process::read_memory(proc, a0, a1, a2, a3),
        sys::NT_WRITE_VIRTUAL_MEMORY => crate::nt::section::write_memory(proc, a0, a1, a2, a3),
        sys::NT_CREATE_SECTION => crate::nt::section::create_section(proc, a0, a1, a2, a3),
        sys::NT_MAP_VIEW_OF_SECTION => crate::nt::section::map_view(proc, a0, a1, a2),
        sys::NT_MAP_VIEW_OF_SECTION_EX => crate::nt::section::map_view_ex(proc, a0, a1, a2, a3),
        sys::NT_UNMAP_VIEW_OF_SECTION => crate::nt::section::unmap_view(proc, a0, a1, 0),
        sys::NT_UNMAP_VIEW_OF_SECTION_EX => crate::nt::section::unmap_view(proc, a0, a1, a2 as u32),
        sys::NT_CREATE_MUTANT => crate::nt::ipc::create_mutant(proc, a0, a1, a2, a3),
        sys::NT_CREATE_DIRECTORY_OBJECT => crate::nt::ipc::create_directory(proc, a0, a1, a2),
        sys::NT_OPEN_EVENT => crate::nt::ipc::open_by_attrs(proc, a0, a1, a2, crate::nt::ipc::KIND_EVENT),
        sys::NT_OPEN_MUTANT => crate::nt::ipc::open_by_attrs(proc, a0, a1, a2, crate::nt::ipc::KIND_MUTEX),
        sys::NT_OPEN_SEMAPHORE => crate::nt::ipc::open_by_attrs(proc, a0, a1, a2, crate::nt::ipc::KIND_SEMAPHORE),
        sys::NT_OPEN_SECTION => crate::nt::ipc::open_by_attrs(proc, a0, a1, a2, crate::nt::ipc::KIND_SECTION),
        sys::NT_OPEN_DIRECTORY_OBJECT => crate::nt::ipc::open_by_attrs(proc, a0, a1, a2, crate::nt::ipc::KIND_DIRECTORY),
        sys::NT_QUERY_EVENT => crate::nt::ipc::query_event(proc, a0, a1, a2, a3, stack(4).unwrap_or(0)),
        sys::NT_QUERY_SEMAPHORE => crate::nt::ipc::query_semaphore(proc, a0, a1, a2, a3, stack(4).unwrap_or(0)),
        sys::NT_CREATE_TIMER => crate::nt::ipc::create_timer(proc, a0, a1, a2, a3),
        sys::NT_SET_TIMER => crate::nt::ipc::set_timer(proc, a0, a1),
        sys::NT_CANCEL_TIMER => crate::nt::ipc::cancel_timer(proc, a0, a1),
        sys::NT_CREATE_SYMBOLIC_LINK_OBJECT => crate::nt::ipc::create_link(proc, a0, a1, a2, a3),
        sys::NT_OPEN_SYMBOLIC_LINK_OBJECT => crate::nt::ipc::open_by_attrs(proc, a0, a1, a2, crate::nt::ipc::KIND_LINK),
        sys::NT_QUERY_SYMBOLIC_LINK_OBJECT => crate::nt::ipc::query_link(proc, a0, a1, a2),
        sys::NT_QUERY_DIRECTORY_OBJECT => crate::nt::ipc::query_directory(
            proc, a0, a1, a2, a3, stack(4).unwrap_or(0), stack(5).unwrap_or(0), stack(6).unwrap_or(0),
        ),
        sys::NT_QUERY_TIMER => crate::nt::ipc::query_timer(proc, a0, a1, a2, a3, stack(4).unwrap_or(0)),
        sys::NT_QUERY_INFORMATION_THREAD => crate::nt::process::query_thread(proc, a0, a1, a2, a3),
        sys::NT_SUSPEND_THREAD => crate::nt::suspend::suspend_thread(proc, a0, a1),
        sys::NT_GET_CONTEXT_THREAD => crate::nt::suspend::get_context(proc, a0, a1),
        sys::NT_SET_CONTEXT_THREAD => crate::nt::suspend::set_context(proc, a0, a1),
        sys::NT_SUSPEND_PROCESS => crate::nt::suspend::suspend_process(proc, a0),
        sys::NT_RESUME_PROCESS => crate::nt::suspend::resume_process(proc, a0),
        sys::NT_RESUME_THREAD => crate::nt::process::resume_thread(proc, a0, a1),
        sys::NT_DUPLICATE_OBJECT => crate::nt::process::duplicate(proc, a0, a1, a2, a3),
        sys::NT_OPEN_PROCESS => crate::nt::process::open_process(proc, a0, a1 as u32, a2, a3),
        sys::NT_OPEN_THREAD => crate::nt::process::open_thread(proc, a0, a1 as u32, a2, a3),
        sys::NT_QUERY_SECTION => crate::nt::section::query_section(proc, a0, a1, a2, a3),
        sys::VEIL_PROCESS_INFO => crate::nt::process::process_info(proc, a0, a1, a2, a3),
        sys::VEIL_WINSTA => crate::nt::winsta::call(proc, a0, a1, a2, a3),
        sys::VEIL_SOCKET => crate::nt::socket::call(proc, a0, a1, a2, a3),
        sys::VEIL_CONSOLE => crate::nt::console_calls::call(proc, a0, a1, a2, a3),
        sys::VEIL_GPU3D => crate::nt::gpu3d::call(proc, a0, a1, a2, a3),
        sys::VEIL_SOUND => crate::nt::sound::call(proc, a0, a1, a2, a3),
        sys::VEIL_CRED => crate::security::credentials::call(proc, a0, a1, a2, a3),
        sys::VEIL_D3DKMT => crate::nt::dxgk::kmt::call(proc, a0, a1),
        sys::VEIL_CREATE_THREAD => crate::nt::process::create_thread(proc, a0, a1, a2, a3),
        sys::VEIL_CREATE_PROCESS => crate::nt::process::create_process(proc, a0, a1),
        sys::VEIL_CREATE_PIPE => crate::nt::pipe::create_anonymous(proc, a0, a1, a2),
        sys::NT_QUERY_VOLUME_INFORMATION_FILE => crate::nt::process::query_volume(proc, a0, a1, a2, a3),
        sys::NT_SET_INFORMATION_OBJECT => {
            // ObjectHandleFlagInformation { Inherit: u8, ProtectFromClose: u8 }
            if a1 as u32 != 4 || (a3 as u32) < 2 || !ptr_ok(a2, 2) {
                status::INVALID_PARAMETER
            } else {
                let inherit = unsafe { *(a2 as *const u8) } != 0;
                match u32::try_from(a0) {
                    Ok(h) if proc.handles.lock().set_inheritable(h, inherit) => status::SUCCESS,
                    _ => status::INVALID_HANDLE,
                }
            }
        }
        sys::NT_CREATE_SEMAPHORE => {
            crate::nt::ipc::create_semaphore(proc, a0, a1, a2, a3 as u32 as i32, stack(4).unwrap_or(1) as u32 as i32)
        }
        sys::NT_RELEASE_SEMAPHORE => match object(proc, a0) {
            Some(KernelObjectRef::Semaphore(sem)) => match sem.release(a1 as u32 as i32) {
                Ok(prev) => {
                    if out_ok(a2, 4) {
                        unsafe { (a2 as *mut i32).write_unaligned(prev) };
                    }
                    status::SUCCESS
                }
                // STATUS_SEMAPHORE_LIMIT_EXCEEDED
                Err(_) => 0xC000_0047u32 as i32,
            },
            _ => status::INVALID_HANDLE,
        },
        sys::NT_QUERY_OBJECT => crate::nt::objects::query(proc, a0, a1 as u32, a2, a3 as u32 as usize, stack(4).unwrap_or(0)),
        sys::VEIL_DEBUG_PRINT => {
            let n = (a1 as usize).min(1024);
            // Not from a program holding secret memory (sec.secret): the
            // log ends up in crash reports.
            if ptr_ok(a0, n) && !crate::native::grants::holds_secret(proc.pid) {
                let text = unsafe { core::slice::from_raw_parts(a0 as *const u8, n) };
                crate::serial_println!("[DEBUG {}] {}", proc.pid, alloc::string::String::from_utf8_lossy(text).trim_end());
            }
            status::SUCCESS
        }
        sys::NT_YIELD_EXECUTION => {
            crate::sched::kthread::give_way();
            status::SUCCESS
        }
        sys::VEIL_USER_CREATE_WINDOW => crate::nt::user::create_window(proc, a0, a1),
        sys::VEIL_USER_DESTROY_WINDOW => crate::nt::user::destroy_window(proc.pid as u32, a0),
        sys::VEIL_USER_SHOW_WINDOW => crate::nt::user::show_window(proc.pid as u32, a0, a1),
        sys::VEIL_USER_SET_TEXT => crate::nt::user::set_text(proc.pid as u32, a0, a1),
        sys::VEIL_USER_SET_POS => crate::nt::user::set_pos(proc.pid as u32, a0, a1, a2),
        sys::VEIL_USER_GET_POS => crate::nt::user::get_pos(a0, a1),
        sys::VEIL_USER_PRESENT => crate::nt::user::present(proc.pid as u32, a0, a1, a2, a3),
        sys::VEIL_USER_POST => crate::nt::user::post(proc.pid as u32, a0, a1, a2, a3),
        sys::VEIL_USER_GET_MESSAGE => crate::nt::user::get_message(a0, a1, a2, a3),
        sys::VEIL_USER_TIMER => crate::nt::user::timer(proc.pid as u32, a0, a1, a2),
        sys::VEIL_USER_QUERY => crate::nt::user::query(proc.pid as u32, a0, a1),
        sys::VEIL_USER_SECURE => crate::nt::user::set_secure(proc.pid as u32, a0, a1),
        sys::VEIL_USER_LOOK => crate::nt::user::set_look(proc.pid as u32, a0, a1),
        sys::VEIL_USER_INFO => crate::nt::user::info(a0, a1),
        sys::VEIL_USER_SURFACE => crate::nt::user::set_surface(proc, a0, a1),
        sys::VEIL_USER_OPEN_SURFACE => crate::nt::user::open_surface(proc, a0, a1),
        sys::VEIL_USER_DRAG => crate::nt::user::drag(proc.pid as u32, a0, a1),
        sys::VEIL_USER_LAYER => crate::nt::user::set_layer(proc.pid as u32, a0, a1, a2, a3),
        sys::VEIL_USER_SHAPE => crate::nt::user::set_shape(proc.pid as u32, a0, a1, a2),
        sys::VEIL_USER_MOUSE => crate::nt::user::set_mouse(proc.pid as u32, a0, a1),
        sys::VEIL_USER_WAIT => crate::nt::process::wait_or_message(proc, a0, a1, a2 as u32 != 0, a3 as u32),
        sys::VEIL_USER_RAW => crate::nt::user::set_raw(proc.pid as u32, a0, a1, a2),
        sys::VEIL_USER_CURSOR => crate::nt::user::set_pointer(a0, a1),
        sys::VEIL_USER_AT => crate::nt::user::at(a0 as i32, a1 as i32, a2),
        sys::VEIL_USER_REPLY => crate::nt::user::reply(proc.pid as u32, a0, a1),
        sys::VEIL_USER_SENT => crate::nt::sent::call(proc, a0, a1, a2, a3),
        sys::VEIL_USER_DROP => crate::nt::user::take_drop(proc.pid as u32, a0, a1, a2, a3),
        sys::VEIL_CLIP_PUBLISH => crate::nt::clip::publish(proc.pid as u32, a0, a1, a2, a3),
        sys::VEIL_CLIP_FORMATS => crate::nt::clip::formats(proc.pid as u32, a0, a1, a2, a3),
        sys::VEIL_CLIP_READ => crate::nt::clip::read(proc.pid as u32, a0),
        sys::VEIL_DRAG => crate::nt::clip::drag(proc.pid as u32, a0),
        sys::VEIL_TERMINAL => crate::nt::console::terminal_call(proc, a0, a1, a2, a3),
        sys::VEIL_FILE_PICKER => crate::userland::file_picker::call(proc.pid as u32, a0, a1, a2),
        sys::VEIL_CLIP_SET => crate::nt::user::clip_set(proc.pid as u32, a0, a1),
        sys::VEIL_CLIP_GET => crate::nt::user::clip_get(proc.pid as u32, a0, a1, a2),
        sys::VEIL_REG => crate::nt::registry::call(proc.pid, a0, &|own, write| crate::security::token::may_key(proc, own, write)),
        sys::VEIL_NAME_OBJECT => crate::nt::ipc::name_object(proc, a0, a1, a2, a3),
        sys::VEIL_OPEN_NAMED => crate::nt::ipc::open_named(proc, a0, a1, a2, a3 as u32),
        sys::VEIL_WAIT_ADDRESS => crate::nt::ipc::wait_address(proc, a0, a1, a2, a3),
        sys::VEIL_WAKE_ADDRESS => crate::nt::ipc::wake_address(proc, a0),
        sys::VEIL_PIPE => crate::nt::pipe::call(proc, a0, a1, a2, a3),
        sys::VEIL_MUTEX => crate::nt::ipc::mutex_call(proc, a0, a1, a2),
        sys::VEIL_SYSINFO => crate::nt::ipc::sys_info(a0, a1, a2),
        sys::VEIL_LOAD_DLL => load_dll(proc, a0, a1, a2, a3),
        sys::VEIL_GET_PROC_ADDRESS => get_proc_address(proc, a0, a1, a2),
        _ => status::NOT_IMPLEMENTED,
    };
    ret(s)
}

/// The IO_STATUS_BLOCK a call on a file is given, if it's one that has it.
fn status_block(id: u32, a1: u64, a2: u64, a3: u64) -> Option<u64> {
    match id {
        sys::NT_CREATE_FILE | sys::NT_OPEN_FILE => Some(a3),
        sys::NT_QUERY_INFORMATION_FILE
        | sys::NT_SET_INFORMATION_FILE
        | sys::NT_QUERY_VOLUME_INFORMATION_FILE
        | sys::NT_FLUSH_BUFFERS_FILE
        | sys::NT_UNLOCK_FILE
        | sys::NT_CANCEL_IO_FILE => Some(a1),
        sys::NT_CANCEL_IO_FILE_EX | sys::NT_CANCEL_SYNCHRONOUS_IO_FILE => Some(a2),
        sys::NT_READ_FILE
        | sys::NT_WRITE_FILE
        | sys::NT_QUERY_DIRECTORY_FILE
        | sys::NT_LOCK_FILE
        | sys::NT_NOTIFY_CHANGE_DIRECTORY_FILE
        | sys::NT_FS_CONTROL_FILE
        | sys::NT_DEVICE_IO_CONTROL_FILE => stack(4),
        _ => None,
    }
}

/// NTSTATUS in rax: the 32-bit value, zero-extended.
/// Security Mode (security/mode.rs): the capability a call needs, checked before
/// it runs. Opening files is checked in nt_file::create_file, sockets in
/// nt/socket.rs.
fn permitted(proc: &Arc<Process>, id: u32, a0: u64, a1: u64, a2: u64, a3: u64) -> Result<(), NtStatus> {
    // A sandbox's calls, and what any handle allows (security/token.rs).
    if crate::security::token::confined(proc) {
        crate::security::token::gate(proc, id, a0, a1, a2, a3)?;
    }
    crate::security::token::handle_rights(proc, id, a0, a1, a2)?;
    crate::security::mitigation::call_allowed(proc, id)?;
    if !crate::nt::job::ui_allowed(proc, id, a0, a1) {
        return Err(status::ACCESS_DENIED);
    }
    use crate::security::capability::Capability as C;
    use crate::security::mode::{require, require_on};
    // The process a handle names, when it isn't this one.
    let other = |h: u64| -> Option<u32> {
        if h == CURRENT_PROCESS || h == 0 {
            return None;
        }
        match object(proc, h) {
            Some(KernelObjectRef::Process(p)) if p.pid != proc.pid => Some(p.pid),
            _ => None,
        }
    };
    // W^X in Security Mode (security/mode.rs): the protection asked for.
    let protect = match id {
        sys::NT_ALLOCATE_VIRTUAL_MEMORY => stack(5),
        sys::NT_ALLOCATE_VIRTUAL_MEMORY_EX => stack(4),
        sys::NT_PROTECT_VIRTUAL_MEMORY => Some(a3),
        // (A view's, nt/section.rs asks about: an image's isn't what counts.)
        _ => None,
    };
    if let Some(p) = protect {
        // (Whose memory it is counts, not who asks.)
        let allowed = |target: &Process| -> Result<(), NtStatus> {
            crate::security::mitigation::code_allowed(target, p as u32)?;
            if crate::security::mode::wx_kept_apart(target, p as u32) {
                crate::nt::demand::set_either(target.cr3);
            }
            Ok(())
        };
        match object(proc, a0) {
            Some(KernelObjectRef::Process(target)) => allowed(&target)?,
            _ => allowed(proc)?,
        }
    }
    match id {
        // Whose file it is, these check themselves (nt/file.rs), on the name
        // they then use: read here as well, it could change in between.
        sys::NT_DELETE_FILE => require(proc, C::FsModify, "deleting a file"),
        sys::VEIL_AT_RESTART => require(proc, C::FsModify, "deleting or moving a file at the next start"),
        sys::NT_SET_INFORMATION_FILE => match stack(4).unwrap_or(0) as u32 {
            // Rename or link.
            10 | 11 | 65 | 72 => require(proc, C::FsModify, "renaming or deleting a file"),
            13 | 64 => require(proc, C::FsModify, "renaming or deleting a file"),
            // Times and attributes, allocation, end of file.
            4 | 19 | 20 => require(proc, C::FsWrite, "changing a file"),
            _ => Ok(()),
        },
        sys::VEIL_CREATE_PROCESS => require(proc, C::ProcFork, "starting a program"),
        sys::NT_TERMINATE_PROCESS => match other(a0) {
            Some(pid) => require_on(proc, pid, C::ProcKill, "ending another program"),
            None => Ok(()),
        },
        // A thread another process's id led to (NtOpenThread).
        sys::NT_TERMINATE_THREAD | sys::NT_RESUME_THREAD | sys::NT_SUSPEND_THREAD => match object(proc, a0) {
            Some(KernelObjectRef::Thread(t)) if t.pid != proc.pid => {
                require_on(proc, t.pid, C::ProcKill, "ending, stopping or starting another program's thread")
            }
            _ => Ok(()),
        },
        // What it's doing, and making it do something else.
        sys::NT_GET_CONTEXT_THREAD | sys::NT_SET_CONTEXT_THREAD => match object(proc, a0) {
            Some(KernelObjectRef::Thread(t)) if t.pid != proc.pid => require_on(proc, t.pid, C::ProcTrace, "another program's registers"),
            _ => Ok(()),
        },
        sys::NT_SUSPEND_PROCESS | sys::NT_RESUME_PROCESS => match other(a0) {
            Some(pid) => require_on(proc, pid, C::ProcKill, "stopping another program"),
            None => Ok(()),
        },
        sys::VEIL_PROCESS_INFO if matches!(a0, nt_abi::pinfo::MAPPED_FILE | nt_abi::pinfo::WORKING_SET) => match other(a1) {
            Some(pid) => require_on(proc, pid, C::ProcTrace, "another program's memory"),
            None => Ok(()),
        },
        sys::NT_ALLOCATE_VIRTUAL_MEMORY
        | sys::NT_ALLOCATE_VIRTUAL_MEMORY_EX
        | sys::NT_FREE_VIRTUAL_MEMORY
        | sys::NT_PROTECT_VIRTUAL_MEMORY
        | sys::NT_QUERY_VIRTUAL_MEMORY
        | sys::NT_READ_VIRTUAL_MEMORY
        | sys::NT_WRITE_VIRTUAL_MEMORY
        | sys::NT_UNMAP_VIEW_OF_SECTION
        | sys::NT_UNMAP_VIEW_OF_SECTION_EX => match other(a0) {
            Some(pid) => require_on(proc, pid, C::ProcTrace, "another program's memory"),
            None => Ok(()),
        },
        sys::NT_MAP_VIEW_OF_SECTION | sys::NT_MAP_VIEW_OF_SECTION_EX => match other(a1) {
            Some(pid) => require_on(proc, pid, C::ProcTrace, "another program's memory"),
            None => Ok(()),
        },
        sys::VEIL_USER_CREATE_WINDOW => require(proc, C::GpuSubmit, "opening a window"),
        sys::VEIL_GPU3D if a0 == 0 => require(proc, C::GpuSubmit, "3D drawing"),
        _ => Ok(()),
    }
}

fn ret(s: NtStatus) -> u64 {
    s as u32 as u64
}

/// The kernel's u64 status codes (nt_memory) as NTSTATUS.
fn st(e: u64) -> NtStatus {
    e as u32 as NtStatus
}

/// NtTerminateProcess(ProcessHandle, ExitStatus): this process (all its
/// threads stop) or another one it has a handle to.
fn terminate_process(proc: &Arc<Process>, handle: u64, exit_status: NtStatus) -> NtStatus {
    if handle != CURRENT_PROCESS {
        match object(proc, handle) {
            Some(KernelObjectRef::Process(p)) if p.pid != proc.pid => {
                crate::serial_println!("[NT] pid {} ends pid {} with code {}", proc.pid, p.pid, exit_status);
                crate::nt::process::kill_process(&p, exit_status);
                return status::SUCCESS;
            }
            // A real handle to itself: below, once the reference `object`
            // gave is dropped, as the end doesn't return here to drop it.
            Some(KernelObjectRef::Process(_)) => {}
            Some(_) => return status::OBJECT_TYPE_MISMATCH,
            None => return status::INVALID_HANDLE,
        }
    }
    crate::serial_println!("[NT] pid {} exits with code {}", proc.pid, exit_status);
    crate::nt::process::kill_process(proc, exit_status);
    unsafe { crate::exec::loader::return_from_usermode() }
}

/// The object a handle refers to.
fn object(proc: &Process, handle: u64) -> Option<KernelObjectRef> {
    let h = u32::try_from(handle).ok()?;
    proc.handles.lock().get_ref(h).cloned()
}

/// The access `handle` was given.
fn access_of(proc: &Process, handle: u64) -> u32 {
    u32::try_from(handle).ok().and_then(|h| proc.handles.lock().access(h)).unwrap_or(0)
}

fn with_file(proc: &Process, handle: u64, f: impl FnOnce(&crate::nt::file::FileObject) -> NtStatus) -> NtStatus {
    match object(proc, handle) {
        Some(KernelObjectRef::File(file)) => f(&file),
        Some(_) => status::OBJECT_TYPE_MISMATCH,
        None => status::INVALID_HANDLE,
    }
}

/// NtSetInformationFile: what's asked of the file's I/O (its completion
/// port), then of the pipe or file itself.
fn set_file(proc: &Process, h: u64, iosb: u64, info: u64, length: usize, class: u32) -> NtStatus {
    let Some(obj) = object(proc, h) else { return status::INVALID_HANDLE };
    if let Some(s) = crate::nt::io::file_io(&obj).and_then(|io| io.set_information(proc, info, length, class)) {
        if out_ok(iosb, 16) {
            unsafe { (iosb as *mut IoStatusBlock).write_unaligned(IoStatusBlock { status: s as u32 as u64, information: 0 }) };
        }
        return s;
    }
    match obj {
        KernelObjectRef::File(f) => crate::nt::file::set_information(proc, &f, access_of(proc, h), iosb, info, length, class),
        KernelObjectRef::Pipe(p) if class == nt_abi::file::PIPE_INFORMATION => crate::nt::pipe::set_modes(&p, iosb, info, length),
        KernelObjectRef::Pipe(_) => status::INVALID_PARAMETER,
        _ => status::OBJECT_TYPE_MISMATCH,
    }
}

/// NtFsControlFile(file, event, apc, apc_context, iosb*, code, in*,
/// in_length, out*, out_length).
fn fs_control(proc: &Process, h: u64, event: u64, apc: u64, context: u64) -> NtStatus {
    let (Some(iosb), Some(code), Some(input), Some(in_len), Some(output), Some(out_len)) =
        (stack(4), stack(5), stack(6), stack(7), stack(8), stack(9))
    else {
        return status::ACCESS_VIOLATION;
    };
    if apc != 0 {
        return status::NOT_IMPLEMENTED;
    }
    let who = crate::nt::pipe::Caller { iosb, event, context };
    crate::nt::pipe::control(proc, h, who, code as u32, (input, in_len as u32 as usize), (output, out_len as u32 as usize))
}

/// NtReadFile / NtWriteFile(FileHandle, Event, ApcRoutine, ApcContext,
/// IoStatusBlock, Buffer, Length, ByteOffset, Key). Only a pipe's can wait
/// (nt/pipe.rs); everything else is done when this returns, and the event and
/// the file's completion port are told so. Completion routines aren't run.
fn io(proc: &Process, handle: u64, event: u64, apc: u64, context: u64, writing: bool) -> NtStatus {
    // Stack arguments first: the per-CPU user RSP they're read through is
    // another thread's once this one waits.
    let Some(iosb) = stack(4) else { return status::ACCESS_VIOLATION };
    if apc != 0 {
        return status::NOT_IMPLEMENTED;
    }
    let obj = match object(proc, handle) {
        Some(o) => o,
        None => return status::INVALID_HANDLE,
    };
    if event == 0 && context == 0 || matches!(obj, KernelObjectRef::Pipe(_)) {
        return io_on(proc, obj, handle, crate::nt::pipe::Caller { iosb, event, context }, writing);
    }
    let file = crate::nt::io::file_io(&obj);
    let event = match crate::nt::io::begin_event(proc, event) {
        Ok(e) => e,
        Err(s) => return s,
    };
    let s = io_on(proc, obj, handle, crate::nt::pipe::Caller { iosb, event: 0, context: 0 }, writing);
    let n = if ptr_ok(iosb, 16) { unsafe { (iosb as *const IoStatusBlock).read_unaligned().information } } else { 0 };
    match file {
        Some(f) => f.ended_now(event.as_deref(), context, s, n),
        None => {
            if let Some(e) = event {
                e.set();
            }
        }
    }
    s
}

fn io_on(proc: &Process, obj: KernelObjectRef, handle: u64, who: crate::nt::pipe::Caller, writing: bool) -> NtStatus {
    // Stack arguments first: the per-CPU user RSP they're read through is
    // another thread's once this one waits.
    let iosb = who.iosb;
    let (Some(buffer), Some(length)) = (stack(5), stack(6)) else { return status::ACCESS_VIOLATION };
    let offset = stack(7).unwrap_or(0);
    let length = length as u32 as usize;
    if !(if writing { ptr_ok(buffer, length) } else { out_ok(buffer, length) }) || !out_ok(iosb, core::mem::size_of::<IoStatusBlock>()) {
        return status::ACCESS_VIOLATION;
    }
    if writing && proc.trace_syscalls.load(core::sync::atomic::Ordering::Relaxed) {
        let at = if ptr_ok(offset, 8) { unsafe { (offset as *const i64).read_unaligned() } } else { -99 };
        let n = length.min(40);
        // Secret memory (sec.secret) stays out of the trace.
        let text: alloc::string::String = if proc.vad.lock().is_secret(buffer, n as u64) {
            alloc::string::String::from("(secret memory)")
        } else {
            unsafe { core::slice::from_raw_parts(buffer as *const u8, n) }
                .iter().map(|&b| if (0x20..0x7F).contains(&b) { b as char } else { '.' }).collect()
        };
        crate::serial_println!("[IO] pid {}: write {:#x} {} bytes at {} {:?}", proc.pid, handle, length, at, text);
    }
    let access = access_of(proc, handle);
    match obj {
        KernelObjectRef::File(f) if writing => crate::nt::file::write(&f, access, iosb, buffer, length, offset),
        KernelObjectRef::File(f) => crate::nt::file::read(&f, access, iosb, buffer, length, offset),
        KernelObjectRef::Null => {
            let (s, n) = if writing { (status::SUCCESS, length) } else { (status::END_OF_FILE, 0) };
            unsafe { (iosb as *mut IoStatusBlock).write_unaligned(IoStatusBlock { status: s as u32 as u64, information: n as u64 }) };
            s
        }
        // (A pipe opened the other way answers for itself.)
        KernelObjectRef::Pipe(end) if access & if writing { nt_abi::file::WRITE_DATA } else { nt_abi::file::READ_DATA } == 0
            && if writing { end.writable } else { end.readable } => status::ACCESS_DENIED,
        KernelObjectRef::Pipe(end) => crate::nt::pipe::read_write(proc, end, who, buffer, length, writing),
        KernelObjectRef::ConsoleBuffer(b) if writing => {
            let data = unsafe { core::slice::from_raw_parts(buffer as *const u8, length) }.to_vec();
            b.write_utf8(&data);
            unsafe { (iosb as *mut IoStatusBlock).write_unaligned(IoStatusBlock { status: 0, information: length as u64 }) };
            status::SUCCESS
        }
        KernelObjectRef::ConsoleBuffer(_) => 0xC000_0010u32 as NtStatus, // STATUS_INVALID_DEVICE_REQUEST
        KernelObjectRef::Console(console) if writing => {
            let data = unsafe { core::slice::from_raw_parts(buffer as *const u8, length) }.to_vec();
            console.write(&data);
            unsafe { (iosb as *mut IoStatusBlock).write_unaligned(IoStatusBlock { status: 0, information: length as u64 }) };
            status::SUCCESS
        }
        KernelObjectRef::Console(console) => {
            if length == 0 {
                return status::SUCCESS;
            }
            // Text as the input mode gives it (a line, or what's typed), as
            // UTF-8: at most a third as many units as bytes, so it fits.
            let units = loop {
                if let Some(text) = console.read_text((length / 3).max(1)) {
                    break text;
                }
                if !console.is_live() {
                    return status::END_OF_FILE;
                }
                if crate::sched::kthread::kill_pending() {
                    return crate::nt::process::STOPPED;
                }
                wait_a_little();
            };
            let data = alloc::string::String::from_utf16_lossy(&units);
            let n = data.len().min(length);
            unsafe {
                core::ptr::copy_nonoverlapping(data.as_ptr(), buffer as *mut u8, n);
                (iosb as *mut IoStatusBlock).write_unaligned(IoStatusBlock { status: 0, information: n as u64 });
            }
            status::SUCCESS
        }
        _ => status::OBJECT_TYPE_MISMATCH,
    }
}

/// A timeout argument (LARGE_INTEGER*, 100 ns units: negative = relative,
/// positive = absolute system time) as a TICKS deadline; None = forever.
pub fn deadline(timeout: u64) -> Option<u64> {
    if timeout == 0 || !ptr_ok(timeout, 8) {
        return None;
    }
    let t = unsafe { core::ptr::read_unaligned(timeout as *const i64) };
    let now = crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed);
    Some(if t < 0 { now + (t.unsigned_abs() / 10_000) } else { now }) // absolute times: not used yet
}

/// NtDelayExecution(Alertable, DelayInterval*).
fn delay_execution(interval: u64) -> NtStatus {
    let Some(until) = deadline(interval) else { return status::ACCESS_VIOLATION };
    if until <= crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed) {
        // Sleep(0): give up the rest of the slice.
        crate::sched::kthread::give_way();
        return status::SUCCESS;
    }
    if let Err(crate::sched::futex::Waited::Stopped) = crate::sched::futex::wait_any(&[], || None::<()>, Some(until)) {
        return crate::nt::process::STOPPED;
    }
    status::SUCCESS
}

/// Inside a syscall (interrupts off, no locks held): let other threads run,
/// or sleep until the next interrupt if there are none.
/// Says so in the log when a blocking call has gone on a long time, with what
/// it's waiting for and the program's likely return addresses. Made before
/// waiting: the user stack pointer it reads belongs to another thread after.
pub struct WaitNote {
    what: &'static str,
    rsp: u64,
    next_ms: u64,
    every_ms: u64,
}

impl WaitNote {
    pub fn new(what: &'static str) -> Self {
        Self { what, rsp: crate::arch::smp::current_syscall_user_rsp(), next_ms: crate::arch::time::now_ms() + 15_000, every_ms: 30_000 }
    }

    /// How long (in TICKS) to sleep at most: until the deadline, or the next note.
    pub fn until(&self, deadline: Option<u64>) -> u64 {
        let now = crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed);
        let note = now + self.next_ms.saturating_sub(crate::arch::time::now_ms()).max(1);
        deadline.map_or(note, |d| d.min(note))
    }

    pub fn tick(&mut self) {
        let now = crate::arch::time::now_ms();
        if now < self.next_ms {
            return;
        }
        self.next_ms = now + self.every_ms;
        self.every_ms = self.every_ms.saturating_mul(2);
        let mut trail = alloc::string::String::new();
        for i in 0..256 {
            let at = self.rsp + i * 8;
            if !crate::mm::memory::user_ptr_ok(at, 8) {
                break;
            }
            let v = unsafe { (at as *const u64).read_unaligned() };
            if (0x1_4000_0000..0x1_5000_0000).contains(&v) || (0x2_0000_0000..0x3_0000_0000).contains(&v) {
                trail.push_str(&alloc::format!(" {:#x}", v));
            }
        }
        crate::serial_println!("[WAIT] pid {} still in {}:{}", crate::sched::kthread::current_pid(), self.what, trail);
    }
}

pub fn wait_a_little() {
    // Another thread with work runs, or a polling one that hasn't looked
    // since the CPU last woke (kthread::idle_yield); with none, the CPU halts.
    if !crate::sched::kthread::idle_yield() {
        // A timer interrupt in ring 0 never switches threads, so this only
        // pauses until it (or a keystroke) arrives. The pause is idle time,
        // not the waiting program's (the Task Manager's CPU).
        let t0 = unsafe { core::arch::x86_64::_rdtsc() };
        x86_64::instructions::interrupts::enable_and_hlt();
        crate::sched::kthread::woke();
        x86_64::instructions::interrupts::disable();
        crate::sched::kthread::halted(unsafe { core::arch::x86_64::_rdtsc() }.wrapping_sub(t0));
    }
}

/// NtClose(Handle). Closing a file's last handle writes it back.
fn close(proc: &Process, handle: u64) -> NtStatus {
    if crate::nt::registry::is_key_handle(handle) {
        return if crate::nt::registry::close_handle(proc.pid, handle) { status::SUCCESS } else { status::INVALID_HANDLE };
    }
    match u32::try_from(handle) {
        Ok(h) if proc.close_handle(h) => status::SUCCESS,
        _ => status::INVALID_HANDLE,
    }
}

// -----| virtual memory |-----

fn read_u64(p: u64) -> Option<u64> {
    ptr_ok(p, 8).then(|| unsafe { core::ptr::read_unaligned(p as *const u64) })
}

fn write_u64(p: u64, v: u64) {
    if out_ok(p, 8) {
        unsafe { core::ptr::write_unaligned(p as *mut u64, v) };
    }
}

/// The process a memory call is about: this one, or another by handle
/// (Cygwin's fork prepares its child's memory). Its work runs with that
/// process's address space loaded; the caller's own pointers are read and
/// written outside it.
fn vm_target(proc: &Arc<Process>, h: u64) -> Option<Arc<Process>> {
    match crate::nt::process::object_or_self(proc, h)? {
        KernelObjectRef::Process(p) => Some(p),
        _ => None,
    }
}

/// NtAllocateVirtualMemory(ProcessHandle, BaseAddress*, ZeroBits,
/// RegionSize*, AllocationType, Protect).
fn allocate_vm(proc: &Arc<Process>, h: u64, base_ptr: u64, size_ptr: u64) -> NtStatus {
    let Some(target) = vm_target(proc, h) else { return status::INVALID_HANDLE };
    let (Some(alloc_type), Some(protect)) = (stack(4), stack(5)) else { return status::ACCESS_VIOLATION };
    let (Some(base), Some(size)) = (read_u64(base_ptr), read_u64(size_ptr)) else { return status::ACCESS_VIOLATION };
    if !out_ok(base_ptr, 8) || !out_ok(size_ptr, 8) {
        return status::ACCESS_VIOLATION;
    }
    // Placeholders are for the call with extended parameters.
    if alloc_type as u32 & (MEM_RESERVE_PLACEHOLDER | MEM_REPLACE_PLACEHOLDER) != 0 {
        return status::INVALID_PARAMETER;
    }
    let r = target.in_memory(|| target.vad.lock().allocate(base, size as usize, alloc_type as u32, protect as u32)).unwrap_or(Err(status::PROCESS_IS_TERMINATING as u32 as u64));
    if proc.trace_syscalls.load(core::sync::atomic::Ordering::Relaxed) {
        crate::serial_println!("[VM] pid {}: alloc {:#x}+{:#x} type {:#x} protect {:#x} -> {:x?}", target.pid, base, size, alloc_type, protect, r);
    }
    match r {
        Ok((addr, size)) => {
            write_u64(base_ptr, addr);
            write_u64(size_ptr, size);
            status::SUCCESS
        }
        Err(e) => st(e),
    }
}

/// Where memory may go (MEM_ADDRESS_REQUIREMENTS): the lowest and highest
/// address and the alignment, each 0 for no matter.
pub type Requirements = (u64, u64, u64);

/// MEM_EXTENDED_PARAMETERs, as (type, pointer or value).
pub fn extended_parameters(params: u64, count: u32) -> Result<Vec<(u64, u64)>, NtStatus> {
    let count = count as usize;
    if count > 16 || (count != 0 && !ptr_ok(params, count * 16)) {
        return Err(status::INVALID_PARAMETER);
    }
    let all = unsafe { crate::arch::usercopy::list::<[u64; 2]>(params, count) };
    Ok(all.into_iter().map(|[kind, value]| (kind & 0xFF, value)).collect())
}

pub fn read_requirements(at: u64) -> Result<Requirements, NtStatus> {
    if !ptr_ok(at, 24) {
        return Err(status::ACCESS_VIOLATION);
    }
    let [low, high, align] = unsafe { core::ptr::read_unaligned(at as *const [u64; 3]) };
    Ok((low, high, align))
}

/// NtAllocateVirtualMemoryEx(process, base*, size*, type, protect, params*,
/// count): MemExtendedParameterAddressRequirements says where (the lowest
/// and highest address, and the alignment); other parameters aren't kept.
fn allocate_vm_ex(proc: &Arc<Process>, h: u64, base_ptr: u64, size_ptr: u64, alloc_type: u64) -> NtStatus {
    const MEM_TOP_DOWN: u32 = 0x10_0000;
    const REQUIREMENTS: u64 = 1;
    let Some(target) = vm_target(proc, h) else { return status::INVALID_HANDLE };
    let (Some(protect), Some(params), Some(count)) = (stack(4), stack(5), stack(6)) else { return status::ACCESS_VIOLATION };
    let (protect, alloc_type, count) = (protect as u32, alloc_type as u32, count as u32);
    let (Some(mut base), Some(size)) = (read_u64(base_ptr), read_u64(size_ptr)) else { return status::ACCESS_VIOLATION };
    if !out_ok(base_ptr, 8) || !out_ok(size_ptr, 8) {
        return status::ACCESS_VIOLATION;
    }
    let list = match extended_parameters(params, count) {
        Ok(l) => l,
        Err(s) => return s,
    };
    let mut wanted = None;
    for (kind, value) in list {
        if kind == REQUIREMENTS {
            wanted = match read_requirements(value) {
                Ok(r) => Some(r),
                Err(s) => return s,
            };
        }
    }
    let r = target.in_memory(|| {
        let mut vad = target.vad.lock();
        if let (0, Some((low, high, align))) = (base, wanted) {
            match vad.find_free_within(low, high, align, size as usize, alloc_type & MEM_TOP_DOWN != 0) {
                Some(at) => base = at,
                None => return Err(status::NO_MEMORY as u32 as u64),
            }
        }
        vad.allocate(base, size as usize, alloc_type, protect)
    })
    .unwrap_or(Err(status::PROCESS_IS_TERMINATING as u32 as u64));
    if proc.trace_syscalls.load(core::sync::atomic::Ordering::Relaxed) {
        crate::serial_println!("[VM] pid {}: alloc-ex {:#x}+{:#x} type {:#x} protect {:#x} wanted {:x?} -> {:x?}", target.pid, base, size, alloc_type, protect, wanted, r);
    }
    match r {
        Ok((addr, size)) => {
            write_u64(base_ptr, addr);
            write_u64(size_ptr, size);
            status::SUCCESS
        }
        Err(e) => st(e),
    }
}

/// NtFreeVirtualMemory(ProcessHandle, BaseAddress*, RegionSize*, FreeType).
fn free_vm(proc: &Arc<Process>, h: u64, base_ptr: u64, size_ptr: u64, free_type: u64) -> NtStatus {
    let Some(target) = vm_target(proc, h) else { return status::INVALID_HANDLE };
    let (Some(base), Some(size)) = (read_u64(base_ptr), read_u64(size_ptr)) else { return status::ACCESS_VIOLATION };
    if !out_ok(base_ptr, 8) || !out_ok(size_ptr, 8) {
        return status::ACCESS_VIOLATION;
    }
    let r = target.in_memory(|| target.vad.lock().free(base, size as usize, free_type as u32)).unwrap_or(Err(status::PROCESS_IS_TERMINATING as u32 as u64));
    if proc.trace_syscalls.load(core::sync::atomic::Ordering::Relaxed) {
        crate::serial_println!("[VM] pid {}: free {:#x}+{:#x} type {:#x} -> {:x?}", target.pid, base, size, free_type, r.as_ref().map(|_| ()));
    }
    match r {
        Ok((base, size)) => {
            write_u64(base_ptr, base);
            write_u64(size_ptr, size);
            status::SUCCESS
        }
        Err(e) => st(e),
    }
}

/// For a traced process: the object name an OBJECT_ATTRIBUTES gives, and what came of it.
fn trace_name(proc: &Process, what: &str, oa: u64, r: NtStatus) {
    if proc.trace_syscalls.load(core::sync::atomic::Ordering::Relaxed) {
        let name = crate::nt::file::read_object_name(oa).unwrap_or_default();
        crate::serial_println!("[FILE] pid {}: {} {:?} -> {:#x}", proc.pid, what, name, r as u32);
    }
}

/// NtProtectVirtualMemory(ProcessHandle, BaseAddress*, RegionSize*,
/// NewProtect, OldProtect*).
fn protect_vm(proc: &Arc<Process>, h: u64, base_ptr: u64, size_ptr: u64, new: u64) -> NtStatus {
    let Some(target) = vm_target(proc, h) else { return status::INVALID_HANDLE };
    let old_ptr = stack(4).unwrap_or(0);
    let (Some(base), Some(size)) = (read_u64(base_ptr), read_u64(size_ptr)) else { return status::ACCESS_VIOLATION };
    if !out_ok(base_ptr, 8) || !out_ok(size_ptr, 8) {
        return status::ACCESS_VIOLATION;
    }
    let r = target.in_memory(|| {
        // Pages not read from their file yet would lose the new protection.
        if target.vad.lock().is_mapped_range(base, size as usize) {
            crate::nt::demand::fault_range(base, size.saturating_add(base & 0xFFF));
        }
        target.vad.lock().protect(base, size as usize, new as u32)
    })
    .unwrap_or(Err(status::PROCESS_IS_TERMINATING as u32 as u64));
    if proc.trace_syscalls.load(core::sync::atomic::Ordering::Relaxed) {
        crate::serial_println!("[VM] pid {}: protect {:#x}+{:#x} to {:#x} -> {:x?}", target.pid, base, size, new, r.as_ref().map(|(old, _, _)| *old));
    }
    match r {
        Ok((old, base, size)) => {
            write_u64(base_ptr, base);
            write_u64(size_ptr, size);
            if out_ok(old_ptr, 4) {
                unsafe { (old_ptr as *mut u32).write_unaligned(old) };
            }
            status::SUCCESS
        }
        Err(e) => st(e),
    }
}

/// MemorySectionName (MemoryMappedFilenameInformation): the NT path of the
/// file whose view or image is at `addr`, as a UNICODE_STRING and its text.
fn mapped_file_name(target: &Process, addr: u64, out: u64, length: usize, ret_len: u64) -> NtStatus {
    const STATUS_BUFFER_OVERFLOW: NtStatus = 0x8000_0005u32 as NtStatus;
    const STATUS_INFO_LENGTH_MISMATCH: NtStatus = 0xC000_0004u32 as NtStatus;
    const STATUS_INVALID_ADDRESS: NtStatus = 0xC000_0141u32 as NtStatus;
    const HEADER: usize = 16;
    let Some(path) = target.in_memory(|| crate::nt::demand::mapped_file(addr)).flatten() else { return STATUS_INVALID_ADDRESS };
    let name: Vec<u16> = alloc::format!("\\Device\\HarddiskVolume0{}", path.replace('/', "\\")).encode_utf16().chain([0]).collect();
    let needed = HEADER + name.len() * 2;
    write_u64(ret_len, needed as u64);
    if length < needed {
        return if length < HEADER { STATUS_INFO_LENGTH_MISMATCH } else { STATUS_BUFFER_OVERFLOW };
    }
    if !out_ok(out, needed) {
        return status::ACCESS_VIOLATION;
    }
    let text = out + HEADER as u64;
    unsafe {
        (out as *mut u64).write_unaligned((name.len() as u64 * 2 - 2) | (name.len() as u64 * 2) << 16);
        ((out + 8) as *mut u64).write_unaligned(text);
        crate::arch::usercopy::put_list(text, &name);
    }
    status::SUCCESS
}

/// NtQueryVirtualMemory(ProcessHandle, BaseAddress, MemoryInformationClass,
/// MemoryInformation*, Length, ReturnLength*): MemoryBasicInformation, and
/// the file that's mapped there.
fn query_vm(proc: &Arc<Process>, h: u64, addr: u64, class: u64, out: u64) -> NtStatus {
    let Some(target) = vm_target(proc, h) else { return status::INVALID_HANDLE };
    let (length, ret_len) = (stack(4).unwrap_or(0) as usize, stack(5).unwrap_or(0));
    match class {
        0 => {}
        2 => return mapped_file_name(&target, addr, out, length, ret_len),
        _ => return status::INVALID_INFO_CLASS,
    }
    if length < 48 {
        return status::BUFFER_TOO_SMALL;
    }
    if !out_ok(out, 48) {
        return status::ACCESS_VIOLATION;
    }
    let Some(found) = target.in_memory(|| target.vad.lock().virtual_query(addr)) else { return status::PROCESS_IS_TERMINATING };
    let Some(m) = found else {
        return status::INVALID_PARAMETER;
    };
    unsafe {
        let p = out as *mut u8;
        core::ptr::write_bytes(p, 0, 48);
        core::ptr::write_unaligned(p as *mut u64, m.base_address);
        core::ptr::write_unaligned(p.add(8) as *mut u64, m.allocation_base);
        core::ptr::write_unaligned(p.add(16) as *mut u32, m.allocation_protect);
        core::ptr::write_unaligned(p.add(24) as *mut u64, m.region_size as u64);
        core::ptr::write_unaligned(p.add(32) as *mut u32, m.state);
        core::ptr::write_unaligned(p.add(36) as *mut u32, m.protect);
        core::ptr::write_unaligned(p.add(40) as *mut u32, m.region_type);
    }
    write_u64(ret_len, 48);
    status::SUCCESS
}

// -----| events and waits |-----

/// NtCreateEvent(EventHandle*, DesiredAccess, ObjectAttributes*, EventType
/// (0 = manual reset, 1 = auto reset), InitialState). Names are ignored.
/// NtSetEvent / NtResetEvent(EventHandle, PreviousState*).
fn set_event(proc: &Process, h: u64, prev: u64, set: bool) -> NtStatus {
    let Some(KernelObjectRef::Event(ev)) = object(proc, h) else { return status::INVALID_HANDLE };
    let was = ev.is_signaled();
    if set { ev.set() } else { ev.reset() }
    if out_ok(prev, 4) {
        unsafe { (prev as *mut i32).write_unaligned(was as i32) };
    }
    status::SUCCESS
}

// -----| run-time loading |-----

/// Run `f`, which loads into `proc`, the caller's process, with turns for
/// others. The caller holds its linker, and no spinlock.
fn with_mem<R>(proc: &Process, f: impl FnOnce(&mut crate::exec::modules::Mem<x86_64::structures::paging::OffsetPageTable<'static>, crate::mm::memory::GlobalFrameAllocator>) -> R) -> R {
    let mut mapper = unsafe { crate::mm::memory::get_mapper() };
    let mut fa = crate::mm::memory::GlobalFrameAllocator;
    // On the process's list afterwards, which is a spinlock's.
    let mut pages = alloc::vec::Vec::new();
    let r = crate::sched::kthread::taking_turns(|| f(&mut crate::exec::modules::Mem { mapper: &mut mapper, fa: &mut fa, pages: &mut pages, vad: Some(&proc.vad) }));
    proc.mapped_pages.lock().append(&mut pages);
    r
}

/// VEIL_LOAD_DLL(name*, name_chars, base_out*, inits*, inits_capacity, count_out*,
/// dirs, image section or 0).
fn load_dll(proc: &Process, name: u64, chars: u64, base_out: u64, inits: u64) -> NtStatus {
    let (Some(capacity), Some(count_out), Some(dirs), Some(section)) = (stack(4), stack(5), stack(6), stack(7)) else { return status::ACCESS_VIOLATION };
    let chars = chars as usize;
    if chars == 0 || chars > 520 || !ptr_ok(name, chars * 2) || !out_ok(base_out, 8) || !out_ok(count_out, 4) {
        return status::ACCESS_VIOLATION;
    }
    let units = unsafe { crate::arch::usercopy::list::<u16>(name, chars) };
    let name: alloc::string::String = char::decode_utf16(units).map(|c| c.unwrap_or('?')).collect();
    let image = match section {
        0 => None,
        h => match crate::nt::section::image_of(proc, h) {
            Ok(f) => Some(f),
            Err(s) => return s,
        },
    };
    let mut linker = proc.linker.lock();
    let Some(linker) = linker.as_mut() else { return status::DLL_NOT_FOUND };
    // A large DLL, and those it needs, take a while: others have their turns
    // meanwhile. Only the linker is locked, which is made for that.
    let loaded = with_mem(proc, |mem| linker.load_at_runtime(mem, &name, dirs as u32, image));
    let (base, calls) = match loaded {
        Ok(r) => r,
        Err(s) => {
            crate::trace_println!("[MODULES] pid {}: LoadLibrary({}) failed: {:#x}", proc.pid, name, s as u32);
            return s;
        }
    };
    let n = calls.len().min(capacity as usize);
    if n > 0 && !out_ok(inits, n * core::mem::size_of::<nt_abi::InitCall>()) {
        return status::ACCESS_VIOLATION;
    }
    for (i, (routine, module)) in calls.iter().take(n).enumerate() {
        unsafe { (inits as *mut nt_abi::InitCall).add(i).write_unaligned(nt_abi::InitCall { routine: *routine, module: *module }) };
    }
    unsafe {
        (base_out as *mut u64).write_unaligned(base);
        (count_out as *mut u32).write_unaligned(n as u32);
    }
    // VirtualAlloc must not hand out what was just mapped.
    let mut vad = proc.vad.lock();
    for (b, s) in linker.regions() {
        if vad.is_free(b, s) {
            vad.record_image(b, s);
        }
    }
    status::SUCCESS
}

/// VEIL_GET_PROC_ADDRESS(module_base, name* or ordinal, address_out*).
fn get_proc_address(proc: &Process, base: u64, name: u64, out: u64) -> NtStatus {
    if !out_ok(out, 8) {
        return status::ACCESS_VIOLATION;
    }
    let symbol = if name < 0x10000 {
        None
    } else {
        match crate::mm::memory::user_cstr_len(name, 256) {
            Some(n) => Some(alloc::string::String::from_utf8_lossy(unsafe { crate::arch::usercopy::bytes(name, n) }).into_owned()),
            None => return status::ACCESS_VIOLATION,
        }
    };
    let mut linker = proc.linker.lock();
    let Some(linker) = linker.as_mut() else { return status::PROCEDURE_NOT_FOUND };
    // (Following a forwarder can load a DLL.)
    match with_mem(proc, |mem| linker.proc_address(mem, base, symbol.as_deref(), name as u16)) {
        Some(addr) => {
            if proc.trace_syscalls.load(core::sync::atomic::Ordering::Relaxed) {
                crate::trace_println!("[MODULES] pid {}: GetProcAddress({:#x}, {}) = {:#x}", proc.pid, base, symbol.as_deref().unwrap_or("#"), addr);
            }
            unsafe { (out as *mut u64).write_unaligned(addr) };
            status::SUCCESS
        }
        None => {
            // Rare, and the name is what's needed to add it.
            crate::trace_println!(
                "[MODULES] pid {}: GetProcAddress({}, {}) not found",
                proc.pid, linker.module_at(base).map_or(alloc::format!("{:#x}", base), |m| alloc::string::String::from(m.0)), symbol.as_deref().map_or(alloc::format!("#{}", name), |s| alloc::string::String::from(s))
            );
            status::PROCEDURE_NOT_FOUND
        }
    }
}
