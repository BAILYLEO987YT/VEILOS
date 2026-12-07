# VEILOS Native App ABI: design plan

Status: **plan, nothing built yet.** This document is the plan for VEILOS's own
application interface, the one native apps use instead of the Windows NT
personality. It is written against the code as it stands on 2026-12-07; every
"exists today" claim below names the file it was checked in.

## Goal

A native VEILOS app calls a fixed, named, versioned set of system calls (the
"native ABI") that gives it things a Windows `.exe` on VEILOS can't have:

1. **Crews ("super threading").** The app hands the system a job split into
   many small pieces; VEILOS runs those pieces on every CPU it has, and keeps
   them balanced.
2. **Mesh offload.** Pieces of a job marked as safe to ship can run on other
   trusted VEILOS machines (Cluster Mode, `VEILOS_DESIGN.md` §5).
3. **VSH-driven apps.** A VSH script that ships with the app (and one the user
   writes) controls the app's theme, fonts, window shape and the elements
   inside the app's window, the same way `SHELL.VSH` controls the desktop.

Windows programs keep the NT personality unchanged. These abilities are for
native apps only.

## What exists today (checked in the code)

| Piece | Where | State |
|---|---|---|
| Syscall entry | `arch/interrupts.rs` `syscall_entry` → `syscall_dispatch(id, a0..a3)` | Works for every process. 4 register arguments, more on the user stack (`interrupts::syscall_stack_arg`). |
| Per-process personality | `sched/process.rs` `Process.subsystem: Box<dyn Subsystem>`, `handle_syscall` runs the process's syscall filter first | Works. This is the hook a native personality plugs into. |
| `NativeSubsystem` | `nt/subsystem.rs` | Exists, routes `0x5000..=0x5FFF` to `userland/toolchain.rs::dispatch_native_syscall`. **No process is ever created with it**: the loader always uses `WindowsSubsystem` (`exec/loader.rs:279`). |
| `dispatch_native_syscall` | `userland/toolchain.rs` | A stub. `SYS_WRITE` reads the user buffer with `from_raw_parts` and no `user_ptr_ok` check, `SYS_OPEN` always returns 3, `SYS_READ` returns 0. **Not safe to build on**; replace it, don't extend it. |
| Executable loading | `exec/loader.rs`, `exec/executable.rs` | PE only (relocation, ASLR, W^X, DLL imports). `ElfFile::parse` exists but only prints. |
| User threads | `nt/process.rs` `start_thread` / `run_thread_here` | A new thread goes on `smp::AP_WORK_QUEUE`, the least-loaded AP takes it, and it **never moves CPU again** (`sched/kthread.rs` header). No way to ask for a CPU. |
| Kernel worker pool | `sched/workers.rs` `for_each(n, f)` | Spreads *kernel* closures over every CPU (3.7× on 4 CPUs, `HAL_DESIGN.md` 7B). Runs kernel code only; can't run user code. |
| CPU topology | `arch/smp.rs` | CPU count and APIC IDs only. No core / SMT-sibling / package information. |
| Mesh | `net/distributed.rs`, `net/task_capsule.rs` | Discovery, DFS, capsules, an offload broker (`sched/scheduler.rs`, `MESH_OFFLOAD_POLICY`). A capsule's "work" is the first line of its input run as a **terminal command** (`handle_task_capsule` → `execute_remote_command`). **No peer authentication**: nothing in `distributed.rs` verifies who a node is. |
| VNR | `userland/vnr.rs` | Kernel-side ring-buffer IPC and fibers, initialised and never used (October audit, `V1_CHECKLIST.md`). |
| VSH language | `vsh/vsh_lang.rs` | Pure interpreter with a `Host` trait (`set_system`, `call`, `add_element`, `element_prop`, `read_file`). Bounded steps and recursion. |
| VSH kernel host | `vsh/vscript.rs` | One global interpreter, `GLOBAL_ENGINE`, for the shell. |
| Element tree | `gui/ui_runtime.rs` | `panel row column menu button label divider icon`, live/snapshot properties, `border_radius`, gradients, shadows, cached layers. Draws the shell, not app windows. |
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
- Numbers are grouped by area, so a number tells you what it is:
  `0x01xx` process/memory, `0x02xx` files, `0x03xx` threads and crews,
  `0x04xx` sync (wait/wake), `0x05xx` windows/UI/VSH, `0x06xx` mesh,
  `0x07xx` system info. (A native process has its own dispatcher, so these
  never collide with NT numbers; we still avoid reusing the old `0x5000`
  stub range so nothing half-built is reachable by accident.)
- **Rules**: a number is never reused or changed in meaning; new behaviour
  gets a new call; argument structs start with a `size: u32` field so a struct
  can grow without breaking old apps; `veil_sys_version()` and
  `veil_sys_has(feature)` let an app check before calling something new.
- Every call returns a `VeilStatus` (0 = ok, negative = error), same idea as
  NTSTATUS. Results go out through pointers the kernel validates with
  `user_ptr_ok` before every read or write.
- Apps don't issue `syscall` themselves: they link **`veil`** (a Rust crate,
  plus a small C header generated from `veil_abi`) which gives the named
  functions: `veil::crew::run(...)`, `veil::ui::open_window(...)`, etc.

### 2. Native executable format

