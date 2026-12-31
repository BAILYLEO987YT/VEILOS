# VEILOS Native App ABI: design plan

Status: **N0 to N7, N8's CPU part, and N9's modes part, first grants, `perf.rings`, `sec.cells`, `perf.memory`, `perf.flows`, `sec.endpoints`, `sec.input` and `sec.vault` built** (2026-12-18): the ABI crates, `veil.dll`, the SDK
and `veilpack`, native apps with files, memory and the console (§3), threads
and crews (§4), VSH-defined windows with shapes and frames of their own (§6),
mesh trust: pairing, node keys and encrypted connections (§5), and mesh
kernels: pieces of a crew job run on paired nodes, with a local rerun when
one fails (§5), and the Windows bridge: a Windows program with a manifest
makes native calls, checked and logged as a native app's are (§8), and the
hardware view's CPU part: the CPUs listed with their kinds, SMT and caches,
and an app's placement on a CPU set, which the user's own rule beats (§9),
and N9's modes part: a mode per program, the switch protocol, Open in
Security/Performance Mode and the follow-or-stay popup, and its first
grants: `sec.drop`, `perf.writeback`, `sec.secret`, `sec.seal`,
`perf.cores`, `perf.slice`, `perf.rings`, `sec.cells`, `perf.memory`,
`perf.flows`, `sec.endpoints`, `sec.input` and `sec.vault` (§10). Each
section's "As built" notes say what was done; the rest is plan. This document is the plan for VEILOS's own
application interface, the one native apps use instead of the Windows NT
personality. It was written against the code as it stood on 2026-12-07; every
"exists today" claim below names the file it was checked in.

## Goal

A native VEILOS app calls a fixed, named, versioned set of system calls (the
"native ABI") that gives it things a Windows `.exe` on VEILOS can't have:

1. **Crews ("super threading").** The app hands the system a job split into
   many small pieces; VEILOS runs those pieces on every CPU it has, and keeps
   them balanced.
2. **Mesh offload.** Pieces of a job marked as safe to ship can run on other
   trusted VEILOS machines (Cluster Mode, `VEILOS_DESIGN.md` §5).
3. **Seeing the real hardware.** Windows programs see one logical CPU, GPU
   and memory made of every device in the machine (§9). A native app can
   look behind that and ask for the hardware that suits it best: for example
   "every NVIDIA GPU, for CUDA and ray tracing", or "the most power-efficient
   hardware" for a background app.
4. **Taking part in the modes.** When the user switches between Security
   and Performance Mode, a native app is told, and changes how it runs
   itself, with extra grants in each mode that Windows programs don't get
   (§10).
5. **VSH-driven apps.** A VSH script that ships with the app (and one the user
   writes) controls the app's theme, fonts, window shape and the elements
   inside the app's window, the same way `SHELL.VSH` controls the desktop.

Windows programs keep the NT personality unchanged. They can opt in to the
native abilities through a bridge (§8), at some extra cost; the native format
is the recommended way to use them.

**Native means native, not translated.** A native app never goes through the
Windows layer. Where the native ABI offers something Windows also does (files,
windows, input, threads), it offers the fastest way VEILOS can do it, not a
copy of the Win32 call: for example events delivered through a shared-memory
ring instead of a message pump, file reads that map or batch instead of one
syscall per buffer, and UI described once in VSH instead of repainted by the
app.

## What exists today (checked in the code)

| Piece | Where | State |
|---|---|---|
| Syscall entry | `arch/interrupts.rs` `syscall_entry` → `syscall_dispatch(id, a0..a3)` | Works for every process. 4 register arguments, more on the user stack (`interrupts::syscall_stack_arg`). |
| Per-process personality | `sched/process.rs` `Process.subsystem: Box<dyn Subsystem>`, `handle_syscall` runs the process's syscall filter first | Works. This is the hook a native personality plugs into. |
| `NativeSubsystem`, `dispatch_native_syscall` | `nt/subsystem.rs`, `userland/toolchain.rs` | **Deleted in N0.** They routed `0x5000..=0x5FFF` to a stub that read user buffers without `user_ptr_ok`, and no process was ever created with them. `toolchain.rs` now only reports the real SDK (terminal `SDK INFO`, `SDK CALLS`), from `veil_abi`. |
| Native app PEs | `exec/loader.rs`, `src/native/` | Since N1 the loader reads a `0x5645` PE's manifest, links it to `veil.dll` alone, and creates its process with `native::VeilSubsystem` (§3). |
| Executable loading | `exec/loader.rs`, `exec/executable.rs` | PE only (relocation, ASLR, W^X, DLL imports). `ElfFile::parse` exists but only prints. |
| User threads | `nt/process.rs` `start_thread` / `run_thread_on` | A new thread goes straight on the least-loaded AP, and it moves only when it waits for its turn while another AP has nothing to do (`sched/kthread.rs` header); an app with a placement keeps its threads where they started. No way to ask for a CPU. |
| Kernel worker pool | `sched/workers.rs` `for_each(n, f)` | Spreads *kernel* closures over every CPU (3.7× on 4 CPUs, `HAL_DESIGN.md` 7B). Runs kernel code only; can't run user code. |
| CPU topology | `arch/smp.rs` | CPU count and APIC IDs only. No core / SMT-sibling / package information. |
| Mesh | `net/distributed.rs`, `net/task_capsule.rs` | Discovery, DFS, capsules, an offload broker (`sched/scheduler.rs`, `MESH_OFFLOAD_POLICY`). A capsule's "work" is the first line of its input run as a **terminal command** (`handle_task_capsule` → `execute_remote_command`). **No peer authentication**: nothing in `distributed.rs` verifies who a node is. |
| VNR | `userland/vnr.rs` | Kernel-side ring-buffer IPC and fibers, initialised and never used (October audit, `V1_CHECKLIST.md`). |
| VSH language | `vsh/vsh_lang.rs` | Pure interpreter with a `Host` trait (`set_system`, `call`, `add_element`, `element_prop`, `read_file`). Bounded steps and recursion. |
| VSH kernel host | `vsh/vscript.rs` | One global interpreter, `GLOBAL_ENGINE`, for the shell. |
| Element tree | `gui/ui_runtime.rs` | `panel row column menu button label divider icon`, live/snapshot properties, `border_radius`, `icon` and `picture` (drawn by `gfx/vecicon.rs`), gradients, shadows, cached layers. Draws the shell, not app windows. |
| Windows | `gui/desktop.rs` `DesktopWindow` | Rectangles only (`rect`, `frameless`). Frame painted with `fill_rect`/`stroke_rect` from the global `ACTIVE_THEME`. |
| Capabilities | `security/capability.rs` | A bitmask (`FsRead`, `IpcSend`, `GpuSubmit`, `NetConnect`, `ProcFork`, ...). No capability for threads, mesh or UI scripting yet. |

So the plumbing that matters (syscall entry, per-process personality, PE
loader, user threads, the element renderer, the VSH interpreter, mesh
transport) exists. The native personality itself, CPU-directed threads, safe
remote code and app-owned VSH don't.

## Design

### 1. The ABI: named, numbered, versioned

"Static named commands" = every call has a **name** (what app code and docs
use) and a **number** (what crosses the `syscall` instruction). The pairing is
fixed forever once released.

- A new crate next to `win32/nt_abi`: **`veil_abi`**.
  It holds the call numbers, argument structs (`#[repr(C)]`) and status codes,
  and is used by both the kernel and the user library, exactly as `nt_abi` is
  shared by the kernel and `ntdll.dll` today. Changing one side without the
  other then fails to compile.
- Every number is `VEIL_BASE + n`, where `VEIL_BASE` is a block no Windows
  process uses (checked in N0 against `nt_abi::sys::BASE..END`,
  `exec::modules::UNRESOLVED_SYSCALL_BASE` = `0x0100_0000`, the console range
  `0x4001..0x401F` and the old anti-cheat ids). One numbering for both kinds of
  process means the same `veil.dll` works in a native app and, through the
  bridge, in a Windows one (§8). The old `0x5000` stub range is not reused,
  so nothing half-built is reachable by accident.
- Within the block, `n` is grouped by area, so a number tells you what it is:
  `0x01xx` process/memory, `0x02xx` files, `0x03xx` threads and crews,
  `0x04xx` sync (wait/wake), `0x05xx` windows/UI/VSH, `0x06xx` mesh,
  `0x07xx` system info and hardware view (§9), `0x08xx` abilities and the
  activity log.
- **Rules**: a number is never reused or changed in meaning; new behaviour
  gets a new call; argument structs start with a `size: u32` field so a struct
  can grow without breaking old apps; `veil_sys_version()` and
  `veil_sys_has(feature)` let an app check before calling something new.
- Every call returns a `VeilStatus` (0 = ok, negative = error), same idea as
  NTSTATUS. Results go out through pointers the kernel validates with
  `user_ptr_ok` before every read or write.
- Apps don't issue `syscall` themselves. The named functions live in
  **`veil.dll`**, a PE DLL with plain C-ABI exports (`veil_crew_for_each`,
  `veil_ui_open_window`, ...), written in Rust like the Win32 DLLs. Because
  the DLL is the interface, the app's language doesn't matter:
  - **C/C++**: `veil.h` and the import library `veil.lib`, both generated
    from `veil_abi` so they can't drift from the kernel. Built with any
    compiler and linker that produce x86-64 PE (clang-cl/lld-link, MSVC,
    MinGW).
  - **Rust**: the `veil` crate, a safe wrapper over the same exports
    (`veil::crew::for_each(...)`, `veil::ui::open_window(...)`). A native app
    is `#![no_std]` + `alloc` (the crate provides the allocator and panic
    handler): Rust's `std` for the Windows target calls `kernel32`, which a
    native process doesn't have. A `std` port is later work.
  - Anything that does real work (the crew scheduler, event rings) is in
    `veil.dll`, so C and Rust apps get the same behaviour.

### 2. Native executable format

