// What a process is to the kernel: whose system calls it makes, and what
// answers them.

// -----| subsystem personalities |-----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubsystemType {
    VeilosNative,
    WindowsNT,
    LegacyDOS,
}

pub trait Subsystem: Send + Sync {
    fn get_type(&self) -> SubsystemType;
    fn handle_syscall(&self, id: u64, arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> u64;
    /// Optional: called on every scheduler tick to allow the subsystem to perform background work.
    fn tick(&self) -> Option<&'static str> { None }
    /// The process is being torn down (loader::on_process_exit): release
    /// what the subsystem holds for it (a native app's open files).
    fn on_exit(&self, _proc: &crate::sched::process::Process) {}
    /// A process nobody sees (a mesh kernel run for another node,
    /// net/mesh_kernel.rs): its end doesn't move the keyboard focus.
    fn is_background(&self) -> bool { false }
    /// Its native side: a native app's own subsystem, or a Windows
    /// program's bridge (NATIVE_ABI_DESIGN.md §8). What takes part in a mode
    /// switch (native::mode) and has a manifest's profiles.
    fn veil(&self) -> Option<&crate::native::VeilSubsystem> { None }
}

// -----| kernel / nul subsystem |-----

pub struct NoopSubsystem;

impl Subsystem for NoopSubsystem {
    fn get_type(&self) -> SubsystemType { SubsystemType::VeilosNative }

    fn handle_syscall(&self, _id: u64, _arg0: u64, _arg1: u64, _arg2: u64, _arg3: u64) -> u64 {
        0u64
    }
}


// -----| native veilos subsystem |-----
//
// Native apps (NATIVE_ABI_DESIGN.md) run with native::VeilSubsystem.

// -----| windows nt subsystem |-----

/// A Windows program. With a `.veil` manifest (veilpack pack --windows) it
/// also has `bridge`: the native calls it may make (NATIVE_ABI_DESIGN.md §8),
/// checked against its manifest as a native app's are.
pub struct WindowsSubsystem {
    bridge: Option<crate::native::VeilSubsystem>,
}

impl WindowsSubsystem {
    /// A Windows program without a manifest: no native calls.
    pub const fn new() -> Self {
        Self { bridge: None }
    }

    /// A Windows program whose manifest says it is `app`.
    pub fn with_bridge(app: crate::native::App, placed: Option<crate::native::hw::Placed>) -> Self {
        Self { bridge: Some(crate::native::VeilSubsystem::new_bridge(app, placed)) }
    }
}

/// A native call from a Windows program without a manifest: refused
/// (VEIL_DENIED) and logged under the program's file name.
fn native_call_without_manifest(id: u64) -> u64 {
    // The PROCESSOR guard ends with this statement: nothing below runs
    // under it.
    let Some(proc) = crate::sched::process::PROCESSOR.lock().get_active() else {
        return veil_abi::status::DENIED as u64;
    };
    let program = proc.linker.lock().as_ref().and_then(|l| l.exe_name()).unwrap_or_else(|| proc.name.clone());
    crate::native::log::refused_no_manifest(&proc, &program, id);
    veil_abi::status::DENIED as u64
}

/// A program called an import nothing provides. Windows wouldn't have
/// started it ("entry point not found"); VEILOS starts it, in case it never
/// makes the call, and ends it with that status if it does, saying which
/// function on its console, on the desktop and in the log. Answering 0
/// instead was quiet and sometimes wrong: git saved a corrupt index on
/// htons's 0, curl believed a CNG 0 meant success. VEILOS_MISSING_CALLS=zero
/// in a program's environment brings that back, for trying new programs.
fn missing_call(id: u64) -> u64 {
    const STATUS_ENTRYPOINT_NOT_FOUND: i32 = 0xC000_0139u32 as i32;
    // Borrowed: this may end the process and not return (nt::syscalls).
    let Some(proc) = crate::sched::process::syscall_process() else { return 0 };
    if proc.missing_calls_return_zero.load(core::sync::atomic::Ordering::Relaxed) {
        if let Some(name) = crate::exec::modules::unresolved_call(id) {
            crate::serial_println!("[WIN32] called unresolved import {} (returns 0: VEILOS_MISSING_CALLS=zero)", name);
        }
        return 0;
    }
    let name = crate::exec::modules::unresolved_name(id).unwrap_or_else(|| alloc::string::String::from("an unknown function"));
    let program = proc.linker.lock().as_ref().and_then(|l| l.exe_name()).unwrap_or_else(|| proc.name.clone());
    crate::serial_println!("[WIN32] pid {} ({}) called {}, which VEILOS doesn't have: ending it", proc.pid, program, name);
    if let Some(console) = &proc.console {
        let text = alloc::format!(
            "\r\nVEILOS: this program called {}, which isn't implemented yet, so it was stopped.\r\n(Set VEILOS_MISSING_CALLS=zero to let missing calls return 0 instead.)\r\n",
            name
        );
        console.write(text.as_bytes());
    }
    crate::gui::desktop::notify(
        crate::gui::desktop::NotifCategory::Error,
        &alloc::format!("{} stopped", program),
        &alloc::format!("It called {}, which VEILOS doesn't have yet.", name),
    );
    crate::serial_println!("[NT] pid {} exits with code {}", proc.pid, STATUS_ENTRYPOINT_NOT_FOUND);
    crate::nt::process::kill_process(proc, STATUS_ENTRYPOINT_NOT_FOUND);
    drop((name, program)); // the jump runs no Drop
    unsafe { crate::exec::loader::return_from_usermode() }
}

impl Subsystem for WindowsSubsystem {
    fn get_type(&self) -> SubsystemType { SubsystemType::WindowsNT }