Recommended: **PE, marked as native**. A native app is a normal PE file with
a new `Subsystem` value (a number Windows doesn't use) and a `.veil` section
holding the app manifest (name, ABI version needed, requested abilities, VSH
files). Reasons:

- The PE loader already does relocation, ASLR, W^X and DLL imports; an ELF
  loader is all new code to reach the same place.
- The toolchain that builds the Win32 DLLs (`lld-link`) already produces PE.
- The loader checks the subsystem field and creates the process with the
  native personality instead of `WindowsSubsystem`. A native app can't call
  NT services and a Windows exe can't call native ones: each process has
  exactly one dispatcher.

(ELF is the alternative; see Open questions.)

### 3. Native personality (kernel)

New module `src/native/` (not `userland/`, which holds the unused stubs):

- `native/subsystem.rs`: `VeilSubsystem: Subsystem`, dispatching on
  `veil_abi` numbers. Replaces the `NativeSubsystem` stub, which is deleted
  together with `toolchain::dispatch_native_syscall`.
- One file per area (`proc.rs`, `file.rs`, `crew.rs`, `ui.rs`, `mesh.rs`),
  each call checked against the process's granted abilities (§7) before doing
  anything.
- Reuses what's there underneath: the VAD for memory, the VFS for files, the
  handle table for objects, `kthread` for threads, `ui_runtime` for elements.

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

### 6. VSH-driven apps

Each native app that opts in gets **its own VSH interpreter**, not the shell's
`GLOBAL_ENGINE`. Its host (`AppHost`, implementing `vsh_lang::Host`) only
reaches that app's window, so a script can't touch other apps or the desktop.

- **Where scripts come from**: `ui.vsh` shipped in the app package (the app's
  default look and layout), then the user's override
  (a per-user file such as `/USER/<name>/APPS/<app>.vsh`; path to be decided) if present, loaded after it, so the user wins.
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

### 7. Abilities and security

Each ability the app wants is listed in its manifest and granted per app:

| Ability | Lets the app | Default |
|---|---|---|
| `crew` | create crews, pin threads | granted |
| `crew.all_cpus` | use CPU 0 / every CPU | granted in Performance Mode, asked in Security Mode |
| `mesh` | submit mesh kernels | asked, and only with paired nodes and `MESH_OFFLOAD_POLICY` ≠ `Disabled` |
| `ui.script` | load `ui.vsh` | granted |
| `ui.user_script` | let the user's override script apply | granted (the user owns their machine) |
| `files.*`, `net.*` | as the existing `Capability` bits | as today |

These become new `Capability` bits in `security/capability.rs`, checked in the
native dispatcher, logged in the security log like other denials. The syscall
filter in `Process::handle_syscall` already runs first, so sandbox policy
applies to native calls with no extra work.

## Proposed order

Each step ends with something that boots and can be checked, like the HAL and
Win32 plans.

| Step | Work | Done when |
|---|---|---|
| **N0** | Decide the open questions below. Create `veil_abi` (numbers, structs, status codes) and the `veil` user crate skeleton. Delete `NativeSubsystem` + `toolchain::dispatch_native_syscall`. | `cargo check` passes for kernel and both crates. |
| **N1** | Loader recognises a native PE and creates the process with `VeilSubsystem`. Calls: exit, version/has, write to console, memory alloc/free/protect, file open/read/write/close/stat, every pointer validated. A `hello_native` test app in `storage/tests`. | `hello_native` prints and exits from the terminal; a bad pointer returns an error instead of faulting the kernel; boot test passes. |
| **N2** | Threads and crews: start a user thread on a named CPU, `veil_wait`/`veil_wake`, topology (CPU count; SMT siblings from CPUID), crew create/destroy; the `veil::crew` work-stealing runtime. | A `crew_bench` test reaches ≥3.5× on 4 CPUs in QEMU with no desktop stutter; 1 CPU runs correctly. |
| **N3** | App windows with VSH: per-app interpreter and `AppHost`, `ui_runtime` rendering into a window, `veil_ui_set` / `veil_ui_next_event`, app theme override, user override script, `canvas` element. | A sample app's UI is defined entirely in its `ui.vsh`; editing the user override changes its colours and fonts on reload. |
| **N4** | Window shapes and script-drawn frames: shape on `DesktopWindow`, painting, hit-testing, damage. | A rounded and a masked window draw and click correctly; dragging one leaves no artefacts. |
| **N5** | Mesh trust: pairing, node keys, authenticated encrypted connections, unpaired nodes refused. | Two VMs (`run_dual.ps1`) pair; a third, unpaired, is refused. |
| **N6** | Mesh kernels: new capsule kind, module-by-hash fetch, ability-less remote process, local fallback, `for_each_mesh`. | A job split across two paired VMs gives the same result as local; killing one VM mid-job still finishes. |
| **N7** | SDK and docs: the `veil` crate documented, a template app, the native package format (feeds the `pkgmgr.rs` item in `V1_CHECKLIST.md`). | Someone else can build a native app from the docs alone. |

N2 and N3 are independent once N1 is done; either can go first. N5 must come
before N6.

## Open questions (decided before or as each step starts)

1. **Executable format**: PE with a native subsystem value (recommended:
   reuses the loader and toolchain) or ELF (familiar to Rust's own targets,
   but a new loader)?
2. **Hybrid apps**: may a native app also load Win32 DLLs (for example to
   reuse `opengl32`), or is it strictly native-only? Native-only is simpler
   and keeps one dispatcher per process.
3. **Can Windows programs opt in** to any of this (for example a VEILOS-aware
   game using crews through a `veil32.dll`)? The current plan says no.
4. **Language**: Rust-only at first, with the C header generated later, or C
   from day one?
5. **App scripts' reach**: should an app's VSH be allowed any calls beyond
   its own window (notifications, launching other apps), and under which
   ability?
6. **Mesh scope**: LAN-only pairing first, or WAN relay included from the
   start (the relay client exists but has the same trust gap)?