**Decided: PE, marked as native.** A native app is a normal PE file with
a new `Subsystem` value (a number Windows doesn't use) and a `.veil` section
holding the app manifest (name, ABI version needed, declared abilities, VSH
files). Reasons:

- The PE loader already does relocation, ASLR, W^X and DLL imports; an ELF
  loader is all new code to reach the same place.
- The toolchain that builds the Win32 DLLs (`lld-link`) already produces PE.
- The loader checks the subsystem field and creates the process with the
  native personality instead of `WindowsSubsystem`. **A native app is
  native-only**: it can't call NT services or load the Windows DLLs, so there
  is never a translation step in its path.

**Packaging is language-neutral.** Whatever compiled the program, one tool,
`veilpack` (host tool, runs on Linux and Windows like `tools/mkimage`), turns
a linked PE into a native app: it sets the subsystem value, writes the
manifest from a `veil.toml` into the `.veil` section, and checks that the
program imports nothing but `veil.dll` (and its own DLLs). The same tool adds
a manifest to a Windows exe that uses the bridge (§8).

### 3. Native personality (kernel)

New module `src/native/` (not `userland/`):

- `native/mod.rs`: `VeilSubsystem: Subsystem`, dispatching on `veil_abi`
  numbers, and `App`, what the loader read from the manifest. Replaces the
  `NativeSubsystem` stub, which N0 deleted together with
  `toolchain::dispatch_native_syscall`.
- One file per area (`process.rs`, `file.rs`, later `crew.rs`, `ui.rs`,
  `mesh.rs`), each call checked against the process's abilities (§7) before
  doing anything; `log.rs` is the activity log.
- Reuses what's there underneath: the VAD for memory, the VFS for files, the
  handle table for objects, `kthread` for threads, `ui_runtime` for elements.

**As built in N1** (2026-12-12):

- *Loading* (`exec/loader.rs` `native_app`): a PE32+ with subsystem `0x5645`
  must have exactly one `.veil` section holding a manifest that
  `Manifest::parse` accepts, for ABI major 1 and no newer minor than the
  kernel's, and no delay-load imports. Its abilities are
  `abilities_in(the system's mode now)`, fixed for the life of the process
  (§10's per-app mode switch comes in N9). `Linker::new_native` takes
  `veil.dll` from `/SYSTEM` only and any other DLL from the app's own folder
  only, and an import nothing exports stops the load (no stubs, no built-in
  addresses, no APC hook). Every native app gets a console for now; windowed
  apps come with N3.
- *Pointers*: read through `user_ptr_ok`, written through the new
  `user_ptr_writable` (present, user and writable at every level). A bad one
  is `VEIL_BAD_POINTER`. File data and console text go through a 64 KiB
  kernel buffer, so the file system never works on app memory.
- *Memory*: `VadSpace::alloc_private` / `free_private` / `protect_private`.
  Always readable (a no-access page would be unmapped while owning its
  frame); data is NX; read-write-execute is `VEIL_DENIED` in Security Mode
  (W^X), and RW then RX stays allowed. Free and protect only touch regions
  `veil_mem_alloc` gave, never the loader's image, stack or environment.
- *Files*: `nt::file::native_open` / `native_stat` on the same `SharedFile`s
  Windows programs use. A relative path is from the app's folder; `..` stops
  at the root; backslashes and control characters are refused. Reading or
  stat needs `files.read`, writing, creating or emptying `files.write`, in
  the app's folder too, and then the user's own limits (role capability,
  file owner) as for any program. Handles are per process and close at exit.
- *Log*: `/etc/log/apps.log`, one line per start (with the abilities), end,
  use outside the app's folder and refusal, repeats counted; refusals also in
  the security log and, once per process and ability, as a notification.
  Lines are queued in the call and written from the main loop. `APPLOG [app]`
  in the terminal shows the latest 40 (by id or its last part).
- *Sandbox*: the syscall filter's refusal of a native call answers
  `VEIL_DENIED`, not the NT status.
- *Checked* in QEMU (TCG, 4 CPUs) on 2026-12-12 with `storage/tests/
  hello_native_c.exe` and `hello_native_rs.exe` (`sdk/tests/hello_native`),
  run with `RUN` from the terminal in both modes: each prints the same 36
  `ok:` lines and exits with code 0. That covers bad pointers (null page,
  kernel address, unmapped page, read-only page as an output), memory
  alloc/protect/free and its refusals, W^X (refused in Security Mode, given
  in Performance Mode), stat/open/read in the app's folder, bad handles, and
  `files.write` refused because it wasn't declared, which shows in `APPLOG`
  and the security log. Not exercised by the test: a file outside the app's
  folder (the "allowed" log line) and a refusal by the user's own limits.

**Left for N2**, both done in N2 (§4, "As built in N2"): user buffers are
copied with fault-tolerant routines (`arch/usercopy.rs`), and
`veil_mem_protect` / `veil_mem_free` do a TLB shootdown on every CPU before
they return (and, for a free, before the frames are reused).

Found on the way: on the Windows side, `nt::memory::nt_protect_to_page_flags`
never set NO_EXECUTE, so every `PAGE_READWRITE` and `PAGE_READONLY` allocation
of a Windows program was executable. Fixed since, in its own change ("DEP for
Windows programs: NX on data pages"); native memory always set NX itself. The
NT memory calls have also had a TLB shootdown since ("NT memory: TLB shootdown
for free, decommit, protect and unmap").

### 4. Crews ("super threading")

**What the ability actually is.** Splitting an app into *more threads than
there are CPUs* makes it slower, not faster: the extra threads just take turns
and cost switches, and on VEILOS a thread never changes CPU, so a pile-up on
one CPU stays there. What makes an app use all the hardware is: **one worker
per CPU, and the job cut into many more pieces than workers**, with idle
workers taking pieces from busy ones. That's the design:

- **`veil_crew_create(opts) -> crew`**: the kernel starts one user thread
  **pinned to each online CPU** (or to a subset the app or the user's VSH
  policy allows). Needs a new kernel path: start a user thread on a *named*
  CPU (today `start_thread` only queues for "least loaded"). `kthread::spawn_for`
  already takes a CPU, so this is a small change in `nt/process.rs`-style code
  for the native side.
- **The pieces are scheduled in user mode** by the `veil` library: each worker
  has a deque, takes from its own end, steals from others' ends when empty.
  No syscall per piece, which is what makes small pieces cheap. Rust API shape:

  ```rust
  veil::crew::for_each(0..1_000_000, |i| work(i));      // data-parallel
  veil::crew::scope(|s| { s.spawn(a); s.spawn(b); });   // fork/join
  ```

- **`veil_wait(addr, expected, timeout)` / `veil_wake(addr, n)`**: a futex-style
  pair so idle workers sleep instead of spinning, and wake when work arrives.
  This is the one piece of new kernel synchronisation the crew needs.
- **`veil_sys_topology()`**: CPU count, and once `smp.rs` reads it from CPUID
  leaf 0x0B/0x1F, which CPUs are SMT siblings and which share a package. The
  library uses it to steal from a sibling first (shared cache).
- **Mode interaction**: in Performance Mode the focused app's crew gets the
  existing longer slice (`FOREGROUND_SLICE_MS`); in Security Mode a crew is
  limited to the CPUs the ability grant allows. The kernel's own worker pool
  and the desktop keep CPU 0 responsive: a crew on CPU 0 is preempted every
  10 ms like any user thread today.

Measured target, like the `WORKERS` benchmark: a CPU-bound `for_each` close to
N× on N CPUs in QEMU (4 CPUs: ≥3.5×), and no desktop stutter while it runs.

**As built in N2** (2026-12-12):

- *Calls* (ABI 1.1): `veil_thread_start(entry, arg, cpu, &thread)` on a named
  CPU or `VEIL_CPU_ANY`, `veil_thread_exit`, `veil_thread_join` (with a
  timeout), `veil_thread_detach`, `veil_thread_yield`, `veil_thread_cpu`;
  `veil_crew_create(spec, &crew)` / `veil_crew_destroy`; `veil_wait(addr,
  expected, timeout_ms)` / `veil_wake(addr, n)`; `veil_sys_topology` and
  `veil_sys_clock` (ns). `veil.dll` adds the crew library on top:
  `veil_crew_workers`, `veil_crew_for_each(count, grain, body, ctx)`,
  `veil_crew_spawn` / `veil_crew_wait` on a `VeilCrewGroup`, and
  `veil_crew_shutdown`. The Rust `veil` crate wraps them as `veil::thread`,
  `veil::sync` (a `Mutex` that sleeps in `veil_wait`) and `veil::crew`
  (`for_each`, `for_each_range`, `scope`).
- *Threads* (`native/thread.rs`, `nt/process.rs` `run_thread_on`): a thread
  runs `VeilThreadStart` in `veil.dll` (which sets up its TLS and calls
  `entry(arg, worker)`), on its own 1 MiB stack, pinned to one CPU for life
  as every VEILOS thread is. Pinning needs `crew`; CPU 0, which the desktop
  runs on, also needs `crew.all_cpus` (granted in Performance Mode, refused
  and logged in Security Mode unless declared). A crew starts one worker per
  allowed CPU, all made before any starts, so a failure leaves none.
- *Sleeping* (`sched/futex.rs`, new `Blocked` state in `kthread`): a waiter
  is queued under its key's bucket lock while the word still holds the
  expected value, so a `veil_wake` can't slip in between; a wake that comes
  before the waiter is asleep makes its sleep return at once. A thread asked
  to stop (its app ending) is woken and doesn't sleep again. Join sleeps the
  same way on the thread's `done` flag.
- *Topology*: CPU count, each CPU's APIC id, and its core and package from
  CPUID leaf 0x1F or 0x0B (`smp::topology_bits`); `guessed` is set when the
  CPU doesn't say. The crew steals from a worker on the same core first, then
  the same package, then the rest.
- *The crew runtime* (`win32/veil/src/crew.rs`): a Chase-Lev deque per
  worker; a worker out of work spins briefly, then sleeps in `veil_wait` on an
  epoch that every push bumps. `for_each` is one task for the whole range
  that whoever runs it halves, pushing the upper half, down to the grain
  (by default `count / (workers × 32)`): no syscall per piece. A thread that
  isn't a worker hands work over through a small locked queue and sleeps
  until it's done; a worker waiting on work it started runs other tasks
  meanwhile. With no workers (no crew ability, or no CPU the app may use)
  everything runs on the calling thread. Either way a piece never has more
  than `grain` items, as `veil.h` promises: also with no workers, and when
  the deques are full and a range can't be split for others (it then runs
  where it is, a piece at a time). The 1-CPU run found the first case
  broken (one piece of everything) and reading the code the second.
- *From N1*: every copy to or from app memory goes through
  `arch/usercopy.rs`, whose loads and stores are listed with a resume point
  that the page fault handler jumps to, so a buffer freed by another thread
  between check and copy is `VEIL_BAD_POINTER`, not a kernel fault.
  `veil_mem_protect` and `veil_mem_free` make every CPU running the app
  forget the pages before they return (`smp::flush_others`: an NMI to each,
  and a wait until each has), and the frames go back only after that.
- *Ending a process with several threads*, fixed on the way (all of these
  showed up as hangs in `crew_bench`):
  - A fault in one thread ended the process with `terminate` only: the reaper
    then dropped it while its other threads ran on, and their calls failed
    because the process was gone. Faults (`interrupts.rs`) and unhandled
    exceptions (`nt/exception.rs`) now use `kill_process`, which stops every
    thread, and the reaper keeps a process until its last thread is out.
  - A thread woken in a call because the app was ending (a join on the
    thread that died) went back to user mode: `syscall_dispatch` now ends
    a thread with a stop request on its way out of every call.
  - A kill that arrived just before a thread began `veil_wait` was cleared
    with the stale wakes it drops, so the thread slept for good and the app
    was never torn down: `prepare_block` keeps the kill's wake, and
    `futex::wait` doesn't sleep when a stop is pending.
  - Five other places ended a process with `terminate` alone: closing a
    window that isn't a console's (`gui/desktop.rs`), the syscall filter's
    Kill (`sched/process.rs`), the debugger's kill, and the CRT `abort` /
    `terminate` stubs (`nt/subsystem.rs`). Once the reaper waits for the
    last thread, their threads would have run on with working calls (for the
    filter's Kill, a sandboxed program it meant to stop). They use
    `kill_process` now. Read and changed, not exercised by a test.
- *Checked* in QEMU (TCG, `-smp 4` and `-smp 1`, host with 4 cores) with
  `storage/tests/crew_bench_c.exe`, `crew_bench_rs.exe` and `tlb_probe.exe`
  (`sdk/tests/crew_bench`):
  - With 4 CPUs, five runs of `crew_bench_c` (Security Mode; it declares
    `crew.all_cpus`, so CPU 0 is in its crew) pass every check (threads on
    each CPU, wait/wake and its timeouts and bad addresses, a waiter woken,
    copies racing a free, `for_each` covering each item once and nested,
    fib(27) by spawn/wait, shutdown and restart) and end torn down.
    Speedup of a CPU-bound `for_each` over 200 000 items against the best
    of three one-thread runs pinned to CPU 3: best of five 3.40, 3.56,
    3.32, 3.35, 3.61×; median of five 3.37, 3.38, 3.09, 3.34, 3.30×.
    `crew_bench_rs`: 3 workers in Security Mode (CPU 0 refused and logged:
    it declares only `crew`), best 3.11×, median 2.92×; 4 workers after
    `MODE PERFORMANCE` (`crew.all_cpus` granted), best 3.54×, median 3.29×.
  - **≥3.5× is reached as the best of five runs, not as the median.** The
    per-CPU numbers the test prints say why: every worker is busy 92–98% of
    the time (the runtime leaves little idle), but a worker's time per item
    is not the one-thread run's. The one-thread run takes about 3750 ns an
    item; workers on CPUs 1–3 take 3840–4420 ns (four busy vCPUs and QEMU's
    own threads share the host's four cores), and the worker on CPU 0 about
    5900 ns, because the desktop runs there too and keeps it, as this
    section planned. Adding up those rates gives a ceiling near 3.3–3.4× on
    this host, which is what the medians reach. The 3.11× on 3 workers is
    above 3 for the same reason in reverse: the one-thread run on CPU 3 was
    on one of the slower vCPUs. A host with more cores than the VM has
    vCPUs, or a crew without CPU 0, would be the fairer measure of the
    runtime itself; not tried here.
  - Desktop: the perf line now reports the longest time between two passes
    of the GUI loop in each 5 s. During crew runs: median 100 ms, worst
    187 ms (6 windows); otherwise in the same session: median 102 ms, worst
    168 ms (27 windows). So the crew adds no stutter that shows next to
    what the idle desktop already has: a pass of about 100 ms in every
    window, crew or not, which predates N2 and is worth its own look.
  - `tlb_probe` (4 CPUs): a thread on another CPU reads a page after the
    main thread freed it and reused the memory; it must fault, and does
    (`0xC0000005`, the process ends and is torn down). With the shootdown
    taken out of `veil_mem_free` for a control run, the reader read the
    freed page through the stale entry (it saw 0x0 where the page had
    held 0xAA) and the
    probe printed its FAIL line, so the probe does detect a missing
    shootdown.
  - `hello_native_c` / `_rs` built for ABI 1.0 ran on the 1.1 kernel with
    every check passing but one that wanted the exact ABI version; the
    test now checks the loader's rule (same major, minor no older) and was
    rebuilt.
  - With 1 CPU: `crew_bench_c` (a crew of one worker, on CPU 0) passes
    every check, speedup about 1.0× as it should be (best 1.05/0.99/1.07×,
    medians 0.96–0.97×); `tlb_probe` says it skips (no second CPU it may
    use); `hello_native` C and Rust pass. `crew_bench_rs` in Security Mode
    gets no CPU at all (only CPU 0 exists, and it declares only `crew`), so
    everything runs on the calling thread: that run found the piece-size bug
    above, and passes since; in Performance Mode it gets one worker on CPU 0
    and passes.
  - After that fix, again with 4 CPUs: `crew_bench_c` twice (best 3.35 and
    3.59×, median 3.25 and 3.50×) and `crew_bench_rs` in Security Mode (3
    workers, best 2.98×) pass and are torn down.

### 5. Mesh offload

Builds on crews: a piece of work can go to another machine **only if the app
says so** for that job (explicit opt-in, as `VEILOS_DESIGN.md` §5 requires)
and the user's `MESH_OFFLOAD_POLICY` allows it.

**Prerequisite: node trust.** Today any machine that answers on port 7702 can
be sent work and can send work, unauthenticated. Running an app's code and
data on another machine needs, before anything else:

- user-initiated pairing (both machines show a code, the user confirms),
- a per-node key pair, stored like the account saved keys,
- every mesh connection authenticated and encrypted with it (the TLS code in
  `net/tls.rs` or a Noise-style handshake), and unpaired nodes refused.

**As built in N5** (2026-12-16):

- *Node key* (`src/net/mesh_trust.rs`): `/etc/keys/node.key` holds an
  Ed25519 signing key and an X25519 key. It is made at first use and only
  administrators can read it (`/etc/keys` is in `access.rs`'s sensitive
  list). A damaged file is never replaced, so a node never quietly gets a
  new identity. A node is shown by its fingerprint, `xxxx-xxxx-xxxx-xxxx`:
  the start of SHA-256 over both public keys.
- *Paired list*: `/etc/keys/mesh_peers.vmp` holds both public keys, the
  node id and the name of each paired node, up to 256.
- *Connections* (`src/net/noise.rs`, `src/net/mesh_link.rs`): every DFS
  (7701) and remote-exec (7702) connection is
  `Noise_IK_25519_ChaChaPoly_SHA256`, with the port in the prologue. It is
  checked byte for byte against the cacophony test vectors, IK and XX,
  handshake and transport, on the host.
  - The client needs the server's key from the paired list before it
    connects, so an unpaired node is refused locally ("that node isn't
    paired").
  - The server reads the client's key from the first handshake message.
    If the key isn't paired, it sends a refusal record and closes. C sees
    "refused", and the refusal goes to the security log: one line per key
    and address a minute, with a count of the rest when the minute ends.
    The line names the node by its fingerprint, as `PEERS` does, when the
    node announces itself, and otherwise by the start of its key.
  - The request travels only in transport messages, so a replayed first
    message gets nothing.
  - Records are length-prefixed, so a frame of any size up to 16 MiB goes
    through. A record of over 256 bytes is refused before the handshake
    ends.
- *Pairing* (`src/net/mesh_pair.rs`, port 7707):
  - `Noise_XX`, with a commitment, so that someone in the middle can't
    search for keys that give the same code. The initiator's first message
    carries a hash of its nonce, the responder sends its nonce, and only
    then does the initiator reveal its own.
  - Each side sends its signing key and node id, signed over the handshake
    hash.
  - The 6-digit code comes from the handshake hash and both nonces.
  - Both people must confirm before either side saves the pairing.
  - The port listens only while no pairing is under way.
  - Only a signed-in administrator at the machine can start, confirm,
    cancel or unpair (`may_manage`: never from a remote shell).
- *Announcements* (`src/net/distributed.rs`): UDP announcements stay
  plaintext, so that nodes can still be found, but carry an Ed25519
  signature, the boot id and a sequence number.
  - A node counts as paired only if its announcement is validly signed by
    a key in the paired list and is newer than the last one seen.
  - Unsigned or unpaired announcements are shown in `PEERS` as not paired
    and never replace a paired entry.
  - Controller elections, `local_mesh_size`, peer choice for work
    (`find_peer_with`, `sched::select_node`) and every DFS or exec call
    count paired nodes only. A node that loses the election becomes a
    Tenant with no capabilities, as before.
- *Several networks* (2026-12-23): a node announces itself on each network
  it's on, with a signed message for each, so others learn all its
  addresses. They use one over a cable before one over Wi-Fi, and move to
  another as soon as its network goes.
- *Between networks* (`src/net/mesh_relay.rs`, port 7709): a node on two
  networks repeats its paired nodes' signed announcements on the other one,
  and passes connections along between them.
  - Both ends must be paired with it, and only the DFS, exec, pairing and
    kernel ports can be reached that way.
  - The two ends do their own handshake through it, so it can't read or
    change what it carries. They still have to be paired with each other,
    which can be done through it too.
  - Only one node may be in between.
- *Shared folder* (decided 2026-12-16): a paired node's DFS reads and
  writes reach only `/mesh` (`access::MESH_SHARED`), not the whole disk.
  - `/mesh` is made at boot. It is shared in the ownership table, so every
    account here can put files in it and read what other machines write
    there. Existing installs get the entry at boot, unless an admin has
    already given the folder an owner.
  - `/mesh` is the remote's root: `DFSGET peer1 /notes.txt` reads that
    node's `/mesh/notes.txt`.
  - `DistributedFs::shared_path` refuses any path that could name a place
    outside it: a `.` or `..` component (FAT folders hold real `..` entries,
    which the lookup follows), a name of dots only, a backslash, a control
    character, or a path on another volume. Such a request gets status 3
    ("refused: the other machine only shares its /mesh folder") and goes to
    the security log, naming the node.
  - Paired nodes keep it the same (`src/net/mesh_sync.rs`, 2026-12-23).
    Each asks the others for their list, fetches what is newer over DFS and
    checks its SHA-256; no node writes to another. A version vector for
    each file says which copy is newer, not the clocks. A file changed on
    two nodes while apart is kept twice, the second as "name (PC-NAME)". A
    file deleted on one node goes to the Recycle Bin on the others, once
    somebody is signed in there. Files over 15 MB aren't synced.
    `MESH SYNC` shows how it stands; `MESH SYNC OFF` stops it on that node.
    The record is `/etc/keys/mesh_sync.vms`, which INSTALL and UPDATE
    don't copy.
  - A write onto the folder itself, or onto a folder in it, is refused.
    Every remote write is in the security log with the node's fingerprint
    and the size.
  - Remote `EXEC` commands already ran as `Actor::NOBODY`: read-only, shared
    and system files only. Since 2026-12-25 they may also write (not
    delete) files in `/mesh`, as `DFSPUT` can; it is in the security log.
  - `checkpoint::read_checkpoint_remote` (checkpoints in `/tmp`) can't reach
    them now. Nothing calls it; N6 returns a job's output over the link.
- *Control messages*: Disconnect, capability, type and role
  request/response used to go over UDP. Now they go over the
  authenticated exec port, through a non-blocking outbox (`mesh_link::post`,
  driven from the mesh tick), and the same messages over UDP are ignored.
  - A role request is accepted only when it names its sender.
  - Type and capability changes, and a promotion's answer, are accepted
    only from the paired Controller.
- *Interface*:
  - Terminal: `MESH`, `MESH PAIR peerN|id|ip`,
    `MESH PAIR CONFIRM|CANCEL|STATUS`, `MESH PAIRED`, `MESH UNPAIR <fp>`,
    `MESH RESET` (a new identity, pairings forgotten: for a copied disk;
    INSTALL and UPDATE never copy the identity).
    `PEERS` shows paired or not, with the fingerprint.
  - A pairing dialog shows on both machines with the other's name,
    fingerprint and code (`src/gui/pair_dialog.rs`).
  - The mesh manager has a Pair button.
  - Pairing, unpairing and refusals are in the security log.
- *Checked* with three QEMU VMs on one network:
  - A and B pair, with the same code on both, confirmed once from the
    dialog and once from the terminal.
  - EXEC and DFSGET/DFSPUT work both ways, including a 31,536-byte file.
  - C, unpaired, is refused locally.
  - C paired with A, then unpaired on A only: A's server refuses C's EXEC
    and DFS.
  - A cancel on one side ends the pairing on both.
  - The pairing and the node key survive a reboot.
- *Left as they are*:
  - Announcements can be replayed within a boot's sequence. A copy from an
    earlier boot is taken as fresh, but it only says what that node said
    then, signed.
  - The WAN relay (`connect_relay`, never configured) is still plaintext;
    decision 6 puts it after the LAN.
  - Nothing listens on the GPU port (7703), as before.

**What gets shipped.** Not a terminal command (today's capsule) and not a
thread (shared memory over a network is out of scope by design). A *mesh
kernel*: a function in a native module with a fixed shape,
`fn(input: &[u8]) -> Vec<u8>`, named by **module hash + export name**.

- `veil_mesh_submit(module_hash, export, input, flags) -> job`;
  `veil_mesh_wait(job)`. The `veil` library wraps this as
  `veil::crew::for_each_mesh(pieces, kernel)`: pieces run locally by default
  and spill to paired nodes when the broker decides it's worth the network
  cost.
- The remote node fetches the module by hash (from DFS, cached, hash checked
  before load), runs it in a **fresh native process with no abilities at all**
  (no files, no network, no UI: input in, output out), with a time and memory
  limit, then returns the output. The `TaskCapsule` wire format gets a new
  capsule kind for this; the terminal-command path stays for the `REMOTE`
  shell command only.
- If a node drops or times out, the piece reruns locally. The app sees the
  same result either way, so pieces must be pure (same input → same output);
  the docs say so and the library can't enforce it.

**As built in N6** (2026-12-16):

- *ABI 1.3* (`win32/veil_abi`): five calls and one library function.
  - `veil_mesh_submit(const VeilMeshJob *, VeilHandle *)` sends one piece:
    the export's name, the input (up to 8 MiB) and a timeout (default 60 s,
    at most 10 min). It names no module: the module is always the calling
    app's own exe. It returns `VEIL_RUN_LOCALLY` (new status, -15) when the
    piece should run here: the policy says so, no paired node has room, or
    the exe can't be sent.
  - `veil_mesh_wait(job, timeout_ms, VeilMeshResult *)` reports DONE with
    the output's length, or FAILED with a reason (`VEIL_MESH_FAIL_*`:
    NETWORK, TIMED_OUT, REFUSED, BUSY, KERNEL, MODULE, TOO_BIG) and the
    kernel's code, plus the node's id.
  - `veil_mesh_read(job, buf, len)` takes the output and closes the job;
    `veil_mesh_close(job)` calls a job off.
  - `veil_mesh_output(data, len)` exists only in a kernel's process: it
    appends to the output (up to 8 MiB; past that the job fails TOO_BIG).
  - `veil_mesh_prepare(timeout_ms, uint32_t *ready)` (ABI 1.14) says work is
    coming: it wakes the paired PCs asleep that work may wake, and waits for
    them if asked to. Sharing never waits by itself: the job starts here at
    once and a PC that wakes takes from what is left, since holding a job up
    for 10 to 20 s only pays when it is much longer than that, which the app
    knows and the system doesn't. Rust: `veil::mesh::prepare`.
  - A kernel is an export of the app's exe:
    `int32_t kernel(const uint8_t *input, uint64_t len, VeilMeshSink *sink)`,
    writing its output through `sink->write(sink->ctx, data, len)`. 0 means
    it worked.
  - `veil_crew_for_each_mesh(export, export_len, kernel, pieces, count,
    done, ctx)` (in `veil.dll`, `win32/veil/src/mesh.rs`) runs the kernel on
    every piece and calls `done(ctx, index, code, output, len, remote)` once
    per piece, from whichever thread finished it.
    - The calling thread feeds the mesh: it submits pieces from the front
      for as long as nodes take them (up to 32 in flight) and picks up
      results as they come. It runs pieces itself only with no workers, or
      when it is one. The crew's workers claim pieces and
      run them here. A piece is claimed once: the feeder submits the next
      one, then moves the shared index past it, and calls its job off if a
      worker got there first.
    - Sharing shouldn't be slower than not sharing (since 2026-12-23). The
      feeder keeps how long a piece takes here and how long there, with the
      sending. A piece is sent only if it would be back before the rest
      could be done here. Once nothing is left to claim, a piece that is
      quicker to do again here than to wait for is called off and done here.
    - Any FAILED piece runs here, on the feeder. A kernel run here has the
      same output limit as on a node, so every piece's result is the
      kernel's own wherever it ran.
  - SDK: `veil::mesh_kernel!(static K = export_name(rust_fn))` makes the
    export from an `fn(&[u8]) -> Vec<u8>` and adds the `/EXPORT:` linker
    directive itself (`.drectve`), so no `.def` file is needed;
    `veil::crew::for_each_mesh(&pieces, &K)` returns every piece's code,
    output and where it ran. C uses `veil_crew_for_each_mesh` and
    `/EXPORT:` directly. `veilpack check` lists an exe's exports as mesh
    kernels.
- *The node's side* (`src/net/mesh_kernel.rs`, port 7708): one connection
  per job, over a Noise IK link (as in N5), so both nodes must be paired.
  - Frames: `KernelSubmit` (a `TaskCapsule` of the new kind 1: module
    SHA-256 and length, export, input, timeout), `KernelNeedModule`,
    `KernelModule` (the exe), `KernelWorking` (slots and running kernels;
    sent when the kernel starts and every second after), `KernelResult` (a
    `TaskResult` with the output, or the failure's reason and code), and
    `KernelBusy`. The terminal-command capsules of `REMOTE` stay kind 0, and
    the exec port refuses kind 1.
  - The node takes work only when its role gives it `CAP_EXEC` (a Tenant
    refuses: REFUSED), and runs one kernel per online CPU (more: BUSY).
  - Modules are cached in `/var/cache/mesh/<sha-256>.exe`: the system's in
    the ownership table, so no account there can change what runs for
    another node. The cache keeps at most 32 modules and 64 MiB, dropping
    the oldest ones not running. A copy is hashed again every time a kernel
    starts from it, under an image hold, so it can't change between the
    check and the load. A copy that doesn't match is fetched again. When
    several jobs ask for a module at once, the first copy to arrive is
    kept, and the others use it.
  - The kernel runs in a process of its own (`LaunchOptions::kernel`):
    - The loader starts it at the export, with the input in pages of its
      own, instead of at the entry point.
    - It has no abilities at all, whatever its manifest says, so no files,
      network, windows or mesh. It runs as nobody (`Actor::NOBODY`, no
      capabilities), with no console.
    - Its memory has a 256 MiB budget: image, stacks, input and
      allocations.
    - The node stops it (`kill_process`) past its timeout, and when the
      job's sender goes away: the connection closes or resets, or its
      heartbeats go unacknowledged for 10 s (a TCP timeout).
    - Exit code 0 is success. Anything else (a returned error, a fault's
      NTSTATUS) is KERNEL with that code.
    - Its start goes to the activity log as "mesh kernel X for node Y (no
      abilities)", with repeats counted, not repeated. Its exit doesn't
      take the desktop's focus.
- *The sender's side* (same file): jobs are driven a step at a time from
  `distributed::tick`, so no thread waits on a socket; an app's thread sleeps
  in `veil_mesh_wait` on the job's futex key.
  - Node choice: paired, alive, `CAP_EXEC`, with the most room in
    proportion to its slots. A node has 2 slots until its `KernelWorking`
    says how many it has.
  - A node is paused after a failure: 1 s after BUSY, 15 s after a failed
    connection (so new jobs don't wait on a node that has gone until its
    announcements time out), 30 s after REFUSED. A module a node couldn't
    run isn't sent there again for 5 minutes.
  - A node that says nothing for 5 s (it misses its heartbeats) has gone:
    NETWORK. Past the job's timeout plus 10 s: TIMED_OUT.
  - While data is moving on any mesh connection, `distributed::tick` stays
    with it for up to 6 ms (until nothing has moved for 1 ms), as the main
    loop otherwise moves one buffer a frame.
- *Roles*: every PC starts as a Controller, or in the role someone last
  chose for it. When two Controllers meet, the one that loses goes to the
  role it has when it isn't one: the last other role chosen for it, or
  Tenant, which takes no work. `MESH ROLE COMPUTE` there makes it help.
  - The mesh manager's role buttons act on the selected node; `MESH ROLE
    [role] [node]` does the same. Only the Controller may change another
    PC's role, and someone there accepts it.
  - The mesh keeps a Controller. One that takes another role first hands
    the role to a Tenant; with none, it's refused. The old Controller stays
    one until the new one announces itself (15 s at most, then it keeps the
    role), so a lost message can't leave the mesh without. If a Controller
    goes away for 15 s, the Tenant with the lowest id stands in, and gives
    way to any Controller that comes back.
  - The mesh size in an announcement settles a collision. A stand-in says
    0; a Controller someone chose adds 65536, so a new PC doesn't unseat it.
- *Gain*: `MESH GAIN n` (or the mesh manager) on a PC means work it gives or
  takes has to make a job n% faster; the default is any gain. The helper's
  own is in its announcements (capabilities, bits 16 up) and with its slots, and the higher of the two counts. The kernel
  keeps how long each kind of piece took on each node, against `here_ns` from
  the app's side (`VeilMeshJob`, optional). With a gain set and nothing known
  yet (or for 10 minutes), one piece goes to find out. If that looks worth
  it, as many go as the helper has room for, and their time decides: pieces
  share its cores and the network, so one alone looks too good.
  The gain is for the whole job (`pieces`, optional): work comes back a
  round at a time, so a job of few rounds gains less than a long one.
- *Sleep* (`net/mesh_sleep.rs`): `MESH SLEEP n` (or the mesh manager) makes a
  PC sleep (S3) after n minutes with nobody at it, no shared work, commands
  or file copies for others, no program keeping a CPU busy, and no sound.
  It's off by default. It warns 30 s before.
  - It only does so if it can be woken: a cable with a link, in a card that
    hears magic packets (HAL_DESIGN.md), and a paired PC that is up. So the
    last PC awake stays awake.
  - If it wakes within 20 s twice in a row with nothing asking it to, it
    stays up until `MESH SLEEP n` is given again.
  - Before any sleep a PC sends a signed `NodeSleep`: an announcement, then
    whether work may wake it (`MESH SLEEP` is set) and its cards' MACs. The
    others drop it from the mesh at once (a Tenant may stand in for a
    Controller) and keep it as asleep, in `mesh.cfg` too, until it's heard.
  - `mesh_kernel::submit` wakes a sleeper the work would go to (its gain and
    capabilities are known), if the job takes 10 s or more here, or jobs have
    kept coming for 4 s. The job starts here meanwhile: the app's side asks
    again as it goes, so the pieces left when the PC is up are shared.
  - `MESH WAKE name`, naming it in a command (`EXEC`...) or clicking it in
    the mesh manager wakes it too. A packet goes out each second, for 45 s at
    most; then work leaves it alone for 5 minutes.
  - A magic packet isn't signed: anyone on that cable's network can wake the
    PC, and nothing more.
  - On the test PC waking took 17 to 22 s until it was heard, so a short job
    is over before it can help, unless the app waits (`veil_mesh_prepare`).
    5 s of that was the other PC asking DHCP again, as its link drops when
    the sleeping card changes speed; it now keeps the address it had made up.
- *Policy*: `MESH SHARE ASK|ALL|OFF` (or the mesh manager), kept across
  restarts; until it's set, `MESH_OFFLOAD_POLICY` (default "ask"), whose
  "disabled" always holds. Under "off" nothing leaves. Under "all" every app
  with `mesh` may send.
  Under "ask", the first piece an app tries to send shows a notification
  naming the command, `MESH ALLOW <app id>`. It lets that app's work go to
  paired nodes from then on, and `MESH DENY <app id>` takes it back. From
  someone who isn't an administrator, or with `ONCE`, it lasts until the
  machine restarts. It's for the exe that asked (its hash), as another program
  could claim the same id; an installed package's exe may change, its id being
  pinned to its developer's key. These settings and the role are in
  `/etc/keys/mesh.cfg` (`net/mesh_config.rs`), which only the kernel reaches.
  Both need someone signed in at the machine, not a remote shell, and
  both go to the security log. Until then the app's pieces run here.
  `MESH JOBS` shows the jobs going out, each node's load, the kernels
  running here, the policy and the apps that asked.
- *Checked* with three QEMU VMs (2 CPUs each, TCG) and
  `storage/tests/mesh_test.exe` (`sdk/tests/mesh_test`). A is the sender;
  B and C are paired with A and set to Compute.
  - The test computes 24 pieces on A's crew alone, then twice with
    `for_each_mesh`, and compares every piece.
  - Under "ask" with no `MESH ALLOW`: no piece left A, and every piece
    matched.
  - Allowed: 13 and 12 of 24 pieces ran on B and C (7.8 s and 7.7 s,
    against 15.2 s on A alone). Every output matched, with the same
    digest. Each node received the module once.
  - C killed (QEMU stopped) during the first mesh run: its two jobs in
    flight failed NETWORK after 5.3 s and ran on A, and no more went to C.
    The run finished in 9.7 s, and the second used B alone. Every piece
    matched.
  - A killed (QEMU stopped) while B ran two 50-second pieces: B noticed
    11 s later (the 10 s TCP timeout), stopped both kernels and freed their
    memory, instead of running them to their 60 s deadline.
- *Left as they are*:
  - The module is the exe alone. An app whose kernels need its own DLLs
    gets MODULE from the node, and those pieces run here.
  - A kernel that fails on a node (KERNEL) runs again here, to give the
    app the kernel's own result. That costs the run twice.

### 6. VSH-driven apps

Each native app that opts in gets **its own VSH interpreter**, not the shell's
`GLOBAL_ENGINE`. Its host (`AppHost`, implementing `vsh_lang::Host`) reaches
that app's own windows freely. Anything beyond them (a notification, launching
another app, the clipboard, opening a file) is a host function the script can
call **only if the app declared the matching ability** (§7), and every such
call is written to the activity log (§7). The desktop and other apps' windows
stay out of reach.

- **Where scripts come from**: `ui.vsh` shipped in the app package (the app's
  default look and layout), then the user's override
  (`/home/<user>/apps/<app id>.vsh`, decided in N3) if present, loaded after it, so the user wins.
  Same limits as the shell: bounded steps, bounded recursion.
- **What a script controls**:
  - *Theme and fonts*: the app inherits the system `THEME` object; the script
    can `set APP_THEME = {...}` with any subset of the theme contract keys
    (`background`, `accent`, `font_family`, `font_size`, `border_radius`, ...).
  - *Window shape*: `set WINDOW_SHAPE = { radius: 12 }` (rounded),
    `{ radii: [12, 12, 0, 0] }`, or `{ mask: "shape.png" }`; plus
    `WINDOW_FRAME = "system" | "none" | "script"` (with `"script"` the title
    bar and buttons are elements the script adds).
  - *Elements inside the app*: the same `element.panel/row/button/label/...`
    model the shell uses, rendered by `ui_runtime` into the app's window
    instead of onto the desktop.
- **Talking between app and script** (both directions, through the kernel):
  - app → script: `veil_ui_set(window, "name", value)` writes a script
    variable; live properties that read it update on their own (this is how
    `ui_runtime` already works: variable writes trigger re-evaluation).
  - script → app: handlers call `emit("event_name", payload)`; the app reads
    events with `veil_ui_next_event(window, &mut ev)` (blocking or polled).
  - an app can also draw into a `canvas` element itself (a shared pixel
    buffer), for content VSH can't describe (a game view, an image editor).
- **Kernel work needed**:
  - `DesktopWindow` gains a shape (per-corner radii or a mask) used for
    painting, the shadow, hit-testing (clicks outside the shape fall through)
    and the compositor's damage tracking.
  - The frame painter reads a per-window theme override instead of only the
    global `ACTIVE_THEME`.
  - `ui_runtime` instances get a target: desktop (today) or a window's
    content area.
  - A `canvas` element kind.

**As built in N3** (2026-12-13):

- *Calls* (ABI 1.2): `veil_ui_open(spec, &window)` (needs `ui.script`; a
  `VeilWindowSpec` gives the content size, 0 for 480 x 360, and a title, ""
  for the app's name), `veil_ui_close`, `veil_ui_set(window, name, len,
  &value)` (a `VeilValue`: none, bool, int, float or a string up to 64 KiB;
  `THEME` and `APP_THEME` can't be set this way), `veil_ui_next_event(window,
  &event, timeout_ms)`, `veil_ui_reload`, `veil_ui_canvas_info` and
  `veil_ui_canvas_present`. An app has at most 16 windows. The Rust `veil`
  crate wraps them as `veil::ui::Window` and `veil::ui::Event`.
- *Events* (`VeilUiEvent`, 1144 bytes, `size` set by the caller):
  - `EMIT`: a script's `emit(name[, value])`.
  - `CLOSE`: the close button. The app decides whether to close; a second
    press while that event is still unread ends the app.
  - `CANVAS`: a canvas's size, once it has one and on every change.
  - `POINTER`: press, drag or release on a canvas, in its own pixels; drags
    are merged, and once a press lands on a canvas it keeps the pointer
    until release.
  - `KEY`: a character, or a key's name (`left`, `page_up`, `f5`...).
  - `KEY_DOWN`, `KEY_UP` (ABI 1.15): the key itself, for a window that asked
    ("As built in ABI 1.15").
  - `ERROR`: a script's error, also written to the kernel log.
  - `RELOADED`.
  
  A window queues at most 256 events. Past that they are dropped, and the
  next event read carries `VEIL_UI_EVENT_LOST`. A name or text cut to fit
  carries `TRUNCATED`. A reader sleeps on the window's event count
  (`sched::futex`), with no polling.
- *Scripts*:
  - Each window has its own interpreter and element tree
    (`ui_runtime::Shell::for_window`, `src/native/ui.rs`). It loads the
    manifest's `ui` scripts, which must be inside the app's folder, then the
    user's override `/home/<user>/apps/<app id>.vsh`, which needs
    `ui.user_script`; without it the override is skipped and the refusal
    logged.
  - The app's variables are written again after the scripts load, then
    `on_event start` runs.
  - Imports work from the app's folder, `/THEMES` and the user's apps
    folder.
  - Host functions: `time`, `print` (kernel log), `emit`, `destroy`, and
    `notify(title, text)` (needs `ui.notify` and is logged). Nothing else
    outside the window is reachable.
  - Element kinds are the shell's plus `canvas`.
  - Handlers run on the GUI loop, at most 16 per window per frame, each
    with the shell's step limit. Loading and `start` run in the app's own
    `veil_ui_open` / `veil_ui_reload` call.
- *Theme*:
  - `THEME` is the system's, with every `set APP_THEME = {...}` laid over
    it in order. So the override changes only the keys it names. The
    system's is one built from the palette in use, with the shell's THEME
    laid over it (fixed in N4: the shell's contract has no `titlebar`,
    `titlebar_text`, `accent_press`, ..., which an app window then lacked
    while a shell theme was set).
  - Accepted keys are the palette colours plus `surface_sunken` and
    `on_accent`, `border_radius` (0–64), `font_family` and `font_size`
    (4–128). `high_contrast` stays the system's.
  - The window's frame (title bar, border, buttons) takes the same colours
    (`DesktopWindow::palette`).
  - A system theme change reaches open windows (`THEME_GEN`).
- *Canvas*:
  - The app presents straight-alpha BGRA (`VEIL_PIXEL_BGRA8`). The kernel
    **copies** the part that fits the canvas and premultiplies it.
  - This differs from the "shared pixel buffer" above: a copy needs no
    page sharing with the compositor, and the app can reuse its buffer at
    once.
  - An app's canvases hold at most 4M pixels together.
  - A reload empties them, and the app is told their sizes again.
- *Keyboard*: Tab and Shift+Tab move between the window's elements.
  While one has the focus, the arrows, Home/End, Enter and Space are
  theirs; otherwise every key is a `KEY` event.
- *Manifest*: the header's reserved word is now `flags`.
  `VEIL_MANIFEST_NO_CONSOLE` (veilpack's `console = false`, ABI ≥ 1.2)
  means the app gets no console window. An unknown flag is refused.
- *Terminal*: `APPUI` lists the app windows (elements, unread events,
  `APP_THEME` keys). `APPUI RELOAD <app id, its last part, or a window
  number>` loads their scripts again. `CP <from> <to>` copies a file, for
  example to start an override from one an app ships.
- *Sample*: `sdk/tests/ui_demo` (Rust). Its window, `storage/tests/ui_demo/`
  with `ui.vsh` and `example_override.vsh`, is defined entirely by
  `ui.vsh`: a title, a live `Count` label the app writes, three buttons
  that `emit`, a canvas the app draws in and dots where it is dragged, and
  a status line. Checked in QEMU:
  - the buttons, drawing, `c` to clear, named keys and maximising (the
    canvas is resized and redrawn) all work;
  - `CP /tests/ui_demo/example_override.vsh
    /home/tester/apps/org.veilos.tests.ui_demo.vsh`, then `APPUI RELOAD
    ui_demo`, changes the window's colours, title bar, corner radius and
    font (Cascadia Mono to Poppins 16), keeping the count;
  - the close button ends the app with code 0.

**Built-in apps in such windows** (2026-12-29, `src/native/builtin.rs`):

- A built-in app's window can be made the same way: `ui.vsh` in
  `/system/apps/<app>`, `APP_THEME`, the user's override
  `/home/<user>/apps/<app id>.vsh`, `APPUI RELOAD`. Its program is a Rust
  object in the kernel (`Program`) rather than a process: the ABI has no
  calls for what these apps do (terminal commands, folders, the mesh).
- The program writes the scripts' variables, runs their `on_event` blocks
  and hears what they `emit`. It paints the `element.canvas`es it names as
  its views itself.
- `set APP_OPTIONS = {...}` sets how the app behaves (each lists its own);
  scripts read them as `OPTIONS`. What is changed in the window is kept in
  `/home/<user>/apps/<app id>.options.vsh`, loaded before the override.
- *Fallback*: a mistake in the user's files is said in a notification, and
  the window opens without them. If the shipped scripts can't make the
  window, the app opens the plain one it always had.
- *The Terminal* (`src/userland/terminal_app.rs`,
  `storage/system/apps/terminal/`) is the first: tabs, terminals side by
  side, zoom, wrapping. `example_override.vsh` next to its `ui.vsh` is one
  to start from.
- *The File Manager* (`src/userland/files_app.rs`,
  `storage/system/apps/files/`): the bars, buttons and switches are the
  script's; the list, the places, the address and the file name are views
  painted by the same code as the plain window (`apps.rs`, `Part`), so
  drag and drop, Undo and protected files work alike in both. Its options
  are in `ui.vsh`'s header: `style` ("unix" or "windows"), `hidden`,
  `sidebar`, `icons`. The first rule in `icons` that fits a file names its
  icon or picture and colour (`src/gui/icon_rules.rs`); "Change icon..."
  writes them. The desktop goes by the same rules.
- *Settings* (`src/userland/settings_app.rs`,
  `storage/system/apps/settings/`): every page is the script's. The program
  gives it the settings (`now`) and lists, and changes one when a button
  emits its name; `ui.vsh`'s header has the contract. The plain one it falls
  back to, also in safe mode, is the shell's panel (`/SETTINGS.VSH`), which
  the shell builds when `settings_window(page)` says the window can't be
  had. A theme or accent chosen here reaches the shell as
  `on_event look_changed`.
- *Scrolling and wrapping* (apps' windows): a column with `scroll: true`
  keeps its children's heights and scrolls when they don't fit, by wheel,
  its bar, or the keyboard focus moving into it (`Win::scroll` for a
  program's own keys). The bar is drawn in the column's right padding, so
  leave at least 14 there. A label with `wrap: true` takes as many lines as
  its text needs. Not done: a canvas view in a scrolling column isn't cut
  off at its edge, and the shell has neither.
- *`border_radius` is live* since 2026-12-29, as colours are: a theme
  change rounds what is already there.
- *Open and save windows*: the ones Windows programs ask `comdlg32` for are
  the File Manager's window too (WIN32_DESIGN.md, A8), so an override
  restyles both.
- *Keys held*: a program hears of a key or a press in the next frame, when
  Ctrl, Shift or Alt may be up again. `builtin::held()` says what was held
  with it.
- *Sizes*: an element sized in percent, with a `min_width` (`min_height`),
  gives way down to that minimum when its row (column) is full, in shells
  and apps too: a "100%" address box takes what the buttons leave.

**As built in N4** (2026-12-16):

- *Shapes* (`src/gui/shape.rs`): `DesktopWindow::shape` is a rectangle,
  rounded corners (a radius each, at most 256 and half the shorter side) or
  a mask (one alpha byte a pixel). A maximized window is a rectangle,
  whatever its shape (`effective_shape`). One without a shape of its own has
  `/LOOK.VSH`'s corners, unless its app draws its whole window.
- *Painting*: the window is drawn as any other, chrome then content. Before
  that, the pixels under the parts the shape covers only partly are kept:
  the four corner squares of a rounded window, or all of a masked one.
  After it, those parts are blended with them by coverage, so the edge is
  smooth and the cut-away parts show what is behind.
  - Coverage of a rounded corner is 4×4 samples a pixel, in integers.
  - A mask's shadow is the shape itself, offset 4 px right and down, so it
    shows inside its holes. Any other window's is soft and falls round it
    (since 2026-12-31: `window` in `/LOOK.VSH`, `gui/look.rs`), as far as
    `look::shadow_margins` says.
  - With the desktop's frame, the 1 px border is drawn along the curve:
    the ring between the shape and the shape 1 px in.
- *Damage*: every frame the desktop is redrawn from the wallpaper up and
  committed whole (`main.rs` `gui_refresh_task`, `paint_desktop`), so the
  pixels kept under a window are always the current frame's. A shaped
  window moved, resized or closed leaves nothing behind, with no damage
  rectangles to keep. If the compositor ever redraws only damaged areas, a
  shaped window's damage is its rectangle plus the shadow's 4 px. (It does
  now: `DesktopWindow::bounds` is the window with its shadow.)
- *Hit-testing*: a point inside the rectangle that the shape covers less
  than half of isn't the window's. `hit_test` says None, and the click,
  the hover and the drop go to what is under it. The resize edges outside
  the rectangle stay as they are.
- *Frames*: `DesktopWindow::scripted_frame` means no title bar, border or
  buttons from the desktop. The content is the whole window
  (`content_rect`), which keeps its taskbar button, focus, Alt+F4, resize
  edges (inside the rectangle) and tiling. A drag keeps up to a title bar's
  height of its top on screen (`grip_height`).
- *Scripts* (`src/native/ui.rs`):
  - `set WINDOW_SHAPE = { radius: 12 }`, `{ radii: [tl, tr, br, bl] }`,
    `{ mask: "shape.png" }`, or `"rect"` / `none` / `{}`.
  - A mask is a PNG from where the app's scripts may import (its folder,
    `/THEMES`, the user's apps folder). It is at most 1024 × 1024 and 8 MB,
    8 bits a channel. Its alpha is used, or its brightness if it has none.
    It must cover some pixel.
  - A masked window is the mask's size and is not resized: no resizing,
    maximizing does nothing, and tiling moves it into a tile at its own
    size, centred. It never has the desktop's frame.
  - `set WINDOW_FRAME = "system" | "none" | "script"`. `none` and `script`
    are the same for the desktop. `script` says the script draws a title
    bar.
  - Both are kept as the window's `look` and given to its `DesktopWindow`
    with no window locked, as the palette is: at open, after a reload, and
    in `pump` when a handler changes them. A reload starts from a plain
    rectangle with the desktop's frame. At open, the window is sized from
    the content size asked for: the frame added to it, nothing added
    without one, or the mask's size.
  - New snapshot property `drag_window: true`: a press on such an element,
    or inside one, drags the window as a title bar does (a double press
    maximizes or restores). It doesn't when an element on the way has
    `on_click` (a button in the bar) or is a canvas
    (`Shell::drag_area_at`, `DesktopWindowManager::begin_drag`).
  - New host functions `window_close()` (as the close button: the app
    gets `CLOSE` and decides; a second one while that is unread ends it),
    `window_minimize()` and `window_maximize()` (maximize or restore). They
    run once the window's lock is let go.
  - New globals: `WINDOW_TITLE`, and `WINDOW_MAXIMIZED`, written when it
    changes, so live properties follow (a maximize button's label). An
    app's `veil_ui_set` can't write these, `WINDOW_SHAPE` or
    `WINDOW_FRAME`.
- *Sample*: `sdk/tests/shape_demo` (Rust). It opens two windows on two
  threads from one `ui.vsh`, told apart by `WINDOW_TITLE`:
  - "Rounded": 16 px corners and a title bar its script draws, with
    `drag_window` and its own minimize, maximize and close.
  - "Masked": the outline of `mask.png`, a disc with a hole
    (`make_mask.py`).

  `system_frame_override.vsh`, as the user's override, gives "Rounded" the
  desktop's frame with only its top corners rounded. Checked in QEMU:
  - both windows draw with smooth edges and shaped shadows, and their
    buttons count clicks;
  - a click inside the mask's hole reached the File Manager under it and
    raised it;
  - dragging either window (by the script's title bar, or by the disc)
    left nothing behind;
  - the script's maximize button maximized the window, which was then
    square, its label changed to `v`, and restore brought it back;
  - minimize, the taskbar, and close all work, and closing both ends the
    app with code 0;
  - Win+Up moved the masked window to the tile above at its own size;
  - with the override, the border follows the rounded top corners and the
    desktop's close button closes the window;
  - `ui_demo` is unchanged.

**Left for later** from this section: a bitmap the app shares instead of
copies, which could come with the GPU path (WDDM). Resize grips inside the
corners of a rounded window are the rectangle's, partly in the cut-away
part.

### 7. Abilities and security

**Abilities are declared up front.** Every ability an app may use is listed
in its manifest (§2). The kernel reads the list when the process starts,
shows it to the user on first launch (and again if an update adds one), and
fixes it for the life of the process: a call needing an ability that wasn't
declared is refused, in Performance Mode too, and logged. An app can drop
abilities at run time but never gain one. So what an app *could* do is known
before it runs, which is what makes unwanted behaviour easy to spot.

| Ability | Lets the app | Default |
|---|---|---|
| `crew` | create crews, pin threads | granted |
| `crew.all_cpus` | use CPU 0 / every CPU | granted in Performance Mode, asked in Security Mode |
| `mesh` | submit mesh kernels | asked, and only with paired nodes and `MESH_OFFLOAD_POLICY` ≠ `Disabled` |
| `ui.script` | load `ui.vsh` | granted |
| `ui.user_script` | let the user's override script apply | granted (the user owns their machine) |
| `files.*`, `net.*` | as the existing `Capability` bits | as today |

| `hw.inspect` | list the individual devices behind the logical ones, with vendor and model (§9) | granted, logged (a detailed device list can identify a machine) |
| `ui.notify`, `ui.launch`, `ui.clipboard` | script or app actions outside its own windows | asked |
| `sound.play` | play sound (ABI 1.15) | granted |

These become new `Capability` bits in `security/capability.rs`, checked in the
native dispatcher. The syscall filter in `Process::handle_syscall` already
runs first, so sandbox policy applies to native calls with no extra work.

**Activity log.** Every action outside the app's own windows and memory
(abilities used: files outside the app's folder, network, mesh submissions,
notifications, launches, clipboard), whether the app's code or its VSH script
did it, gets a line in `/etc/log/apps.log`: time, user, app, ability, target
(the file, host or app), allowed or refused. Repeats of the same action are
counted on one line rather than flooding the log. Refusals also go to the
security log through `security::access::seclog`, next to sign-in and
permission events. A terminal command (`APPLOG <app>`) and a VSH call let the
user read an app's history.

### 8. Windows programs: the bridge

**Decided: Windows programs can opt in**, at more overhead than native apps.

- A Windows exe links `veil.dll` like any other DLL and gets a manifest from
  `veilpack` (the PE format is the same, only the subsystem value stays
  Windows). Without a manifest it can't use any native call.
- `WindowsSubsystem::handle_syscall` sends the `VEIL_BASE` block to the native
  dispatcher, with the same ability checks and logging.
- What it can use: crews, mesh, system info, and native windows it opens
  through `veil_ui_*`. Its Win32 windows (HWNDs) stay Win32: VSH doesn't
  reach into them.
- The overhead, and why native is recommended: the program still runs on the
  Win32 layer for everything else (its files, its message loop, its
  graphics), its crew workers coexist with threads the Windows CRT and
  thread pool create, and data passed between Win32 and native calls has to
  be converted by the program.

**As built in N7** (2026-12-17):

- *Packing*: `veilpack pack --windows PROGRAM.exe --manifest veil.toml -o
  OUT.exe` adds the same read-only `.veil` section a native app has, and
  leaves the program a Windows one (subsystem 2 or 3) with its Windows
  imports. Only its `veil.dll` imports are checked, against the ABI.
  `console` and `dlls` are refused in its `veil.toml`: its console comes
  from its PE subsystem, and its DLLs are found as on Windows.
  `veilpack check` recognises such a program.
- *Loading* (`exec/loader.rs` `windows_app`): a Windows program with a
  `.veil` section has its manifest read with the native app's parser and
  ABI-version check, and abilities fixed for the mode it starts in. A bad
  manifest, or two `.veil` sections, refuses the start, as for a native
  app. Its start and end go to the activity log under its id.
- *Dispatch*: `WindowsSubsystem` now holds `bridge: Option<VeilSubsystem>`
  (`VeilSubsystem::new_bridge`). Every number in the `VEIL_BASE` block goes
  to it first, through the same dispatcher, pointer checks, ability checks
  and log as a native app's. The syscall filter in `Process::handle_syscall`
  still runs before both. Without a manifest every native call gets
  `VEIL_DENIED`. That is logged under the program's file name ("refused
  native call veil_sys_version (a Windows program without a manifest)"),
  goes to the security log, and is shown once per process. On exit, the
  bridge closes its app windows and calls off its mesh jobs, as for a
  native app.
- *What it gets*: memory (veil.dll's crew and mesh code needs it; the
  allocations are in the same VAD as `VirtualAlloc`'s), threads and crews,
  wait/wake, topology and the clock, `veil_exit`, app windows
  (`veil_ui_*`), and the mesh calls.
  - Files and the console stay Win32's: `veil_file_*` and
    `veil_console_write` answer `VEIL_NOT_IMPLEMENTED`, and `veil_sys_has`
    says 0 for them.
  - Mesh pieces run on this machine. A declared `mesh` ability is still
    checked (and logged when missing), then `veil_mesh_submit` answers
    `VEIL_RUN_LOCALLY`, so `for_each_mesh` runs every piece here. A node runs
    a kernel in a native process with no abilities. A Windows exe needs the
    whole Win32 layer, whose NT calls abilities don't limit, so it can't run
    on another machine under the same guarantee, and it isn't sent.
  - `veil_exit` ends the program as `TerminateProcess` does, and
    `veil_thread_exit` ends a thread as `TerminateThread` does: no
    `DLL_THREAD_DETACH`, and ntdll keeps the thread's TLS array. The crew
    runtime never calls it; a thread that returns from its entry ends
    through ntdll like any other.
- *Threads*: a Windows process's thread entry stays ntdll's
  `RtlUserThreadStart`, which now takes a third value and calls
  `start(param, extra)`. CreateThread's threads get 0, which their
  one-argument routine never reads. A crew worker or `veil_thread_start`
  thread gets `entry(arg, worker)`, the same three values `VeilThreadStart`
  takes. So a bridged worker gets its TLS from the template and
  `DLL_THREAD_ATTACH` goes to every module, as for any thread of the
  program, and the kernel copies no TLS blocks for it (`native/thread.rs`,
  `tls` off). Before this change the kernel would have started workers at
  `RtlUserThreadStart(entry, arg)`, losing the worker number.
  `storage/system/ntdll.dll` was rebuilt for this on Linux with `lld-link`.
  The same source built there differs from the committed DLL only in its
  timestamps and debug id, so the rebuild carries this change alone.
- *Checked* in QEMU (4 CPUs, TCG) with `sdk/tests/win_bridge`, a Windows
  console program in C, no C runtime. It imports `kernel32.dll` and
  `veil.dll`, has static TLS (`__declspec(thread)`) and a TLS callback, and
  declares only `crew`.
  - `win_bridge.exe` passed all 14 checks:
    - the bridge answered (ABI 1.3), and `veil_sys_has` said yes to crews
      and no to files; `veil_file_open` said `VEIL_NOT_IMPLEMENTED`;
    - a crew of 3 ran on CPUs 1 to 3 (CPU 0 is left out without
      `crew.all_cpus`), over 4 million items, with the same result as one
      thread;
    - every piece saw its own initialised TLS, and the program heard
      `DLL_THREAD_ATTACH` 4 times (3 workers and a Win32 thread);
    - a CreateThread thread ran alongside and returned the right value;
    - `veil_mesh_submit` was refused with `VEIL_DENIED`, and logged;
    - the crew shut down.
  - `APPLOG org.veilos.tests.win_bridge` shows its start (abilities:
    crew), the refusal and its end.
  - `win_bridge_bare.exe` (no manifest) was refused its first call and
    exited with 42. `APPLOG win_bridge_bare.exe` shows the refusal.
  - Regressions: `w6thread.exe` (threads, TLS, `_beginthread`, suspended
    threads) matches its Windows output on all 29 lines with the new
    ntdll, and `crew_bench_c.exe` (native) passes with a 3.2× best
    speedup on 4 workers.
- *Not checked yet*: app windows (`veil_ui_*`) opened by a Windows program.
  The calls are the same and `native/ui.rs` assumes nothing native-only,
  but no test opens one from a Windows program.

### 9. Seeing the real hardware ("peering through the smoke")

**What Windows programs see.** The HAL's rule (`HAL_DESIGN.md`, Proposed
architecture) is that software sees **one device per class**: one logical
GPU, one CPU, one block of memory, built from every device in the machine,
so a Windows program written for "the GPU" can't restrict itself to one card
and leave the others idle. Where that stands today:

- *CPU*: already one. Windows programs get `NumberOfProcessors` = every
  online CPU (`exec/loader.rs`), and their threads are spread over all of
  them.
- *Memory*: already one block. VEILOS has no NUMA nodes and reports none.
- *GPU*: `lgpu` is the logical GPU, with CPU cores as its only backends so
  far. Real GPUs of different makes as backends are the HAL's
  [several-GPU plan](HAL_DESIGN.md#several-gpus-of-different-makes-planned)
  (MG1–MG4), on top of WDDM W5–W7, none of it built yet. One limit carries
  over to here: a vendor's driver produces commands only its own GPU can run,
  so work is split **above** the vendor drivers, in VEILOS's own runtimes and
  job formats. A program that calls a vendor's own API (CUDA on Windows)
  talks to that vendor's devices directly; the single logical GPU covers the
  APIs VEILOS implements (D3D, OpenGL, Vulkan loader, `lgpu` jobs).
- The logical devices are made of **local** hardware. Mesh nodes add
  compute only through mesh kernels (§5), never as memory or a GPU inside a
  Windows program: a network can't stand in for RAM or a PCIe bus.

**What a native app can do instead.** Ask what is behind the logical
devices, and say what it wants:

- **`veil_hw_list(class, &mut out)`** (ability `hw.inspect`): every device
  behind a logical one, each with: class (CPU core, GPU, memory),
  vendor and model, generation, features (compute APIs such as CUDA, ROCm,
  oneAPI, Vulkan compute; hardware ray tracing; video encode/decode), memory
  size, measured speed (the per-backend shares `lgpu` already has to learn,
  HAL MG2), and power class (efficient / balanced / performance). For CPUs:
  which cores are performance or efficiency cores (CPUID leaf 0x1A) and which
  share a core (SMT) or a cache. Without the ability an app can still place
  itself (below), it just can't read the list.
- **`veil_hw_place(&request) -> device set`**: a request has
  - an **objective**: `performance`, `efficiency`, `balanced` or `default`;
  - **requirements** (the request fails if nothing matches): e.g.
    `vendor = nvidia`, `feature = raytracing`;
  - **preferences** (used if possible, ignored if not): the same filters, in
    order;
  - a **spread**: `all` (every matching device, work split between them) or
    `one` (the single best match).

  "Every NVIDIA GPU, CUDA and ray tracing, all of them" is
  `require vendor=nvidia, feature=cuda+raytracing, spread=all`. A background
  app is `objective=efficiency`: efficiency cores, the low-power GPU.
- **Using a device set.** Crews (§4) take a CPU set (pin workers only to the
  cores in it); GPU jobs and native graphics submitted to a GPU set are split
  across its devices by `lgpu` with shares by measured speed (HAL MG2); a set
  with one device is just that device.
- **Placement in the manifest.** An app can state its default placement in
  `veil.toml` (`placement = "efficiency"`) so it starts in the right place
  before running any code.
- **The user wins.** The user's VSH policy can override any app's placement
  (per app, like Windows' per-app graphics preference, `WDDM_DESIGN.md`
  "Choosing a program's GPU"), and Performance Mode can reserve the fastest
  hardware for the focused app. A placement request is a request: the kernel
  answers with the set it actually granted, which may be smaller.
- **Changes while running.** A GPU hot-plugged in or out (HAL 7F), or a
  device put to sleep, changes what a set holds. The app gets an event
  (`veil_hw_next_event`) and its next job uses the new set; `lgpu` already
  has to move work off a backend that disappears.

**What "efficient" needs to be real.** Sending light work to a low-power GPU
only saves power if the others sleep while idle: that's runtime power
management for bound devices (HAL 7G covers only unbound ones) and WDDM's GPU
power calls. Efficiency cores need the CPU's hybrid information, which no
VM in QEMU exposes, so that part is tested on a real hybrid CPU.

**GPU programming in a native app: VEILOS's own compute API (decided).**
Vendor APIs such as CUDA, OptiX and ROCm are Windows libraries
(`nvcuda.dll` etc.) that call `kernel32` and the D3DKMT interface, so a
native-only app can't load them, and each only ever reaches one vendor's
cards. Instead VEILOS provides **a native compute and ray-tracing API that
works on every vendor's hardware**:

- The app writes its GPU kernels and ray-tracing work once, for VEILOS's API.
  VEILOS runs them on each vendor's driver itself, through the driver's
  Vulkan or D3D12 path, which VEILOS hosts (WDDM W6–W7), and on CPU cores
  through `lgpu` where that helps (HAL MG2).
- Placement (above) decides where: one GPU, every NVIDIA card, or every GPU
  of any make plus the CPUs. "Give me NVIDIA" is a preference about speed or
  features, never the only way the app can run.
- This follows the OS's principle of using all the hardware the user has
  rather than limiting a program to one vendor's devices.

Not chosen: a separate Windows-mode helper process for CUDA code, and an
exception letting native apps load vendor libraries (which would break
decision 2). Existing CUDA programs still run as Windows programs.

The API's design (kernel language or intermediate format, memory model,
ray-tracing scene format) gets its own plan when the GPU work reaches it.

**As built in N8, the CPU part** (2026-12-17):

- *ABI 1.4.* Three calls in a new area (`HW`, 0x0900):
  `veil_hw_list(class, out, capacity, count)`, `veil_hw_place(request,
  granted)` and `veil_hw_placement(class, out)`, with `VeilHwDevice`,
  `VeilHwFilter`, `VeilPlaceRequest` and `VeilPlacement` (`veil_abi`, the
  generated `veil.h`, and `veil::hw` in the Rust SDK). The device record is
  one shape for every class: class, index (its bit in a device set), power
  class, flags, features, memory, clock, generation, then the CPU fields
  (APIC id, package, core, thread, SMT, L2 and L3 siblings and sizes),
  vendor and name. Only `VEIL_HW_CPU` is answered; `VEIL_HW_GPU` is
  `VEIL_NOT_IMPLEMENTED` until GPUs are listed. A request has the objective,
  one requirement filter, up to four preferences (`VEIL_PREFER_MAX`) and a
  spread; a filter narrows by device set, power class and features.
- *What each CPU is* (`arch/cpuinfo.rs`): every CPU describes itself, by
  CPUID run on that CPU, as it starts: core type from leaf 0x1A where
  CPUID.7:EDX[15] says the CPU is hybrid (0x20 efficiency, 0x40
  performance); L2 and L3 size and sharing from leaf 4 (Intel) or
  0x8000001D (AMD with TOPOEXT); SMT siblings from the APIC id split leaf
  0x1F/0x0B gives. Features are what a program can use: AVX and AVX-512
  count only where VEILOS saves their registers (XCR0). AMD's mixed
  Zen/Zen-c parts report no core type this way and count as one kind.
- *Placement* (`native/hw.rs`): an app's placement is a CPU set. Its
  unpinned threads start on the least busy CPU of it
  (`Process::placed_cpus`, `nt::process::start_thread`, so the main thread
  too, and a bridged Windows program's CreateThread threads); the CPUs it
  may pin to, which `veil_sys_topology` reports as `allowed` and veil.dll's
  crew runtime builds its workers from, are the set; a pin outside it is
  refused and logged. The manifest's `placement` is applied before the app
  runs; "default" with no user rule means no placement (every CPU but 0, as
  before). `performance` and `efficiency` take the cores of that kind, and
  on a CPU without both kinds keep every core with
  `VEIL_PLACE_NO_SUCH_KIND`; `balanced` and `default` are the same CPU set
  today (they differ only once GPUs are placed). CPU 0, where the desktop
  runs, is in a set only with `crew.all_cpus` or when the user puts it
  there. Threads never move once started, so a new placement applies to
  threads started after it; a running crew keeps its workers until
  `veil_crew_shutdown`.
- *The user wins*: `APP_PLACEMENT` in the user's VSH (`user.vsh`; in
  `/config.vsh` for everyone) is a list of `{ app, placement, cpus }`
  (`cpus` like `"2-3"`). Its CPUs are the only ones the app's own requests
  are chosen among, and its objective replaces the app's; the answer says
  `VEIL_PLACED_BY_USER`. The main loop copies the list out of the script
  engine whenever it changes (`hw::poll_policy`), because a script that
  starts a program holds the engine's lock while the loader runs.
- *Seen by the user*: `HW` in the terminal lists the CPUs (kind, package,
  core, thread, SMT, caches, features), `HW APPS` the placed apps and the
  rules, and the activity log (`APPLOG`) has the placement on the app's
  start line and each `veil_hw_place` ("placed on CPUs 2-3 (efficiency, by
  the user's APP_PLACEMENT)"). `veil_hw_list` is logged as hw.inspect.
- *Testing without a hybrid CPU*: QEMU's CPU models (TCG, as here) report
  no core types, so `HW SIMULATE <cpus>`
  (administrators) marks CPUs as efficiency cores and the rest as
  performance cores for placements made after it. Everything built from
  that map is flagged `SIMULATED` (`VEIL_HW_SIMULATED`,
  `VEIL_PLACE_SIMULATED`, the log line).
- *Verified* (QEMU, `-cpu max,vendor=GenuineIntel`, 4 CPUs as 2 cores of 2
  threads): `HW` and `veil_hw_list` give SMT pairs 0-1 and 2-3, L2 per core
  and L3 shared by all four. `sdk/tests/hw_place` (manifest `efficiency`,
  abilities crew and hw.inspect) passed every check in three runs: with no
  hybrid cores (placed on CPUs 1-3 with "no such cores"); under
  `HW SIMULATE 2-3` (first thread, unpinned threads and crew on CPUs 2-3, a
  pin to CPU 1 refused, `performance` moved new threads and a restarted crew
  to CPU 1); and under the user's rule `placement: "performance"` (every one
  of its requests, efficiency included, answered with CPU 1 by the user,
  a pin to CPU 2 refused "outside the CPUs the user placed it on").
  `crew_bench_c`, whose manifest asks for every CPU, CPU 0 included, ran
  under the user's rule `cpus: "2-3"` with `allowed` 0xc, a crew of 2 and
  work on CPUs 2 and 3 only (1.92x on 2 workers); `win_bridge.exe` (no
  placement) still passed with its crew on CPUs 1-3.
- *Not verified*: core types on a real hybrid CPU (CPUID leaf 0x1A): the
  "efficiency app on efficiency cores" result above is with simulated
  kinds; the same placement code runs on real ones, but the leaf 0x1A
  reading itself has only been checked against Intel's documentation, not
  run on a hybrid PC. `veil_hw_next_event` (devices changing while an app
  runs) and everything GPU are not built.

### 10. Taking part in Security and Performance Mode

**What the modes do today (checked in the code).** The mode is one global
switch (`security/policy.rs`, `PERFORMANCE`), and programs don't know it
exists. Everything it changes is applied *to* programs from outside:

| Checked in | Security Mode | Performance Mode |
|---|---|---|
| `fs/block.rs` | write-through, 1 MiB disk cache | write-back, 64 MiB, flushed within 1 s |
| `sched/kthread.rs` | 10 ms slices | the focused program's threads get 30 ms |
| `security/mode.rs` | role limits, cross-process checks, `/var/log/audit.log`, W^X, `/system` and `/etc` root-only | role limits kept; cross-process checks, audit log and W^X off |
| `mm/aslr.rs` | randomised stacks and heap bases | not randomised |
| `arch/interrupts.rs` | a SMAP fault ends the program | logged and allowed |
| `security/capability.rs` `gate` | checks | **skips every check** (used by VNR, network, TLS) |
| `net/network.rs` firewall | rules apply | **bypassed entirely** |
| `gfx/gpu_driver.rs` | commands queued and checked | submitted directly; VRAM mapping allowed (model only, no real GPU yet) |
| `security/sandbox.rs` | the *active* process gets its saved profile back | the *active* process (only that one) gets the "performance" profile |

Ring 0 for programs (`policy::run_task`) was ruled out and is unused, even
though `VEILOS_DESIGN.md` still describes it. So a Windows program is
handled in bulk: the whole system flips, the foreground process is moved
from one profile to the other, and some protections switch off for
everything at once (the firewall and `gate` bypasses) because a Windows
program can't say what it actually needs.

**What changes for a native app.** The app is told about the mode and
changes how it runs, inside limits it declared in advance:

1. **Two declared profiles.** The manifest lists the abilities and grants the
   app wants in each mode (`[mode.security]` and `[mode.performance]` in
   `veil.toml`). On a switch the kernel applies the app's own profile for
   the new mode, not a generic one. Neither profile can exceed what the
   user approved (§7), and the global bypasses above never apply to native
   apps: their abilities are checked in both modes.
2. **A switch the app takes part in.** The kernel sends `ModeChanging { to,
   deadline }` through the app's event ring. The app gets ready (flushes
   what must be durable, wipes secrets it won't keep, drops or builds
   caches, resizes its crew) and answers `veil_mode_ready()`. At the
   deadline (a fraction of a second, user-settable) the kernel applies the
   new profile whether or not the app answered, then sends `ModeChanged`.
   Anything that must not survive into Security Mode (the grants below) is
   taken away by the kernel regardless of the app, so a slow or hostile app
   can't keep it.
3. **`veil_mode_get()`** and the `ModeChanged` event let an app read the mode
   any time, for example a game switching its own quality settings.
4. **Each app has its own mode (decided).** The system mode is the default,
   not a rule: the user can hold an app they're wary of in Security Mode
   while everything else runs in Performance Mode, or give one app
   Performance Mode while the system stays in Security Mode. The rest of the
   system keeps its speed while the one app gets the scrutiny.
   - *At launch*, an app starts in the system's current mode. Its right-click
     menu (desktop, Start menu, file manager) has **Open in Security Mode** or
     **Open in Performance Mode**, whichever is the opposite.
   - *When the system mode changes* while native apps are running, a popup
     lists each one with a switch: **follow the system's mode** or **stay in
     its current mode**. An app that stays keeps its profile; the others go
     through the switch protocol above. Nothing changes for an app until the
     user has chosen (or dismissed the popup, which means follow).
   - The taskbar button of an app whose mode differs from the system's shows
     which mode it is in, so a held-back app is easy to spot.
   - Grants are approved once, at first launch, with the other abilities
     (§7). The launch choice and the popup decide which of the app's two
     approved profiles is in force.

**Grants a native app can get in Performance Mode.** Each one removes
overhead from the app's *own* work and never gives it a way into other
programs or the kernel. Each must be declared, and the user can refuse any.

| Grant | What it does | Builds on |
|---|---|---|
| `perf.rings` | Submission and completion rings shared with the kernel (file I/O, UI updates, crew wake-ups) so many requests cost one system call or none; in Performance Mode a kernel thread can poll the ring so the app makes no system calls at all | the event rings of §6, `vnr.rs`'s ring buffer idea |
| `perf.cores` | Reserved CPUs: the app's crew gets cores no other user thread is scheduled on, with device interrupts routed elsewhere | per-CPU thread lists in `kthread.rs`; MSI/MSI-X targets in `hal/pci.rs` (`enable_msi(vector, apic_id)`) and the I/O APIC routes |
| `perf.slice` | Longer slices or none on reserved cores | `FOREGROUND_SLICE_MS` today applies to one process; this makes it per crew |
| `perf.memory` | Memory committed and mapped up front (no demand-zero faults while running), and 2 MiB pages | the demand-zero path in `nt/demand.rs`; 2 MiB user pages (built in N9: `mm/memory.rs`, `nt/memory.rs`) |
| `perf.writeback` | The app's files written back instead of through, with `veil_file_sync` for the moments it needs durability. In Security Mode an app may still mark its own scratch and cache folders write-back, because it knows they're disposable | the write-back cache in `fs/block.rs`, made per file instead of global |
| `perf.flows` | Network connections to endpoints the app declared are approved once, then skip per-packet rule checks. This replaces the global firewall bypass for native apps | `net/network.rs` firewall (built in N9: `native/net.rs`, `nt/socket.rs`) |
| `perf.gpu` | Direct submission to the GPU queues of its device set (§9), without going through the kernel per command | WDDM W5 (contexts, fences); later, with the native compute API |
| `perf.prefetch` | The app tells the kernel what it will read next (`veil_hint`) so it's read ahead | the block cache; the adaptive scheduler's profiles (`sched/scheduler.rs`) |

**Grants a native app can get for security (in either mode).** These are
things a Windows program can't ask for, because they need the program's
cooperation:

| Grant | What it does | Builds on |
|---|---|---|
| `sec.drop` | Drop abilities for good at run time, or after a phase (for example after loading its files, give up `files.*`) | §7 (abilities can only shrink) |
| `sec.cells` | Run part of itself (a file parser, a plugin) as a *cell*: a separate process with fewer abilities or none, talking to the app through a channel of two pipes. The same mechanism as mesh kernels (§5), run locally | the native process model, §5 |
| `sec.secret` | Mark memory as secret: never written to the crash log or a dump, not readable by debugging or cross-process access even in Performance Mode, wiped on free and on a switch to Security Mode | frames are already zeroed when freed (`mm/memory.rs` `deallocate_frame`); exclusion from `sys/crash.rs` and `ProcTrace` is new |
| `sec.seal` | Seal regions of its own memory so their protection can't change again (code stays read-only and executable, data never executable), even in Performance Mode where W^X is off | the VAD (`nt/memory.rs`) |
| `sec.vault` | A private folder encrypted with a key only this app, for this user, can open | `security/encryption.rs` (`cen_generate_key`, `cen_encrypt`); the October audit found its keys aren't saved, which had to be fixed first (it was, by Accounts A0 and A2: see the as-built notes) |
| `sec.endpoints` | The app's network reach limited to the hosts it declared, enforced by the kernel | the firewall, per process (built in N9: `native/net.rs`) |
| `sec.input` | Secure input: while a marked field of the app has focus, keystrokes go only to the app (no other program, overlay or the clipboard history sees them), and marked elements are left out of screenshots and remote desktop. Every Windows program's password edit (`ES_PASSWORD`) gets the same keyboard protection with no manifest at all (see the as-built notes) | the desktop's input routing; `distributed.rs`'s remote desktop |
| `sec.self_check` | Ask the kernel whether its image matches its signed package, to refuse to handle secrets if it was modified (built in N10b: see §11) | package signing (the native package format, N10a) |

Where the CPU supports it, native apps also run with **shadow stacks**
(Intel CET / AMD shadow stack) in Security Mode, which protects return
addresses from being overwritten. VEILOS doesn't enable CET today, and
Windows programs would need their own opt-in, so this is native-first.

**What this needs, beyond the grants themselves:**
- a mode per process in the kernel, with the system mode as the default. The
  checks that today read the one global flag (`policy::performance()`, in
  the table above) have to ask about the process concerned instead:
  write-through or write-back for *its* files, the firewall for *its*
  traffic, cross-process checks, W^X, ASLR and the audit log for *its*
  calls. A process held in Security Mode on a Performance system is then
  checked exactly as if the whole system were in Security Mode;
- per-app profiles applied on a switch to every native process (today only
  the active process is touched, `sandbox::on_performance_mode`), skipping
  apps the user chose to keep in their mode;
- the launch option in the right-click menus and the popup on a switch;
- the switch protocol (events, deadline, forced revocation);
- for native processes, the abilities checked in both modes instead of
  `capability::gate`'s Performance Mode bypass. (That bypass, and the
  firewall's, also affect the kernel's own VNR, network and TLS callers;
  worth revisiting separately.)

The per-process mode is kernel-side, so it doesn't need the app's help: the
same mechanism could hold a Windows program the user is wary of in Security
Mode too ("Open in Security Mode" on any `.exe`). Only the grants and the
switch protocol are native-only.

**As built in N9, the modes part** (2026-12-17):

- *A mode per program* (`security/policy.rs`): the system mode is still one
  flag and is the default. A program can be *held* in one mode instead,
  in a small lock-free table (`hold`, `held`). Every check in the table
  above now asks about the program concerned (`mode_of(pid)`,
  `performance_of(pid)`, or `performance_here()` for the program the
  current thread is working for). A held Security program on a Performance
  system is checked as if the whole system were in Security Mode:
  - write-through for its disk writes (`fs/block.rs`; the cache stays
    big while any program is in Performance Mode);
  - the firewall for its sockets;
  - W^X and the cross-process checks and audit log for its calls
    (`security/mode.rs`);
  - randomised stack and heap bases (`mm/aslr.rs`);
  - a SMAP fault that ends it (`arch/interrupts.rs`);
  - the normal slice length (`sched/kthread.rs`);
  - the checked GPU path and VNR, and the game SDK's checks.
  Kernel threads doing work for a program (closing its handles when it
  ends, for example) count as that program (`kthread::acting_for`).
  `capability::gate`'s Performance bypass no longer applies to native
  processes. A held program's hold ends when it does
  (`native::mode::process_gone`, from `reap_zombies`).
- *The firewall now covers Windows programs.* It found an older gap: a
  Windows program's sockets went straight to smoltcp, and the firewall was
  never asked, in either mode. `nt/socket.rs` now asks it once per
  operation that leaves the machine, not per packet:
  - connect and send, as outbound to the remote port;
  - listen on the network and a UDP bind to a fixed port, as inbound to
    the local port;
  - loopback is never asked.
  In Security Mode a program's user is asked before it goes out the first
  time (`net/online.rs`, since 2026-12-30: until then outbound was simply
  allowed), and inbound is denied, unless a rule says otherwise. In Performance Mode (the program's own) nothing is
  checked. The user's rules name programs by file name, since pids change
  every run (`allow in tcp 8080 server.exe`). They live in
  `/etc/firewall.txt` and are managed with the terminal's `FIREWALL`
  command (list, `ALLOW`/`DENY` a rule, `REMOVE n`; changes need
  AdminTask and go to the security log).
- *Windows programs keep their profiles right* (`security/sandbox.rs`):
  - Entering Performance Mode used to replace the active process's
    abilities with the "performance" profile, which handed back
    abilities its role had taken away. It now adds only what the
    profile adds and the role allows.
  - The saved set is per process (a `Weak<Process>`), so a switch back
    restores the right process's own set even after focus moved.
  - `policy::set_mode` no longer holds the process lock while applying a
    profile, which takes the same lock. This was a latent deadlock.
- *ABI 1.5.* Three calls in a new area (`MODE`, 0x0A00):
  - `veil_mode_get(VeilModeInfo*)`: the app's mode, the system's,
    `FOLLOWS`/`HELD`, its abilities in force, and any switch under way
    with its deadline.
  - `veil_mode_next_event(VeilModeEvent*, timeout_ms)`.
  - `veil_mode_ready()`.
  `VEIL_ABILITY_*` constants are in `veil.h`, and `veil::mode` is in the
  Rust SDK. An app with windows also gets the events as
  `VEIL_UI_EVENT_MODE`.
- *The per-mode profiles*: the manifest's `[mode.security]` and
  `[mode.performance]` grants (in the format since N0) now decide what is in
  force. A native app's abilities are its base set plus the profile of its
  current mode (`native::AppMode`).
- *The switch protocol* (`native/mode.rs`). A switch for a native app goes
  through these steps:
  1. The app is sent `VEIL_MODE_CHANGING { to, deadline }`. The deadline
     is `MODE_SWITCH_MS` from VSH: 500 ms by default, at most 10 s.
  2. The app stays held in its old mode until it answers with
     `veil_mode_ready` or the main loop's `poll` finds the deadline past.
  3. Either way the new profile is applied. Leaving Performance Mode
     takes back what must not survive, whatever the app did: write access
     to every executable page it made writable (`VadSpace::revoke_writable_code`,
     with a TLB shootdown), and its written-back disk blocks flushed.
  4. The app is sent `VEIL_MODE_CHANGED`, flagged `ANSWERED`, `FORCED` or
     `CANCELLED`.
  The activity log records each switch ("answered in 56 ms" or "no answer
  in 500 ms, applied anyway, write access taken from 4 KiB of code").
  Windows programs (bridged ones included) change at once, since they
  can't take part.
- *Open in Security/Performance Mode*: on an `.exe` or `.com`, the opposite
  of the system's mode, in these places:
  - the desktop icon menu, the file manager menu (one file selected);
  - a new right-click menu on Start pins (Open, the mode item, Unpin; the
    shell's `on_right_click` handler);
  - in the terminal, `RUN SECURITY|PERFORMANCE file`.
  Opening a program in Performance Mode on a Security system needs the
  same authorization as switching the system. The loader logs "X runs in
  Y Mode".
- *The popup on a switch* (`gui/mode_dialog.rs`): when the system mode
  changes while programs are running, it lists each with Follow and Stay.
  - A program held in its own mode starts on Stay; the rest start on
    Follow.
  - Native apps that follow are held at the old mode until the user is
    done. Done, the close box, or `MODE DONE` apply what is chosen so
    far (each row's starting choice if the user didn't change it).
  - Keeping a program in Performance Mode after the system leaves it
    needs the Performance authorization.
  - `MODE APP pid SECURITY|PERFORMANCE|FOLLOW` changes one program at any
    time. `MODE` lists the programs with their modes and how much each
    wrote through and back to disk.
  - Taskbar buttons of windows whose program is in a mode other than the
    system's end in "(Security)" or "(Performance)". A console program
    runs in the kernel's terminal window, which no program owns, so its
    button isn't marked.
- *Test apps* (`sdk/tests/mode_test`, in `storage/tests`):
  - `mode_answer.exe` and `mode_late.exe` (native, granted `sec.drop` and
    `perf.writeback`) print each event, try an RWX page in each mode, and
    answer within the deadline or don't answer.
  - `mode_win.exe` is a Windows program that tries an RWX page, listens on
    port 47100 and writes 64 KiB to a file.
  Checked in QEMU:
  - (Since 2026-12-29 a Windows program isn't refused an RWX page in
    Security Mode: it gets one that is writable or executable, one at a
    time. Native programs are still refused.)
  - On a Performance system, `RUN SECURITY mode_win.exe` was refused W^X
    and listening, and wrote through (104 KiB), while a second copy
    following the system got both and cached its writes.
  - `mode_answer` answered a switch in 56 to 58 ms. `mode_late` didn't
    answer and was switched at 500 ms.
  - Both lost write access to their RWX page on leaving Performance Mode:
    a later write there faults.
  - The popup kept a held program and switched a following one.

**As built in N9, the first grants** (2026-12-17): `sec.drop`,
`perf.writeback`, `sec.secret`, `sec.seal`, `perf.cores` and `perf.slice`.
ABI 1.6 adds `veil_mem_seal`, `veil_file_sync`, `veil_file_scratch`,
`veil_ability_drop`, the `VEIL_MEM_SECRET` flag for `veil_mem_alloc`, and
`VEIL_PLACE_RESERVE` / `VEIL_PLACE_RESERVED` for `veil_hw_place`. A grant
is checked where it is used; what has to follow the abilities in force
when they change (at start, at the end of a mode switch, on a drop) is in
`native/grants.rs`. A refusal now says why: not declared, only in the
other mode's profile, or given up with `sec.drop`.

- *`sec.drop`* (`veil_ability_drop(bits)`): the bits are gone for good,
  from both profiles (`AppMode.dropped`, masked by `App::abilities`). An
  open file rechecks `files.read`/`files.write` on every read and write,
  so a drop holds for handles opened before it. Undefined bits are refused.
- *`perf.writeback`*: the disk's write-through decision is now per thread
  (`kthread::UserCtx.write_policy`, read by `block::Disk::write`). A native
  app's file writes are written back only while `perf.writeback` is in
  force or the file is in one of its *scratch folders*
  (`veil_file_scratch`: a folder strictly inside its own, existing, at most
  16; no grant needed, as §10 allows in Security Mode). Otherwise they are
  written through, in either mode. `veil_file_sync` writes the file's
  cached blocks to the disk. When a program ends, the serial log says how
  much it wrote through and how much it left to the cache.
- *`sec.secret`* (`VEIL_MEM_SECRET`, never with `VEIL_PROT_EXECUTE`): the
  range is recorded in the VAD (`VadSpace.secret`) from the moment it
  exists, and forgotten when freed (freed frames were already zeroed).
  - Another program's `NtReadVirtualMemory`/`NtWriteVirtualMemory` on it
    is refused whatever the reader may otherwise do (debug rights,
    Performance Mode), on the serial and security logs.
  - The kernel logs leave it out: an exception delivered to a program
    holding secret memory is logged without its registers and stack words;
    the `[IO]` write trace and the `[OBJ]` caller trail skip it; and the
    program's console output, `OutputDebugString` and debug prints are no
    longer copied to the kernel log (they still show on screen). That log
    is what a crash report keeps, and there is no other dump.
  - A switch to Security Mode zeroes it (the pages stay the program's, and
    secret).
  - Values a program passes in registers to a system call are logged only
    under a syscall trace a developer turns on.
- *`sec.seal`* (`veil_mem_seal(base, size)`): pages of one committed
  private region or image, none writable and executable, are sealed until
  the program ends. Changing their protection or freeing them is refused on
  every path: `veil_mem_protect`/`veil_mem_free`, `VirtualProtect`,
  `VirtualFree` (release and decommit), and unmapping a view. Image pages
  not read from the file yet are brought in first, so the check sees them
  as mapped.
- *`perf.cores`* (`VEIL_PLACE_RESERVE` on `veil_hw_place`): the CPUs of
  the chosen set that only the app's own threads and the CPU's park loop
  run on become its own (`arch/smp.rs`, `RESERVED_BY`). CPU 0 is never
  reserved and one AP is always left to everyone else; `VEIL_BUSY` if none
  qualifies. While a CPU is reserved:
  - no other process's thread starts there (`start_thread`,
    `run_thread_on`); another app can't pin to it (`VEIL_BUSY`) or be
    placed on it;
  - kernel threads go elsewhere, also those started from the CPU itself (a
    driver's `PsCreateSystemThread`);
  - its park loop takes no AP queue work and no `workers` batches;
  - Windows drivers' device interrupts (MSI and MSI-X) are moved to an
    unreserved CPU (`pnp::steer_interrupts_off`), and new ones aren't
    routed there. The I/O APIC and the USB controller already go to
    CPU 0.
  Deciding that a CPU is free and starting a thread on a CPU both happen
  under one lock (`smp::PLACING`), so neither can slip past the other. The
  CPUs go back on a new placement, when the grant leaves force (a switch to
  Security Mode or a drop), and when the process is reaped. `HW CORES` in
  the terminal lists every CPU's threads and who it is reserved for.
- *`perf.slice`*: the app's threads get 30 ms slices instead of the
  usual ones, and 100 ms on a CPU reserved for it. The slice stays finite,
  so the park loop and suspend still get their turn.
- *Test programs* (`sdk/tests/grants_test`, in `storage/tests`):
  - `grant_perf.exe`, native: reserves CPUs, runs a crew on them for 60 s,
    drops `perf.cores`, writes a file and a scratch folder, and drops
    `files.write` with a file open.
  - `grant_secret.exe`, a Windows program with the bridge: secret and
    plain pages, the seal checks, a drop, then after 60 s a fault with the
    first page in its registers and on its stack. Its results go to
    `C:\home\tester\grant_secret.txt`.
  - `secret_reader.exe`, a plain Windows program: reads both pages with
    `ReadProcessMemory`.
  Checked in QEMU (4 CPUs, Performance Mode):
  - **Reserved cores:** `grant_perf` got CPUs 1-2. `HW CORES` while its
    crew ran showed only each CPU's park loop and `grant_perf`'s own
    threads there; a second copy got `VEIL_BUSY` (CPU 3 is the one left);
    after the drop, the CPUs were free again.
  - **Secret memory and the crash log:** the reader read the plain page
    and was refused the secret one (error 5, on the security log). The
    fault was logged without registers. After `CRASH TEST`, the saved
    crash log holds the reader's `PLAINMARK_` text and the refusal, and
    not `SECRETMARK` as text or as any of its 8-byte words. In the control
    run (`grant_secret.exe plain`), the same fault logged the page's words
    in the registers and stack, and the reader printed them: that is what
    the secret run kept out.
  - Switched to Security Mode with `MODE APP`, `grant_secret` found its
    secret page zeroed.
  - All seal and drop checks passed, through `veil.dll` and Win32 alike.
  - `RUN SECURITY grant_perf.exe` was refused reserving ("only in its
    Performance Mode profile"). Its own file was written through and its
    scratch folder written back (306 KiB through, 591 KiB to the cache).
    In Performance Mode, with `perf.writeback`, it wrote 0 KiB through
    and 892 KiB to the cache.
  - Not checked in QEMU: moving a Windows driver's interrupt off a reserved
    CPU (no Windows driver with a device runs there).

**As built in N9, `perf.rings`** (2026-12-17, ABI 1.7):
- *Calls*: `veil_ring_create(spec, info)`, `veil_ring_enter(ring,
  min_complete, timeout_ms)`, `veil_ring_destroy(ring)`
  (`src/native/ring.rs`; `veil::ring::Ring` in the Rust SDK).
- *Memory*: a ring is a section the kernel holds, mapped into the app as
  a view. The first page is a `VeilRingHeader` with `sq_head`, `sq_tail`,
  `cq_head` and `cq_tail`, each on its own cache line. Then come the
  64-byte `VeilRingEntry` requests (1 to 4096, a power of two) and the
  16-byte `VeilRingCompletion` results (twice as many by default).
  - The kernel reads and writes the ring through the physical map, never
    through the app's mapping. It keeps its own copy of the indices it
    owns, and reads the app's once each, checked.
  - An impossible `sq_tail` or `cq_head` is `VEIL_INVALID_ARGUMENT`. A full
    completion ring is `VEIL_BUSY`, and the next entries wait.
  - At most `VEIL_RING_MAX` (16) rings per app.
- *Ops*: `NOP`, `FILE_READ`, `FILE_WRITE`, `FILE_SYNC`, `WAKE`, `UI_SET`
  and `UI_CANVAS_PRESENT`.
  - Each runs through the same function as the call it names, with the
    same ability checks and log. Its completion holds what the call
    returns, or the bytes moved.
  - An error stays in that entry's completion, and the entries after it
    still run. Entries run in order, taken by one taker at a time.
  - A Windows program using the bridge gets `VEIL_NOT_IMPLEMENTED` for the
    file ops: its files are Win32's.
- *Polling* (`VEIL_RING_POLL`):
  - A kernel thread runs on the app's page tables, acting for it (its
    disk writes and mode), on the least busy AP nothing has reserved.
    Never on CPU 0, and with no poller on a one-CPU machine.
  - It takes entries as they come. After `poll_idle_ms` (2 ms by default,
    1 s at most) with nothing to do, it sets `VEIL_RING_NEED_WAKEUP` and
    sleeps on `sq_tail`. `veil_ring_enter`, or `veil_wake` on `sq_tail`,
    wakes it.
  - The app can sleep on `cq_tail` with `veil_wait`: the kernel wakes it
    when it adds completions.
  - At the app's end, every poller leaves the app's page tables before
    they are freed (`ring::process_ending`, from `on_exit`).
- *Modes*: `perf.rings` is in the Performance profile only.
  - While it isn't in force (a switch to Security Mode, or a drop), the
    rings are `VEIL_RING_SUSPENDED`: nothing is taken, `veil_ring_enter`
    and `veil_ring_create` are refused, and entries wait.
  - Back in Performance Mode they run (`ring::refresh`, from
    `grants::refresh`).
- *Tested in QEMU* (4 CPUs, `sdk/tests/ring_test`, 0 failures):
  - 64 NOPs for one call.
  - 16 file writes and a sync for one call, then 16 reads; the data read
    back.
  - Errors stayed in their own entries.
  - A `WAKE` entry woke a sleeping thread.
  - The impossible-index and full-completion cases.
  - 16 rings at most.
  - A polled ring on CPU 1 completed 4096 reads with no system call at all
    (the loop counts empty passes instead of reading the clock). Idle, the
    poller slept, and `veil_ring_enter` and `veil_wake` each woke it.
  - Switched by hand to Security Mode (`MODE APP 1 SECURITY`), both rings
    were suspended and refused; back in Performance Mode their waiting
    entries ran.
  - The app ended with its polled ring running: `HW CORES` then showed
    only the park loops on CPU 1.
  - Timings under QEMU TCG swing from run to run and aren't checked. For
    64-byte reads, one call each took 22–23 µs, 64 to a call 13–21 µs,
    and polled 33–50 µs. Most of each read's time is the kernel's work,
    and the polled case shares 4 host cores with the emulated ones. A
    real machine is needed to say what polling is worth.

**As built in N9, `sec.cells`** (2026-12-17, ABI 1.8):
- *Calls*: `veil_cell_start(spec, info)`, `veil_cell_wait(cell,
  timeout_ms, code)` and `veil_cell_close(cell)` (`src/native/cell.rs`),
  and two library functions in `veil.dll`, `veil_cell_send` and
  `veil_cell_recv` (`win32/veil/src/cell.rs`). The Rust SDK has
  `veil::cell::{Cell, Channel}` and the `cell!` macro, which exports a
  function as a cell.
- *A cell* is a process of its own running an export of the app's exe, as
  `int32_t cell(VeilCellStart *start)`, and ending with what it returns.
  - It is the mesh kernel's start path (§5): the loader enters the export
    instead of the exe's entry point. The export must be code (in an
    executable section; a data export is `VEIL_NOT_FOUND`, a check mesh
    kernels now get too).
  - The file is the very one the app was loaded from: the loader checks it
    is the same open file, so replacing the exe on disk can't change what
    a cell runs (`VEIL_BUSY`).
  - It runs as the app's user, with no console and no placement of its
    own, within a memory limit (`memory_max`, 256 MiB by default, 1 GiB at
    most). Its image and stack count, so a limit they don't fit in is
    `VEIL_NO_MEMORY` at the start.
  - At most `VEIL_CELL_MAX` (16) per app at once.
  - It ends when its function returns, when the app closes it, and when
    the app ends. A cell that was closed or whose app ended has the code
    `VEIL_GONE`; a fault's is the fault's (`0xC0000005`).
- *Abilities*: only those in `spec->abilities`, each one the app has in
  force when it starts the cell (else `VEIL_DENIED`, logged), and never
  `sec.cells` (`VEIL_INVALID_ARGUMENT`), so cells don't start cells.
  - The cell shares the app's mode state with a mask (`App::cell`): what
    the app loses (a switch, a drop) the cell loses at once, and what
    comes back in force for the app comes back for the cell, within its
    mask. What the cell drops (it needs `sec.drop` given) is its own.
  - A refusal in a cell is logged under the app's id and the cell's pid,
    saying "not given to this cell by its app".
- *Mode*: a cell is in its app's mode (`policy::follow_app`): `MODE`
  lists only the app, and `MODE APP <cell pid>` is refused ("a cell is in
  its app's mode: move the app"). On a switch to Security Mode a cell's
  RWX memory loses its write access, as the app's does.
- *The channel*: a section the kernel maps into both processes. A header
  page holds the state word and each pipe's indices and waiting flags, on
  their own cache lines; then two pipes of `pipe_size` bytes each (a power
  of two, 4 KiB to 4 MiB, 64 KiB by default), one each way.
  - A message is an 8-byte frame (length, tag) and its bytes, padded to 8.
    A frame never wraps: a filler frame takes the rest of the pipe. The
    largest message is `VEIL_CELL_MESSAGE_MAX(pipe_size)`, half the pipe
    less a frame.
  - The kernel never reads the pipes. `veil_cell_send` and
    `veil_cell_recv` keep them, and each treats the other side as hostile:
    it keeps its own index in its own memory, reads the other side's
    index and each frame once, checks them, and copies the bytes out
    before returning. Anything impossible (an index that isn't whole
    frames or is more than the pipe holds, a frame longer than the largest
    message or past what was published, a filler that doesn't reach the
    end) is `VEIL_BROKEN`.
  - `veil_wait` and `veil_wake` on an address in the channel are keyed by
    the channel and the offset, not by the process, so one side's wake
    reaches the other's waiter.
  - When the cell ends, the kernel marks the channel gone and wakes every
    index. The app's receive then gives what the cell sent before ending,
    and `VEIL_GONE` after that; a send gives `VEIL_GONE`.
- *Not yet*: a cell's own windows, and a cell on another machine (a mesh
  kernel that keeps running). A cell's `veil_mode_next_event` gets no
  events: its app answers the switch.
- *Tested in QEMU* (4 CPUs, `sdk/tests/cell_test`, 94 checks, 0 failures):
  - Every refusal of `veil_cell_start`: bad specs, `sec.cells` for a cell,
    an ability the app lacks, a missing export, a data export (which
    first showed that the loader ran data exports as code: fixed for mesh
    kernels too), a memory limit the image doesn't fit in.
  - A cell with no abilities couldn't open a file; one given `files.read`
    read one but couldn't write; what it dropped, the app kept; what the
    app dropped, the cell lost.
  - 3000 echoes of every size through a 4 KiB pipe (every wrap and
    filler), 2000 messages into a cell and 1000 out of one with both sides
    waiting for room, all intact.
  - A cell with 8 MiB got 1 MiB and not 8 MiB more.
  - A returning cell's code, its messages read after its end, then
    `VEIL_GONE`; a faulting cell's code.
  - Six kinds of hostile writes into the channel by a cell, each
    `VEIL_BROKEN` for the app.
  - 16 cells, then `VEIL_BUSY`.
  - Switched by hand to Security Mode and back: the cells followed, the
    one given `perf.writeback` lost it and got it back, a new RWX region
    was refused, and a write to RWX code a cell made before the switch
    faulted. `MODE APP` on a cell's pid was refused.
  - The app ended with two cells running: both ended with `VEIL_GONE`.
  - Speed under QEMU TCG, over three runs: a round trip of 8 bytes took
    250–480 µs, and 16 KiB messages out of a cell ran at 50–180 MB/s.
    Neither is checked; a real machine is needed for real numbers.

**As built in N9, `perf.memory`** (2026-12-17, ABI 1.9):
- *2 MiB pages*: while the grant is in force, `veil_mem_alloc` of 2 MiB
  or more starts on a 2 MiB boundary and each whole 2 MiB of it is one
  2 MiB page (`VadSpace::alloc_private_large`); what is left past the last
  whole 2 MiB is 4 KiB pages. Under 2 MiB, and Windows' own allocations
  through the bridge, are 4 KiB pages as before.
  - A 2 MiB page's frames are 512 ordinary frames on a 2 MiB boundary,
    taken from above 4 GiB first so devices limited to 32-bit addresses
    keep what is below (`memory::allocate_large_frames`, a search of whole
    bitmap words). Where no such run is free, that 2 MiB is 4 KiB pages.
  - A page table left empty by memory freed earlier is taken out for the
    2 MiB page and freed after a TLB shootdown, outside the VAD lock.
  - Anything that needs part of a 2 MiB page (a protection change on part
    of it, a decommit, a partial free) splits it first into a page table
    of the same frames and flags. A change on a whole 2 MiB page keeps it
    whole. A 2 MiB entry is never left not present: PAGE_NOACCESS splits
    it. Splitting happens before the change, so a change that can't get a
    frame for the table fails with nothing changed.
  - Freeing, the switch to Security Mode (RWX loses write access), secret
    memory's wipe, sealing and the Task Manager's count all handle 2 MiB
    pages.
- *Up front*: an address space with the grant in force has its memory
  brought in when it is set up, not when it is touched (`nt/demand.rs`).
  - Stacks (zero regions) come in whole as they are added: the main
    thread's at launch, each new thread's as it starts. Images and file
    views come in at the next fault, all of them at once.
  - The loader sets it before the exe is mapped, for a native app or a
    bridged Windows program whose abilities in force include it. A switch
    or a drop turns it on or off (`grants::refresh`, which cells get
    through their app).
  - Turned off, nothing is taken back: what came in stays, 2 MiB pages
    included; new memory is on demand and 4 KiB pages again.
  - Bringing memory in up front stops when free memory falls under
    1/32 of all frames (at least 16 MiB), and logs it; the rest comes in on
    demand. Taking the last memory for one program isn't worth it.
- *Call*: `veil_mem_stats(out)` (needs no ability): bytes in, bytes in
  2 MiB pages, pages brought in by a fault so far, and `VEIL_MEM_UP_FRONT`
  while the grant is in force. The Rust SDK has `veil::mem::stats()`.
- *Fixed on the way*: the page tables above a page are now always made
  present, writable and (for a user page) user-accessible, so the page's
  own entry alone says what it allows (`memory::table_flags`). The
  x86_64 crate's `map_to` gives a new table's entry the page's own
  writable bit, so memory mapped read-only in a fresh table and made
  writable later (`veil_mem_protect`, `NtProtectVirtualMemory`) faulted
  on the first write and the program was ended. `mem_test` hit it with
  4 MiB read-only made read-write.
- *Not yet*: 2 MiB pages for Windows' own allocations (`MEM_LARGE_PAGES`
  asks for them on Windows), for images and for stacks; 1 GiB pages.
- *Tested in QEMU* (4 CPUs, 1 GiB, `sdk/tests/mem_test`, 42 checks, 0
  failures), started in Performance Mode:
  - 600 KiB of the main stack and of a new thread's stack touched with no
    fault.
  - 8 MiB in four 2 MiB pages, zeroed, written and read with no fault;
    3 MiB and 12 KiB as one 2 MiB page and 4 KiB pages; under 2 MiB as
    4 KiB pages.
  - 4 KiB of a 2 MiB page made read-only split only that one, the rest
    still writable; a whole 2 MiB page made read-only and back stayed
    whole; freeing gave back all of it.
  - RWX code in a 2 MiB page ran.
  - Switched by hand to Security Mode: the grant left force, 4 MiB came
    as 4 KiB pages, a new thread's stack came in on demand, what was in
    2 MiB pages stayed, the RWX 2 MiB page lost write access (logged) and
    its code still ran. Switched back: up front and 2 MiB pages again.
  - Read-only memory made writable, in 2 MiB and in 4 KiB pages (the bug
    above), and a 2 MiB page where an empty page table was.
  - Dropped with `sec.drop`: out of force for good, its 2 MiB pages kept.
  - The test's stack checks first passed for the wrong reason: clang kept
    only the two bytes of each frame's array that were written, so
    "600 KiB" was 10 KiB. Security Mode's on-demand check showed it (2
    faults, not about 150); the array's indices are now read at run time.

**As built in N9, `perf.flows` and `sec.endpoints`** (2026-12-18, ABI 1.10):
- *Endpoints in the manifest*: `veilpack`'s `endpoints` key, one per line,
  `tcp|udp|any <host>:<port|any>` to reach out and
  `listen tcp|udp|any <port|any>` to be reached. A host is an address, a
  network (`10.0.0.0/8`), a name (`echo.test`), `*.name` (names under it,
  not the name itself) or `any`. At most 32, in a manifest extension after
  the 80-byte header (`VEIL_MANIFEST_ENDPOINTS`, strings then start at
  88). `veil_abi::endpoint` parses them, and the kernel, `veilpack` and the
  loader use the same parser; `veilpack` refuses endpoints without either
  grant, either grant without endpoints, duplicates and ABI under 1.10.
- *Who is checked*: every operation that reaches past this machine, once:
  a TCP connect, a TCP listen, a UDP socket bound to a port of its own, each
  datagram sent to an address, and a name lookup. Loopback (127.0.0.0/8) is
  never checked. This is the same path for native apps (`veil_net_*`) and
  for Windows programs through ws2_32 (`nt/socket.rs` calls
  `native::net::check`); a program with no manifest goes to the firewall
  exactly as before.
- *`sec.endpoints` in force* (the profile in force has it; a drop or a
  cell's mask doesn't lift it): anything that isn't a declared endpoint is
  refused before the firewall sees it (`VEIL_DENIED`, WSAEACCES through
  Winsock), logged to the security log and the app's activity log, and
  counted.
- *The user's answer* (`net/online.rs`): what the manifest and the firewall's
  rules leave open waits for the program's user to allow or block the
  program, once, outside Performance Mode. A declared endpoint is asked about
  too, whether `perf.flows` is in force or not: declaring it is the
  program's word, not the user's. Calls that wait, wait for the answer. A
  connection polled for stays under way until then, a UDP connect that isn't
  to wait answers `VEIL_TIMEOUT`, and a datagram is lost.
- *`perf.flows` in force*: a declared endpoint skips the firewall's rules
  (`fast`). Everything else the app does is checked by the rules with no
  Performance Mode bypass, as the user chose: an app that declares
  `perf.flows` gets its bypass only where it said it needs one. Apps
  without the grant, and programs with no manifest, keep the old
  Performance Mode bypass.
- *Names*: an endpoint naming a host matches the addresses the process's
  own lookups of that name found (`veil_net_resolve`, or `getaddrinfo`/
  `gethostbyname` through the bridge), kept per process (256 addresses, the
  oldest first out). Under `sec.endpoints` a name no endpoint names isn't
  looked up at all, so the DNS server never hears of it. Not recorded:
  names the app looks up itself with its own DNS packets (which under
  `sec.endpoints` needs UDP 53 declared anyway).
- *Datagrams*: each UDP socket remembers up to 16 destinations approved as
  fast, while the app's abilities and the profile in force are the ones
  they were approved under; a switch or a drop forgets them, and the next
  datagram is checked again.
- *Not re-checked*: a TCP connection or a connected UDP socket made before a
  switch or a drop stays; the check is when it is made. New connections
  follow the new mode.
- *Native sockets*: `veil_net_open`, `bind`, `connect`, `listen`,
  `accept`, `send`, `send_to`, `recv`, `shutdown`, `close`, `address`,
  `resolve`, `poll` and `info` (14 calls, `area::NET`). They need
  `net.connect` or `net.bind`, as the abilities always said. Every wait has
  a timeout in milliseconds (0 = don't wait). A connect that runs out of
  the caller's time goes on (VEIL_TIMEOUT); calling again waits for the same
  attempt. New statuses: `VEIL_REFUSED`, `VEIL_UNREACHABLE`, `VEIL_IN_USE`,
  `VEIL_RESET`, `VEIL_NOT_CONNECTED`. `veil_net_info` gives the flags
  (`RESTRICTED`, `FLOWS`), the endpoint count and the fast, checked and
  refused counts. Built on the kernel socket core that Winsock already
  used (`nt/socket.rs`, split into calls both sides share), so sockets
  stay in the kernel's smoltcp stack and a native app's sockets are handles
  like its files. The Rust SDK has `veil::net` (`Socket`, `resolve`,
  `poll`, `info`).
- *Fixed on the way*: a UDP datagram bigger than the buffer given to
  `recv` was dropped with WSAENOBUFS through Winsock; it now gives what fits
  and WSAEMSGSIZE, as Windows does.
- *Tested in QEMU* (4 CPUs, QEMU user networking, the host answering TCP
  echo on 7001 and 7002, UDP echo on 7003, nothing on 7004, a DNS server for
  `echo.test` and `other.test`, and a client to the guest's forwarded port
  7005), all with 0 failures:
  - `sdk/tests/net_test` (native, started in Security Mode): loopback
    passes unchecked; 7001 is checked, not fast; `echo.test:7002` is refused
    until `echo.test` is looked up, then connects; `other.test` isn't
    looked up; UDP 7003 echoes; 7004 (TCP and UDP) and listening on 7006 are
    refused by the endpoints, listening on 7005 by the firewall (Security
    Mode denies it); a connect with no wait goes on and is waited for.
  - The same app switched with `MODE APP pid PERFORMANCE`: 7001 and three
    datagrams to 7003 are fast; 7004 goes through the firewall's rules
    (and the host refuses it); listening on 7006 is denied by the firewall
    even in Performance Mode; listening on 7005 is fast, and the host's
    connection is accepted and echoed. `perf.flows` dropped with
    `sec.drop`: 7001 and the datagram to 7003 are checked again.
  - `sdk/tests/net_bridge` (a Windows program through ws2_32 and the
    bridge): the same refusals as WSAEACCES in Security Mode, the lookup of
    `other.test` refused before any DNS packet; in Performance Mode 7001 is
    fast and 7004 is checked by the rules.

**As built in N9, `sec.input`** (2026-12-18, ABI 1.11):
- *The field element*: VSH UI scripts have a new element kind, `field`, a
  one-line text box the kernel edits itself (`ui_runtime.rs`): a caret,
  Left/Right/Home/End, Backspace and Delete, Enter (submitted), Esc (the
  keyboard back to the window), Ctrl+V (the clipboard's text, controls
  taken out) and a click to place it. Keys `id`, `text`, `placeholder`,
  `max_length` (characters, at most `FIELD_MAX_LENGTH`) and `secure` (shown
  as bullets). Any element can be `private: true`. Because the kernel draws
  and edits the field, it knows when a secure one has the keyboard; no app
  has to say so, or can say so falsely.
- *Events and calls*: a field with an `id` sends `VEIL_EVENT_FIELD`
  (kind 9, name = the id, the text, `int_value` `CHANGED` or `SUBMITTED`).
  An unread `CHANGED` event of the same field is replaced, not queued
  behind. The kernel's copies of the text are wiped after delivery, and
  the SDK wipes the raw event's. `veil_ui_field_set(window, id, text)`
  (`UI+0x07`) sets a field's text with no event, `VEIL_NOT_FOUND` if
  there's no such field. Rust SDK: `Event::Field { id, change, text }`,
  `Window::set_field`. Nothing can copy text out of a field: the desktop's
  Ctrl+C doesn't reach app windows' fields.
- *When it is on*: the focused window is an app window whose secure field
  has the keyboard and whose app has `sec.input` in the profile in force,
  or a Windows window whose focused edit is a password edit
  (`security/secure_input.rs`, worked out before each key and each frame).
  The first is mode-dependent like every grant: an app declaring it only
  under `[mode.security]` and switched to Performance Mode loses it at the
  switch. An app with `secure`/`private` elements and no `sec.input` in any
  profile is told once, by an error event (and an `[APPUI]` line on the
  serial log), that they aren't protected.
- *What it does while on*, against every other process:
  - `GetAsyncKeyState` (the kernel's live key table, `VEIL_USER_QUERY`)
    answers from a copy frozen when it went on; the copy catches up when it
    goes off. `GetKeyState`/`GetKeyboardState` already came only from a
    thread's own messages, which go to the focused window.
  - The VSH runtime's key hook (`key_event`) isn't given the keys.
  - A new window of another process opens behind the focused one, without
    the focus; `ShowWindow`/`SetForegroundWindow` taking the focus is
    refused, and so is hiding or minimizing the owner's window. The loader
    doesn't give the focus back to terminal 0 when some other process ends.
  - The owner's Windows windows can't be moved, resized or maximized by
    another process (`VEIL_USER_SET_POS`, `VEIL_USER_SHOW_WINDOW` 3), and
    nothing can be posted to its windows or its threads (`VEIL_USER_POST`):
    a posted `WM_CLOSE` or `WM_SYSCOMMAND` would have its own user32 close
    or minimize the window, and a `WM_CHAR` to the password edit would type
    into it. At other times these are allowed, as on Windows, and a move or
    resize by another process reaches the owner as a drag does
    (`WM_WINDOWPOSCHANGED`, `WM_SIZE`, `WM_MOVE`).
  - Each refusal is a `[SECURE]` line on the serial log, and one
    security-log line per process per secure session.
  - Print Screen covers the app's `private` elements and secure fields
    (grey), where they are seen and not under a rectangular window in front.
    A Windows password edit isn't covered: it shows only its password
    characters.
- *Windows password edits*: user32's edit control tells the kernel
  (`VEIL_USER_SECURE`, `BASE+98`) when a password edit gains or loses the
  focus, has its password character set or cleared (`EM_SETPASSWORDCHAR`),
  or is destroyed. The kernel takes it only for the caller's own windows
  (`ACCESS_DENIED` otherwise) and only while that window has the focus, so
  a program claiming it falsely protects nothing but itself. This is not a
  grant: every Windows program gets it, in either mode, with no manifest.
- *Whose window* (`nt/user.rs`), at any time: destroying a Windows window
  (`VEIL_USER_DESTROY_WINDOW`; `DestroyWindow` on another thread's window
  fails with `ERROR_ACCESS_DENIED` on Windows), setting its title
  (`VEIL_USER_SET_TEXT`, which changes the desktop's title without the
  owner's `WM_SETTEXT`), presenting pixels into it (`VEIL_USER_PRESENT`)
  and setting or killing its timers (`VEIL_USER_TIMER`; `SetTimer` on
  another process's window is `ERROR_ACCESS_DENIED` on Windows) are
  refused (`ACCESS_DENIED`) to every process but the window's own. user32
  only passes these calls its own windows, so only a program calling ntdll
  directly is refused. `VEIL_USER_GET_POS` stays open, as `GetWindowRect`
  is.
- *Remote desktop*: `distributed.rs`'s RDP server sends the VGA text
  console, not the desktop's pixels, so no window reaches it today. When it
  captures the desktop it must cover the same rectangles
  (`native::ui::private_rects`), as `screenshot.rs` does.
- *Tested in QEMU* (`sdk/tests/input_test`: `input_test.exe` with
  `sec.input` under `[mode.security]`, `input_plain.exe` without it, and
  two Windows programs, `keyspy.exe`, which polls `GetAsyncKeyState` for
  0-9 and A-Z and opens a window with `SetForegroundWindow` every 15 s,
  and `pwedit.exe`, a window with a password edit):
  - `input_test` in Security Mode: keyspy saw the letters typed in the
    user name field and none of `hunter2` typed in the password field
    (each key held 400 ms); the app got 7 `CHANGED` events and
    `SUBMITTED` with the right text; keyspy's windows opened behind without
    the focus (refused, one security-log line); Print Screen covered 12966
    pixels, the password field and the recovery code, and left the user
    name.
  - `winpoke.exe` (no window of its own, ntdll's `VeilUser*` calls
    directly) against `pwedit`'s window: with the password edit focused,
    moving, resizing, maximizing, minimizing, posting `WM_SYSCOMMAND` and
    `WM_CLOSE`, posting to pwedit's thread by id, retitling, presenting,
    a timer and destroying were all `ACCESS_DENIED`, with `[SECURE]` lines
    and one security-log line; after Alt+Tab away, moving and posting
    went through (pwedit redrew at the new place, as after a drag), and
    retitling, presenting, timers (pwedit's own kept firing) and
    destroying were still refused. Typing into it and Alt+F4 still worked.
  - The same app switched to Performance Mode: keyspy saw the password's
    keys, its window took the focus, nothing was covered; without keyspy,
    Enter submitted. Ctrl+V into the user name field gave a `CHANGED`
    event with the clipboard's text.
  - `pwedit` (no manifest): secure input went on at its password edit,
    keyspy saw no keys typed into it, and three of keyspy's windows were
    refused the focus.
  - `input_plain` in Security Mode: the warning once, the field works, and
    secure input never went on.

**As built in N9, `sec.vault`** (2026-12-18, ABI 1.12):
- *The key-saving fix it waited for* was already done when this was
  built: Accounts A0 and A2 gave each user a master key, kept in key slots
  (`/etc/keys/<user>/master.vmk`) that their sign-in opens, and saved keys
  in ledgers sealed by it; and keys come from the kernel's entropy pool
  (`security/entropy.rs`: RDSEED/RDRAND, interrupt timing), not the
  predictable counter the October audit found. Checked on a disk from a
  QEMU run: the master key file and the system key were on it, written.
- *For the app*: a path `vault:name` (`VAULT_PREFIX`) in `veil_file_open`
  and `veil_file_stat` names a file in its vault, one folder per app and
  user. Everything else is the file calls as they were: positional reads
  and writes, `veil_file_sync`, rings. A name is one name (no `/`, not `.`
  or `..`, at most 255 bytes), told apart by case; a file holds at most
  1 GiB (`VAULT_FILE_MAX`). There is no listing, deleting or folders
  inside, as there are none for other files yet. Opening needs
  `files.read`/`files.write` as for any file, the `sec.vault` grant in
  force, a user signed in, and the app running as them; each read and write
  asks again, so a switch or `sec.drop` takes the vault away from open
  handles too. New status `VEIL_DAMAGED`: a vault file failed its
  integrity check. Rust SDK: `fs::vault(name)`, `fs::is_damaged`. C:
  `VEIL_VAULT_PREFIX`, `VEIL_VAULT_NAME_MAX`, `VEIL_VAULT_FILE_MAX`.
- *The key*: random, made the first time the app opens its vault, kept in
  `/etc/vaults/<user>/<app id>.vk`, sealed (AES-256-GCM) by the user's
  master key with the user and the app id as associated data, so it opens
  only for that user's sign-in and only as that app's key. Signed out,
  nothing opens it.
- *The binding* (the user's choice): app ids aren't signed yet, so the key
  file also names the exe that first opened the vault, and another exe
  declaring the same id is refused ("bound to another program"), logged
  with both paths, and on the security log. An update in place still
  opens it. The terminal's `VAULT` lists the signed-in user's vaults (app,
  files, exe); `VAULT BIND <app id> <exe>` moves one to another exe;
  `VAULT DELETE <app id> CONFIRM` removes its key and files. Both are on
  the security log, close the vault in running apps, and are refused from
  another machine on the mesh.
- *On the disk*: `/etc/vaults` is now one of the paths no program may open
  (`access.rs` `sensitive`: admins read, logged; only the kernel changes).
  Each file is `<HMAC of its name>.vf`, so the names don't show: a
  64-byte header (a random file id, and the length sealed with the name as
  associated data, so a file moved to another name doesn't open), then
  4096-byte blocks, each AES-256-GCM with a random nonce and the file id
  and its index as associated data (a block can't be moved within a file
  or into another). `veil_file_stat` gives the app's length.
- *Not protected against*: someone who can write the disk putting back an
  older copy of a whole file or of one block (each still opens: there is
  no counter kept elsewhere); a crash between a block and the header (the
  bytes past the old length are lost, a torn block reads as
  `VEIL_DAMAGED`). Plaintext is in the kernel only while a call runs, and
  its buffers are wiped. A deleted vault's folder stays, empty: the VFS
  has no way to remove a folder.
- *A password reset* without the recovery key or the admin slot loses the
  master key, so the vault's key no longer opens: the app is refused ("its
  key doesn't open"), and `VAULT DELETE` starts a new vault.
- *Tested in QEMU* (4 CPUs; `sdk/tests/vault_test`: `vault_test.exe`
  with `sec.vault` in its Security profile, the same file copied to
  `other/`, and `vault_plain.exe` without the grant; the account had no
  password, so the master key opened through the system slot), across
  three boots of one disk:
  - First boot: 22 checks, 0 failures: names refused, NOT_FOUND, create,
    read, the app's length, case, 10000 bytes written past the end (the gap
    reads as zeros) and an edit across a block boundary read back,
    TRUNCATE, then a file kept for the next boot; after `sec.drop` the
    vault is refused. `other/vault_test.exe` was refused (bound to the
    first exe), `vault_plain` refused (not declared), `vault_test` in
    Performance Mode refused (only in its Security profile).
  - On the host, from the disk image: the three files were 4188, 4188 and
    16560 bytes (64 + 4124 per block), with hashed names; none held the
    text, the pattern or the zero gap the app wrote.
  - One byte of the big file's second block flipped on the host, then the
    second boot: the kept file read back, the big file's first block read,
    its second gave `VEIL_DAMAGED`, the others opened. `VAULT BIND` to
    `other/`: that exe then opened the vault, the first was refused.
  - Two files' contents swapped on the host, then the third boot: the
    first open gave `VEIL_DAMAGED` (the header's name check). `VAULT
    DELETE` without `CONFIRM` did nothing; with it, the key and 3 files
    went, and the next run made a new vault (0 failures).

**Left for N9:** nothing that doesn't wait on something else
(`perf.gpu` waits for WDDM W5, shadow stacks for CET support;
`sec.self_check` waited for the package format and was built in N10b,
§11).

### 11. Packages

Built in N10a (decisions 12 to 14): `veil_abi::package`, `veilpack
keygen`/`package`/`inspect`, `src/native/package.rs`, the `PKG` command and
the install dialog (`src/gui/install_dialog.rs`). A package (`.vpk`) is one
file that installs a native app, or a Windows program with a manifest (§8),
for the account that installs it.

- *Format* (`veil_abi::package`, shared by the kernel and `veilpack`):
  a header, then the files' bytes one after another.
  - Header: magic `VPK1`, the header's size, the format version, the
    developer's Ed25519 public key, the file count, then an index entry
    for each file (where its bytes are, its size, its path inside the
    package, how it is stored, flags, its BLAKE3 hash), the paths, and
    last the Ed25519 signature of everything before it. The hashes are in
    the signed part, so the signature covers every byte of every file.
  - One file is flagged as the entry: the program that runs. Its `.veil`
    manifest gives the app's ID, name, version and abilities, so a
    package has no second manifest that could disagree with the program's.
  - Paths are relative, `/`-separated, no `..` or empty parts, unique
    without regard to case (the volume is FAT), at most 200 bytes.
  - Files are stored as they are (encoding 0); the encoding field leaves
    room for compression without a new format.
  - The kernel streams it: the header is read and its signature checked
    first, then each file is hashed as it is copied.
- *Keys*: `veilpack keygen` makes a developer key; `veilpack package` signs.
  The key's fingerprint is the first 16 bytes of its BLAKE3 hash, shown in
  groups of four hex digits. Losing the key means users can't update the
  app (they remove it and install again). A key that still exists can hand
  an app over to a new one (*Key handover*, below).
- *Pinning*: the first install of an ID for an account pins the package's
  key to that ID. An update must be signed by the same key, or carry a
  handover from it, or it is refused and the security log says so. The pin
  outlives removal, so a package claiming a removed app's ID under another
  key is refused too; `PKG FORGET <id>` drops the pin of an app that isn't
  installed.
- *Key handover* (format 2): to change keys, or give an app to another
  developer, the old key signs a handover: `veilpack handover --key OLD
  --to NEW --id <app id>` (`--to` takes a key file, or the 64 hex digits
  `veilpack pubkey` prints, so the new owner keeps their key to
  themselves). Packages signed by the new key carry it: `veilpack package
  --key NEW --handover FILE ...`.
  - What is signed: `"VEILOS key handover 1"` padded to 24 bytes, the app
    ID's length (one byte), the ID, the old key, the new key
    (`veil_abi::handover_message`). So a handover is good for one app
    only, one way only.
  - In the package: after the index, 128 bytes each (old key, new key,
    the old key's signature), oldest first, at most 16. The layout check
    requires one chain, each handover's new key the next one's old key,
    the last one's new key the package's key, no key twice. The package's
    own signature covers them too. A package without handovers is still
    written as format 1.
  - The kernel checks every handover's signature with the app's ID from
    the program's manifest. One that fails refuses the package as changed
    after signing. If the account's pinned key isn't the package's, the
    package must carry a handover from the pinned key, and the chain
    from there leads to the package's key. Then the install moves the pin
    to the package's key, and the security log says from which key to
    which. The dialog shows "signed by a new developer key" and the old
    fingerprint; `PKG INFO` says the same.
  - A chain, not just the last handover, so an account still on a key
    two changes back can follow: keep giving every handover since the
    first key to `--handover` (veilpack puts them in order and refuses
    any that don't lead to the signing key).
  - Once an account's pin has moved, the old key has no say over it: a
    package signed by the old key, or by a key the old key hands over to
    later, is refused there. Where the pin hasn't moved yet, whoever holds
    the old key can still hand the app over. So a handover protects
    against losing a key you retire, not against a key that was stolen
    before the move. For a stolen key, users can only `PKG REMOVE`,
    `PKG FORGET` and install from a source they trust.
- *Where*: `/home/<user>/apps/<id>/`. The kernel keeps its record of each
  install in `/etc/packages/<user>/` (everyone reads `/etc`, only the
  kernel writes it): the pinned key, the version, and every file's path
  and hash. That record, not the files, is what `sec.self_check` and
  updates trust.
- *Updates* replace only the files the package lists and delete those the
  old package listed and the new one doesn't. Files the app made in its
  folder stay. The new files are written and checked in a staging folder
  before any old file is touched. If the entry program's path changes, the
  app's vault (`sec.vault`) moves with it: the same key signed both.
- *Removal* deletes the package's files and leaves the app's own; `PKG
  REMOVE <id> ALL` deletes the whole folder. The app's vault stays until
  `VAULT DELETE`.
- *In use*: installing, updating and removing are refused while a process
  runs a module from the app's folder, or while a file they would replace
  or delete is open anywhere (they work on the volume directly, so an open
  file would be left under its program as one that is gone).
- *Who*: only the user, through the terminal (`PKG`) or by opening a
  `.vpk` (a dialog with the name, version, abilities and the key's
  fingerprint, or "update, same developer"). No app can install one, and
  `PKG` is one of the commands a paired machine can't run here.
- *Start menu*: an installed app is pinned to its user's Start menu.
- *In the background*: checking a package (the signature, then every
  file hashed as it is copied into the staging folder) and putting it in
  place run on a kernel thread of their own, on the last CPU, not on the
  desktop's task: a 40 MB package used to freeze the desktop for about
  3.5 s. The dialog shows a progress bar meanwhile, with Cancel while the
  package is checked (the copy stops at the next 64 KiB and the staging
  folder is emptied); the terminal prints the result when it comes. One
  package job runs at a time, and `PKG LIST`/`REMOVE`/`FORGET` are refused
  until it ends. Signing out cancels a check; shutting down waits for an
  install to finish (or cancels it when nobody is there to ask).
  - Moving the work off the desktop's CPU first made it four times slower
    (13 s against 3.2 s). Measured: the block cache allocates a 512-byte
    box per sector, and with two CPUs allocating at once the kernel heap,
    a first-fit free list walked under one lock, fragmented into thousands
    of holes. 80,000 such boxes took 0.47 s on CPU 0 and 64 to 73 s on
    CPU 3 while the desktop ran, almost all of it waiting on the heap's
    lock. Blocks up to 2 KiB now come from a slab allocator
    (`mm/allocator.rs`, `slab`): one lock per size class, 64 KiB chunks,
    no walk. The same benchmark takes 0.12 s and 0.06 s; the package check
    takes about 4 s on either CPU, and the desktop keeps drawing.

**Built in N10b: `sec.self_check`** (ABI 1.13: `veil_self_check`,
`VeilSelfCheck`, `VEIL_SELF_INTACT`/`_CHANGED`/`_NOT_INSTALLED`;
`src/native/selfcheck.rs`). The app asks; the kernel answers from its
install record, never from anything the app or the package says.

- *Which install*: the exe the app was started from must be the entry
  program of the app installed under the app's own ID in the apps folder
  it is in (`/home/<user>/apps/<id>/<entry>`). A copy run from anywhere
  else, another app's folder, or a removed app is NOT_INSTALLED.
- *What's compared*: every file in the record is read again and its
  BLAKE3 hash compared with the one the signed package gave it (a missing
  file or another size counts as changed). And every file code runs from
  in the process (its exe, its DLLs, file views mapped executable) must be
  one of those files, the very one open at that path, or /SYSTEM's. So a
  program file moved away while it runs (to the Recycle Bin, say) and the
  genuine one put back in its place is still CHANGED: what runs is no
  longer the package's file. The answer gives the counts, the bytes
  hashed and the signing key's fingerprint; CHANGED names the files in
  the activity log and the security log.
- *Sealed while running*: this needed a fix first. Writes into a running
  program's file weren't refused (only emptying and deleting it were),
  and image pages are read from the file as they are touched, so code
  could be changed under a running program, after any check. Now a file
  is sealed in the VFS (`fs/vfs.rs`, `Seal`) from the moment the loader
  opens it, before its headers and manifest are read, until the last
  process running it ends: every write, resize, overwrite and delete of
  it is refused, whichever way it comes (a native or Windows handle, the
  file manager, `CP`, `RM`, the installer). Native apps get `VEIL_BUSY`,
  Windows programs `STATUS_ACCESS_DENIED`. Renaming stays allowed, as on
  Windows, and the seal and the open-file table follow any rename (before,
  only the Windows rename call moved the table's entry, so a file renamed
  by the file manager could be taken for a new one made at its old path).
  So INTACT holds for the program's code until it ends; its other files
  can still change after the call.
- *Not covered*: code an app generates at run time (Performance Mode's
  writable and executable memory), and /SYSTEM's DLLs, which only root
  changes.
- *Checked in QEMU* (`pkg_test` now calls it, in its Security profile):
  installed v1 was INTACT (3 files, 6182 bytes) and writing a byte of its
  own exe gave `VEIL_BUSY`; the copy in `holder/` was NOT_INSTALLED and
  got `VEIL_BUSY` too, while `CP` over it and `RM` of it said "a program
  is running from it"; after `CP` over the installed `notes.txt` the next
  run was CHANGED (1 file, named in the security log); v2 and v3 (renamed
  program) were INTACT after their updates; with the installed app
  running, its exe moved to the Recycle Bin in the file manager and the
  genuine one copied back, its next check was CHANGED, naming
  `/home/tester/.recycle/R0000001 (runs, not from the package)`. Windows
  `avx1` (four DLLs) and `hello_native_c` ran as before.

**As built in ABI 1.15** (2026-12-31): folders, the clipboard, keys held and
sound, which apps missed most.

- `veil_file_list` reads a folder in pages of entries, sorted by name without
  regard to case, with an open file's size as it is now. It needs
  `files.read` and is logged as a file outside the app's folder is. The vault
  can't be listed.
- `veil_clipboard_get` and `_set` (`ui.clipboard`) carry text, only while one
  of the app's windows has the focus: an app in the background can't watch
  what is copied, nor replace it. A refusal is logged.
- `VEIL_WINDOW_KEYS` in a window's `flags` asks for `KEY_DOWN` and `KEY_UP`
  (`native/ui.rs`, `key_change`), named by the layout's unshifted character or
  a word, and for the Shift, Ctrl and Alt flags on key and pointer events. A
  window that doesn't ask gets exactly what it did before. A key the desktop
  takes never comes. The kernel remembers which keys went down in which
  window: their release goes there, and when the keyboard goes elsewhere
  (another window, a field, Start, Search, a menu, the lock screen) they are
  let go at once, so none is stuck. Nothing comes while a field has the keyboard.
- `veil_sound_*` (`sound.play`) are streams of the kernel's mixer, as Windows
  programs' are. `veil_voice_*` in `veil.dll` play a sound that is whole in
  memory: the caller queues up to two seconds itself, so it starts at once,
  and a thread that ends when idle refills long and looping ones.

`tools/native_test/run.py` checks all of it in QEMU with
`sdk/tests/app_calls`, the sound by what the sound card was given.

**Since 2026-12-31 (after N10c): `veilpack new`, `ui` and `build`.** They
replaced the templates' `build.sh` files and `new_app.sh`'s own work, so an app
is started and built the same way in PowerShell as on Linux, with no shell
script. `veilpack ui` runs an app's scripts with the kernel's own interpreter
and renderer, built for the host, and says what is wrong with them on which
line. C apps get a small C library (`sdk/lib/veil_libc.c`) and short forms
(`veil_app.h`), Rust ones `veil::draw`. The guide is now `sdk/README.md` with
`sdk/docs`; `tools/sdk_test` compiles every example in it, and
`VEILOS-SDK-Windows.zip` and `-Linux.zip` in each release have it all. What follows is how it was first
built.

**Built in N10c: the SDK guide and templates.** `sdk/README.md` is the
guide (the crate's documentation already pointed there): tools on Linux
and on Windows, a first app, the program and its manifest (every
`veil.toml` key), abilities and what each lets an app do, the two modes
and every grant, windows from `ui.vsh`, threads, crews and the network in
brief, packages, keys, installing, updating and `sec.self_check`, finding
problems, and the status codes. Each statement was checked against the
code it describes; that turned up two things that are now said plainly:
`proc.start`, `ui.launch`, `ui.clipboard`, `perf.gpu` and `perf.prefetch`
are accepted in a manifest but nothing checks them yet, and what an app
with `console = false` prints goes to the kernel log (`DMESG`), not the
activity log (`veil.h`'s "the log" now says so, a documentation-only change
to `veil_abi`).

- `sdk/templates/c` and `sdk/templates/rust`: one app in each language, a
  window from `ui.vsh` with a counter the app keeps in `count.txt` in its
  folder (`files.read`, `files.write`), `abi` 1.2, `console = false`. Each
  has a `build.sh` that compiles, packs and packages it into `build/`
  (`build/app/`, the folder as installed, and `build/<app>.vpk`), and signs
  with `VEIL_KEY`, by default `~/.veilos/developer.key`, made on the first
  build: outside the project, so a template copied into a repository
  never carries the key into it (their `.gitignore` leaves out `*.key`
  too). The Rust one pins the nightly VEILOS is tested with in
  `rust-toolchain.toml`.
- `sdk/new_app.sh c|rust FOLDER ID [NAME]` copies a template, sets the ID
  and name, names the program after the ID's last part, and points the
  copy at the SDK by absolute path (`pwd -W` in Git Bash, for cargo).
- `sdk/examples` stay as the smallest console apps.
- *Checked*: both templates and a `new_app.sh` copy of each (a folder with
  a space, a name with `&`) built on Linux with no warnings. In QEMU both
  `.vpk`s installed with `PKG INSTALL`; each window counted, saved, came
  back with its count after being closed and started again, and reset;
  the C build also ran in place from its `build/app` copy, and `APPLOG`
  showed each start and its exit code 0. The windows came up larger than
  asked because the shipped `config.vsh` turns window tiling on
  (`WINDOW_TILES = (2,2)`, `WINDOW_STACK = False`): the guide says the size
  is a request.
- *Windows (Git Bash).* Reading the scripts against how Git Bash runs
  Windows programs (and against `win32/build.sh`, which works there) found
  five things that would have broken, each now fixed:
  1. Git Bash (MSYS) rewrites an argument that looks like a Unix path when
     it starts a Windows program, so `lld-link /nologo /entry:...` became
     file paths. The C script now gives `lld-link` dash flags
     (`-nologo -entry:veil_start ...`), and both scripts set
     `MSYS_NO_PATHCONV=1` and `MSYS2_ARG_CONV_EXCL='*'` when `cygpath` is
     present, so no argument is rewritten.
  2. With rewriting off, paths handed to Windows programs (`-I` for clang,
     `veil.lib` for lld-link, `--key` for veilpack) must be Windows paths:
     they go through `cygpath -m` (`winpath`), while the shell's own tests
     and `mkdir` keep the Unix form. (`new_app.sh` likewise keeps `$SDK`
     for the shell and gives cargo `pwd -W`.)
  3. LLVM's installer does not put it on `PATH` by default (`win32` calls
     it by full path for this reason). The C script looks in `LLVM_BIN`,
     then `PATH`, then `%ProgramFiles%\LLVM\bin`, and says how to install
     it when none has it.
  4. The Rust template linked with `lld-link`, so it needed LLVM too. It
     now uses `linker = "rust-lld"`, which every Rust toolchain carries
     (rustc runs it in its `lld-link` flavour); the Visual Studio C++ Build
     Tools rustup asks for are still needed to link cargo's build scripts
     (`build-std` builds `compiler_builtins`' build script for the host).
  5. A template copied out of the repository lost the repository's
     `*.sh text eol=lf`, so Git on Windows could check `build.sh` out with
     CRLF, which `sh` refuses. Each template now has its own
     `.gitattributes`, and `new_app.sh` copies it.

  These were checked on Linux by running every script under a simulated
  Git Bash: a minimal `PATH`, a `cygpath` that maps `/x/...` to `X:/...`,
  and `clang`, `lld-link` and `veilpack` wrappers that fail on any argument
  beginning with `/` or holding a Unix path, as Git Bash would hand them.
  Both templates and a `new_app.sh` copy of each built and packaged under
  it, and with no LLVM to be found the C build stops with the install
  message.
- *Checked on Windows*: in Git Bash on a Windows machine (rustup with the
  Visual Studio C++ Build Tools, LLVM from its installer), veilpack built
  on stable Rust, and a `new_app.sh` copy of each template built and
  packaged: the C one with `clang` and `lld-link`, the Rust one with
  `rust-lld` after rustup fetched the pinned nightly and `rust-src`. The
  first build made the developer key in `~/.veilos/`. One trap showed up
  on the way: cargo reads `.cargo/config.toml` from the folder it runs in,
  so building veilpack from inside the repository builds it for the
  kernel's target and fails with `can't find crate for core`; the guide's
  command runs it from outside.
- *The rest of the SDK's build scripts on Windows.* The scripts under
  `sdk/tests` and `sdk/examples` had the same faults as the templates:
  slash flags for `lld-link` and `llvm-lib`, and LLVM by bare name. They
  now take dash flags and source `sdk/build_env.sh`, which holds what they
  share: Git Bash's path rewriting off, `llvm_tool` (LLVM in `LLVM_BIN`, on
  `PATH` or in Program Files) and the veilpack lookup. Their paths are all
  relative, which Windows programs take as they are, so none needed
  converting. The Rust tests and `hello-rust` link with `rust-lld`, like
  the template. `sdk/build_veilpack.sh` builds veilpack from an empty
  folder outside the repository, so the trap above can't happen, and every
  "veilpack wasn't found" message names it. `ui_demo` no longer compiled
  (sec.input added `Event::Field`, and its `match` didn't cover it); it now
  ignores that event, as it has no field elements.
  *Checked*: every script built on Linux and under the simulated Git Bash
  (now with `llvm-lib` and cargo wrapped as Windows programs too, and LLVM
  off `PATH`), where the old scripts fail on `/nologo`. Slash and dash
  flags give byte-identical links (`-timestamp:1`), and `hello_native_rs`
  linked by `rust-lld` and by `lld-link` differs only in its timestamps,
  debug-info signature and checksum, so the committed test binaries were
  left as they are.
  On a Windows machine in Git Bash, `win_bridge` (clang, `lld-link`,
  `llvm-lib`, `veilpack pack --windows`) and `hello_native` (C, and Rust
  with `rust-lld`) built and passed `veilpack check`.
- *Getting an app into VEILOS without building VEILOS.* The guide's ways
  in were `tools/run.sh` (the whole kernel build, and QEMU on `PATH`, which
  its Windows installer doesn't do) or `mcopy` into an image (not on
  Windows). The release launchers (`run-windows.bat`, `run.sh`) now make a
  `shared` folder next to them and attach it as a second disk (QEMU's
  `fat:rw:`, AHCI port 1: `ide-hd` takes no read-only drive, and VEILOS
  mounts every disk but its own read-only, refusing writes outside the root
  volume), so it is always `/mnt/d1p0`. *Checked* in QEMU: the shipped
  `run.sh` makes the folder and VEILOS mounts it (empty) beside its own
  disk; with the C template's `.vpk` in it, `PKG INSTALL /mnt/d1p0/...`
  installed it and the installed app ran; the host folder was unchanged
  afterwards. Over 516 MB, QEMU refuses to start ("Directory does not fit
  in FAT16"), which the release README says. *Checked on Windows*:
  `run-windows.bat` with QEMU for Windows attached the folder (Disk d1p0 in
  the file manager), and a `.vpk` built in Git Bash from the C template
  installed from `/mnt/d1p0`, ran and saved its count.

## Proposed order

Each step ends with something that boots and can be checked, like the HAL and
Win32 plans.

| Step | Work | Done when |
|---|---|---|
| **N0** (done) | Pick `VEIL_BASE`. Create `veil_abi` (numbers, structs, status codes), the `veil.dll` skeleton, the `veil` Rust crate, `veil.h`/`veil.lib` generation, and `veilpack`. Delete `NativeSubsystem` + `toolchain::dispatch_native_syscall`. | `cargo check` passes for kernel and the new crates; `veilpack` turns a linked PE into a native one and rejects one that imports `kernel32`. |
| **N1** (done) | Loader recognises a native PE and creates the process with `VeilSubsystem`; manifest read and abilities fixed at start. Calls: exit, version/has, write to console, memory alloc/free/protect, file open/read/write/close/stat, every pointer validated. Activity log and `APPLOG`. A `hello_native` test app **in both C and Rust** in `storage/tests`. | Both `hello_native` builds print and exit from the terminal; a bad pointer returns an error instead of faulting the kernel; an undeclared ability is refused and logged; boot test passes. |
| **N2** (done) | Threads and crews: start a user thread on a named CPU, `veil_wait`/`veil_wake`, topology (CPU count; SMT siblings from CPUID), crew create/destroy; the `veil::crew` work-stealing runtime. | A `crew_bench` test reaches ≥3.5× on 4 CPUs in QEMU with no desktop stutter; 1 CPU runs correctly. |
| **N3** (done) | App windows with VSH: per-app interpreter and `AppHost`, `ui_runtime` rendering into a window, `veil_ui_set` / `veil_ui_next_event`, app theme override, user override script, `canvas` element. | A sample app's UI is defined entirely in its `ui.vsh`; editing the user override changes its colours and fonts on reload. |
| **N4** (done) | Window shapes and script-drawn frames: shape on `DesktopWindow`, painting, hit-testing, damage. | A rounded and a masked window draw and click correctly; dragging one leaves no artefacts. |
| **N5** (done) | Mesh trust: pairing, node keys, authenticated encrypted connections, unpaired nodes refused. | Two VMs (`run_dual.ps1`) pair; a third, unpaired, is refused. |
| **N6** (done) | Mesh kernels: new capsule kind, module-by-hash fetch, ability-less remote process, local fallback, `for_each_mesh`. | A job split across two paired VMs gives the same result as local; killing one VM mid-job still finishes. |
| **N7** (done) | The Windows bridge (§8): `VEIL_BASE` routed from `WindowsSubsystem`, manifests on Windows exes. | A Windows test exe runs a crew job and is refused a call it didn't declare. |
| **N8** (CPU part done) | Hardware view (§9), CPU part: `veil_hw_list` / `veil_hw_place` for CPUs (topology, SMT, performance/efficiency cores), crews on a CPU set, placement in the manifest, user override in VSH, `hw.inspect`. GPU sets follow as each piece exists: listing GPUs after WDDM W4, placement on one GPU with MG1 (after W7), split across a set with MG2. | `crew_bench` pinned to a CPU set uses only those CPUs; an `efficiency` app lands on efficiency cores on a hybrid test PC; the user's override beats the app's request. |
| **N9** (modes part and every grant done but those that wait: perf.gpu, sec.self_check, shadow stacks) | Modes (§10): a mode per process in the kernel (the global-flag checks asking about the process instead), Open in Security/Performance Mode in the right-click menus, the follow-or-stay popup on a switch, the per-mode profiles in the manifest, the switch protocol with deadline and forced revocation, `veil_mode_get`. Then the grants, cheapest and most useful first: `sec.drop`, `perf.writeback`, `perf.rings`, `sec.cells`, `sec.secret`, `sec.seal`, `perf.cores` and `perf.slice`, `perf.memory`, `perf.flows` and `sec.endpoints`, `sec.vault` (after the key-saving fix, done), `sec.input`. `perf.gpu` waits for WDDM W5, `sec.self_check` for the package format, shadow stacks for CET support. | An app opened in Security Mode on a Performance system gets write-through files, the firewall and W^X while other programs don't; a test app answers a switch within its deadline and one that doesn't still loses its Performance grants; a crew on reserved cores shows no other thread on them; secret memory is absent from a forced crash log. |
| **N10** (done: package format N10a, `sec.self_check` N10b, SDK guide and templates N10c) | SDK and docs: `veil.dll`, `veil.h` and the `veil` crate documented, C and Rust template apps, the native package format (feeds the `pkgmgr.rs` item in `V1_CHECKLIST.md`). | Someone else can build a native app in either language from the docs alone. |
| **Later** | Native-only means native apps need their own versions of what Windows programs get from DLLs: 2D/3D graphics on the GPU command model (`gfx/gpu_driver.rs`), the vendor-neutral compute and ray-tracing API (§9), file dialogs. Each gets its own plan when it's next. | |

N9 needs N1 and the event rings of N3; its grants can land one at a time.
N2 and N3 are independent once N1 is done; either can go first. N5 must come
before N6. N7 can come any time after N2. N8's CPU part needs only N2; its
GPU part waits on WDDM and the HAL's MG steps.

## Decisions

Answered on 2026-12-07:

1. **Executable format**: PE with a native subsystem value and a `.veil`
   manifest section.
2. **Native apps are native-only**: no Win32 DLLs. The native ABI provides
   faster or more efficient ways to do what Windows programs do, instead of
   going through the translation layer.
3. **Windows programs can opt in** through the bridge (§8), with more
   overhead; native is recommended.
4. **C and Rust from the start.** The language doesn't matter once the
   program is linked to `veil.dll` and packaged by `veilpack`.
5. **App scripts can act outside their own window**, but only with abilities
   declared before the app runs, and every such action is logged.
6. **Mesh scope**: local network first (machines on the same network,
   found by broadcast). The WAN relay (machines in other places, through a
   relay server) comes later, after pairing works on the LAN.
7. **Native apps see the real hardware** behind the logical devices and can
   ask for the best match by vendor, feature or objective (performance,
   efficiency), using one device or all that match (§9). Windows programs
   keep seeing one logical device per class.
8. **GPU programming in native apps goes through VEILOS's own compute and
   ray-tracing API**, which runs on every vendor's hardware, not through
   vendor APIs like CUDA (§9). It follows the principle of using all the
   hardware the user has.
9. **Native apps take part in the modes**: told about a switch, given time
   to adapt, and run under their own declared profile for each mode, with
   Performance and security grants Windows programs don't get (§10).
10. **Each app has its own mode**, the system's by default (decided
    2026-12-12). An app starts in the system's mode, or the opposite one from
    its right-click menu. When the system mode changes, a popup lets the user
    choose for each running app whether it follows or keeps its mode, so a
    suspect app can be held in Security Mode without slowing the rest of the
    system (§10).
11. **Paired nodes share one folder, not the disk** (decided 2026-12-16).
    A paired machine's DFS reads and writes reach only `/mesh` on the
    other, which every account there can use (§5, "As built in N5").
12. **Packages are signed with the developer's own key, pinned on first
    install** (decided 2026-12-19). No central authority: the first install
    of an app ID shows the key's fingerprint and pins it to that ID for the
    account; an update signed with another key is refused (§11).
13. **Any account installs, for itself** (decided 2026-12-19): into
    `/home/<user>/apps/<id>/`, no admin needed. The files are the user's,
    so the user's own programs can change them; the kernel keeps the record
    of what was installed where they can't (§11), which `sec.self_check`
    compares against.
14. **N10 builds the package format first** (decided 2026-12-19), then
    `sec.self_check`, then the SDK guide and templates written against the
    finished tools.