    fn handle_syscall(&self, id: u64, arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> u64 {

        // A sandbox has only ntdll's calls (security/token.rs, `gate`), and
        // the one that ends it for calling a function nothing provides.
        let missing = (crate::exec::modules::UNRESOLVED_SYSCALL_BASE..crate::exec::modules::UNRESOLVED_SYSCALL_BASE + 0x0100_0000).contains(&id);
        if !missing && !crate::nt::syscalls::handles(id) {
            if let Some(p) = crate::sched::process::syscall_process().filter(|p| crate::security::token::confined(p)) {
                crate::security::token::refused(p, &alloc::format!("system call {:#x}", id));
                return nt_abi::status::ACCESS_DENIED as u32 as u64;
            }
        }

        // ---- The native calls (veil.dll), through the bridge ----
        if veil_abi::is_veil_call(id) {
            return match &self.bridge {
                Some(b) => b.handle_syscall(id, arg0, arg1, arg2, arg3),
                None => native_call_without_manifest(id),
            };
        }

        // ---- NT system services for VEILOS's ntdll.dll ----
        if crate::nt::syscalls::handles(id) {
            return crate::nt::syscalls::dispatch(id, arg0, arg1, arg2, arg3);
        }

        // ---- An import nothing provides (modules.rs stub) ----
        if (crate::exec::modules::UNRESOLVED_SYSCALL_BASE..crate::exec::modules::UNRESOLVED_SYSCALL_BASE + 0x0100_0000).contains(&id) {
            return missing_call(id);
        }

        // Nothing else is a call a program has. (There were others, from
        // before the DLLs were real; win32/tests/w69 tries each number.)
        if let Some(p) = crate::sched::process::syscall_process() {
            crate::security::token::refused(p, &alloc::format!("system call {:#x}", id));
        }
        nt_abi::status::ACCESS_DENIED as u32 as u64
    }

    // Its app windows close, its mesh jobs are called off and its end is
    // logged, as for a native app.
    fn on_exit(&self, proc: &crate::sched::process::Process) {
        if let Some(b) = &self.bridge {
            b.on_exit(proc);
        }
    }

    fn veil(&self) -> Option<&crate::native::VeilSubsystem> {
        self.bridge.as_ref()
    }
}
