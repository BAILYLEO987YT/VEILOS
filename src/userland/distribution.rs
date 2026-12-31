// -----| VEILOS built-in documentation |-----
//
// The pages `DOCS LIST` and `DOCS READ <path>` show in the terminal.
//
// This file used to hold an installer, a recovery environment, an update
// channel and an LTS channel as well. None of them did what they said:
// the installer's stages only logged (and nothing ran it), the recovery
// modes had no caller, and `UPDATE CHECK`/`APPLY` "verified" a manifest
// with an unkeyed hash, then wrote /etc/version and reported an update
// that changed nothing. They are gone; the real installer and `UPDATE
// <disk>` are `sys/install.rs`, and there is no update server yet.

use alloc::vec::Vec;
use crate::println;

// =====================================================================
// -----| Documentation Suite |-----
// =====================================================================

pub struct DocPage {
    pub path:    &'static str,
    pub title:   &'static str,
    pub content: &'static str,
}

pub const DOCS: &[DocPage] = &[

// ---- Developer Documentation ----

DocPage {
    path:  "dev/getting-started",
    title: "Writing native VEILOS apps",
    content: r#"
WRITING NATIVE VEILOS APPS
==========================

A native app is an x86-64 PE program, written in C, C++ or Rust, that
imports only veil.dll, carries a manifest of what it may do, and ships as
a signed package (.vpk) that each user installs for themselves.

The guide is sdk/README.md in the VEILOS source; it covers the window
language (VSH), C, Rust, games, packages, and what isn't possible yet.
The design behind it is NATIVE_ABI_DESIGN.md. In short, on a Windows or
Linux computer:

Tools
  VEILOS-SDK-Windows.zip or -Linux.zip from github.com/BAILYLEO987YT/VEILOS/releases/latest,
  and for C: LLVM (clang, lld-link); for Rust: rustup.
  veilpack doctor says what is missing.

A first app
  veilpack new c notes org.example.notes "Notes"
  (or rust, game-c, game-rust, editor-c)
  veilpack ui notes --png window.png     checks ui.vsh and draws it
  veilpack build notes                   makes notes/build/notes.vpk
  The first build makes your developer key, .veilos/developer.key in your
  home folder there. Keep a copy: it signs your updates.

What the build does
  1. Compiles and links a PE that imports veil.dll (sdk/lib/veil.lib for
     C, the veil crate for Rust).
  2. veilpack pack: writes veil.toml (ID, name, version, abilities, the
     extra grants of each mode, UI scripts) into the program's .veil
     section and marks it native.
  3. veilpack package --key KEY: the program, its UI scripts and DLLs and
     any other files, hashed and signed, as one .vpk.

Installing (the user's, never an app's)
  PKG INSTALL <file.vpk>, or open the .vpk in the File Manager.
  The first install pins your key to the app's ID; updates must be signed
  by it, or carry a handover from it (veilpack handover).
  PKG LIST, PKG INFO <file.vpk>, PKG REMOVE <id> [ALL], PKG FORGET <id>.

Trying a program without packaging it
  RUN [SECURITY|PERFORMANCE] <path.exe> starts a packed program as it is.
  APPLOG shows what native apps started, were refused and ended with.

Calls: see DOCS READ dev/syscall-reference.
"#,
},

DocPage {
    path:  "dev/syscall-reference",
    title: "The native app ABI (veil.dll)",
    content: r#"
THE NATIVE APP ABI
==================

A native app calls VEILOS through veil.dll, never with its own syscall
instructions. Every call, structure and constant is in sdk/include/veil.h
(C) and the veil crate (Rust), generated from win32/veil_abi, the one
table the kernel, veil.dll, the SDK and veilpack all build from.

Numbers
  VEIL_BASE + n, VEIL_BASE = 0x0300_0000, grouped by area (system,
  memory, threads and crews, files, UI, mesh, hardware, modes, network,
  cells, vault, ...). No Windows call uses this block, so the same
  veil.dll serves a Windows program that has a manifest.

Calling convention (as ntdll's)
  mov r10, rcx; mov rax, NUMBER; syscall; ret
  Arguments 1-4 in r10/rdx/r8/r9, the rest on the stack from
  [rsp + 0x28]. The result is a status: 0 or more is success (some calls
  give a count or a flag), less than 0 an error (VEIL_INVALID_ARGUMENT, VEIL_DENIED, ...;
  section 10 of the SDK guide lists them).

Rules
  A number is never reused or changed in meaning; new behaviour gets a
  new call. A structure passed by pointer starts with its own size. An
  app asks veil_sys_version and veil_sys_has(VEIL_CALL_...) before using
  a call newer than the ABI it was built for.

What an app may do
  Its manifest lists abilities (files, network, UI, crews, ...) and the
  extra grants of Security and Performance Mode. A call needing an
  ability the app doesn't have fails with VEIL_DENIED, and APPLOG and
  the security log say which.

Windows programs use the NT calls (ntdll.dll and the other Rust-written
Windows DLLs), not these; see WIN32_DESIGN.md.
"#,
},

// ---- User Documentation ----

DocPage {
    path:  "user/overview",
    title: "VEILOS User Guide",
    content: r#"
VEILOS USER GUIDE
=================

VEILOS is a security/performance toggleable operating system that can run
native VEILOS apps and Windows-format (.exe) applications.

SECURITY MODE  (default)
  All processes run in Ring 3 (isolated user space).
  Every syscall is capability-checked and optionally audited.
  GPU access goes through the kernel command ring.
  Use this mode for everyday computing and untrusted applications.

PERFORMANCE MODE
  Processes with the 'performance' policy profile get elevated capabilities.
  GPU VRAM is mapped directly into the process address space (zero kernel overhead).
  Capability checks are bypassed for maximum speed.
  Use this for gaming and latency-critical workloads.

SWITCHING MODES
  Click the SEC/PRF badge in the top-right of the panel, or:
  Settings → Security tab → SECURITY / PERFORMANCE buttons, or:
  Terminal: POLICY SET performance 1

BUILT-IN APPLICATIONS
  App Launcher     Access all installed applications
  File Manager     Browse, open, and manage files
  Terminal         Command-line shell (type HELP for commands)
  Settings         Appearance, Display, Security, About

TERMINAL QUICK REFERENCE
  LS [path]           List directory contents
  CAT [file]          Print file contents
  PS                  List running processes
  KILL [pid]          Terminate a process
  PKG LIST            Show your installed apps
  PKG INSTALL <.vpk>  Install or update an app from its package
  TRACE [n]           Show last n trace events
  PROFILE REPORT      Show CPU hot-spots
  DBG ATTACH          Attach kernel debugger
"#,
},

// ---- Subsystem Architecture Docs ----

DocPage {
    path:  "arch/overview",
    title: "VEILOS Subsystem Architecture",
    content: r#"
VEILOS SUBSYSTEM ARCHITECTURE
==============================

Layer diagram (top = user, bottom = hardware):

  ┌─────────────────────────────────────────────────────┐
  │  Native Apps (PE)      │  Windows Apps (.exe/.dll)  │
  ├─────────────────────────────────────────────────────┤
  │  veil.dll (native ABI) │  Windows DLLs (ntdll ...)  │
  ├───────────────────┬─────────────────────────────────┤
  │  NativeSubsystem  │  WindowsSubsystem                │
  │  (veil_abi calls) │  (NT Object/Memory/Thread/User) │
  ├───────────────────┴─────────────────────────────────┤
  │  Process Manager  │  Capability System  │ Policy Eng │
  ├───────────────────┴─────────────────────┴───────────┤
  │  Compositor │ GPU Driver │ GFX API Translation       │
  ├─────────────┴────────────┴───────────────────────────┤
  │  VFS / FAT32  │  AHCI / IDE drivers                  │
  ├───────────────┴──────────────────────────────────────┤
  │  x86_64 kernel: GDT/IDT/TSS, Paging, Heap Allocator │
  └──────────────────────────────────────────────────────┘

KEY MODULES
  capability.rs   — Per-process capability tokens, 32 permission bits
  sandbox.rs      — Syscall filter, IPC audit log, secure channels, policy engine
  nt/objects.rs   — NT kernel objects (events, mutexes, semaphores, sections)
  nt/memory.rs    — VAD tree, VirtualAlloc/Free/Protect, CoW, guard pages
  nt/thread.rs    — Thread priorities, APCs, alertable waits, fibers
  nt/user.rs      — Windows programs' windows, message queues, timers
  gpu_driver.rs   — Command ring, VRAM allocator, GPU scheduler
  gfx_api.rs      — D3D9/10/11/12 → Vulkan IR → GpuCommand translation
  compositor.rs   — Surfaces, swapchains, vsync, dirty tracking
  gui_toolkit.rs  — Widgets, layout, theming, GPU-accelerated rendering
  desktop.rs      — DWM, panel/taskbar, notifications, settings UI
  apps.rs         — File manager, terminal emulator, app launcher
  toolchain.rs    — What the kernel reports about the native app SDK
  debugger.rs     — Kernel debugger, userland ptrace, trace log, profiler
  native/package.rs — Native app packages (.vpk): check, install, pin keys
  stability.rs    — Kernel fuzzer, syscall fuzzer, memory auditor, driver stress
  distribution.rs — These documentation pages
  sys/install.rs  — Installing VEILOS on a disk, and UPDATE <disk>

SECURITY MODEL
  Capabilities are the primary access control mechanism.
  No ambient authority — every privileged operation requires a token.
  Tokens are Arc-wrapped, fence-expiry-based, and atomically revocable.
  Syscall filter enforces per-process allow/deny rules at the kernel boundary.
  IPC audit log records all inter-process communication in Security Mode.
  Policy profiles (sandbox/user/win32/performance/service) apply capability
  sets and syscall filters atomically to live processes.

PERFORMANCE MODEL
  Performance Mode disables: capability checks, syscall filter evaluation,
  IPC audit logging, and GPU command ring batching.
  GPU VRAM is identity-mapped directly into the process VAD (zero-copy).
  All phase changes are live — no process restart required.
"#,
},

// ---- API Reference ----

DocPage {
    path:  "api/capability",
    title: "VEILOS Capability API Reference",
    content: r#"
CAPABILITY API — src/security/capability.rs
===================================

CAPABILITY BITS (u64 bitmask)
  FsRead=1<<0     FsWrite=1<<1    FsExec=1<<2     FsModify=1<<3
  FsMount=1<<4    FsRawDevice=1<<5
  IpcCreate=1<<6  IpcSend=1<<7    IpcReceive=1<<8  IpcBroadcast=1<<9
  IpcSharedMemory=1<<10
  GpuSubmit=1<<11 GpuDirectMap=1<<12 GpuDisplay=1<<13 GpuShader=1<<14
  NetConnect=1<<15 NetBind=1<<16   NetRawSend=1<<17 NetRawReceive=1<<18 NetAdmin=1<<19
  ProcFork=1<<20  ProcKill=1<<21  ProcTrace=1<<22  ProcNice=1<<23 ProcSetId=1<<24
  KernelModule=1<<25 KernelMmio=1<<26 KernelPortIo=1<<27
  KernelPageTable=1<<28 KernelOverride=1<<29
  PolicySwitch=1<<30 SystemPower=1<<31

PRESET MASKS
  CAP_NONE    = 0
  CAP_USER    = FsRead|FsExec|Ipc*|GpuSubmit|NetConnect|NetBind|ProcFork
  CAP_WIN32   = CAP_USER | FsWrite|FsModify|IpcSharedMemory|GpuShader
  CAP_PERF    = CAP_WIN32 | GpuDirectMap
  CAP_SERVICE = CAP_WIN32 | FsMount|NetAdmin|ProcKill|ProcNice|PolicySwitch
  CAP_KERNEL  = u64::MAX

CapabilitySet
  ::new(permitted: u64) -> CapabilitySet
  .has(cap) -> bool
  .has_all(mask) -> bool
  .has_any(mask) -> bool
  .drop(cap)
  .raise(cap) -> bool  // Only if in permitted set
  .inherit_for_child() -> CapabilitySet
  .describe_effective() -> Vec<&str>

CapabilityChecker
  ::check(&caps, cap) -> Result<(), &str>
  ::check_all(&caps, mask) -> Result<(), &str>
  ::gate(pid, cap) -> Result<(), &str>   // Full check via PROCESSOR
  ::check_token(token) -> Result<(), &str>

TOKEN_REGISTRY (Mutex<TokenRegistry>)
  .issue(cap, issuer_pid, target_pid, expiry_fence) -> Arc<CapabilityToken>
  .revoke(token_id)
  .revoke_all_for(pid)

REVOCATION_TABLE (Mutex<RevocationTable>)
  .revoke(token_id)
  .is_revoked(id) -> bool
  .bump_fence() -> u64
  .current_fence() -> u64
"#,
},

DocPage {
    path:  "api/policy",
    title: "VEILOS Policy Engine API Reference",
    content: r#"
POLICY ENGINE API — src/security/sandbox.rs
====================================

POLICY LANGUAGE
  [profile "name"]
  allow  fs.read            -- Grant capability
  deny   kernel.*           -- Deny entire domain
  audit  ipc.*              -- Allow but log
  inherit net.connect        -- Pass to child processes
  sandbox strict|driver|web_content|none
  syscall allow|deny|audit|kill 0x1234

POLICY_ENGINE (Mutex<PolicyEngine>)
  .register(profile: AppPolicy)
  .get(name) -> Option<&AppPolicy>
  .apply_profile(pid, name) -> Result<(), &str>
  .on_performance_mode(pid)
  .on_security_mode(pid)
  .hot_update(text) -> Result<usize, String>

PolicyCompiler
  ::compile(text) -> Result<AppPolicy, String>

PolicyValidator
  ::validate(policy) -> Vec<String>   -- Returns warnings

BUILT-IN PROFILES: sandbox, user, win32, performance, service

CHANNEL_TABLE (Mutex<ChannelTable>)
  .create(a, b, caps_ab, caps_ba) -> Arc<SecureChannel>
  .find(id) -> Option<Arc<SecureChannel>>
  .close(id)

SecureChannel
  .send(sender_pid, data: Vec<u8>) -> Result<u64, &str>
  .receive(receiver_pid) -> Option<ChannelMessage>
  .pending_for(pid) -> usize

IPC_AUDIT_LOG (Mutex<IpcAuditLog>)
  .recent(n) -> Vec<IpcAuditEntry>
  .count_for_pid(pid) -> usize
  audit(sender, receiver, channel, size, action, syscall_id)  -- free fn
"#,
},

];

/// Look up a documentation page by path.
pub fn get_doc(path: &str) -> Option<&'static DocPage> {
    DOCS.iter().find(|d| d.path == path)
}

/// List all documentation pages.
pub fn list_docs() -> Vec<(&'static str, &'static str)> {
    DOCS.iter().map(|d| (d.path, d.title)).collect()
}

/// Say how many pages there are (at boot).
pub fn init() {
    println!("[DOCS] {} documentation pages (DOCS LIST)", DOCS.len());
}
