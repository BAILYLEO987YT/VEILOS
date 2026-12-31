# VEILOS: GPU drivers through WDDM

**Status:** in progress. W0 done. **W1 done (2026-11-21):** VEILOS loads
and runs Windows kernel drivers, and Windows programs talk to them (see
[W1 summary](#w1-summary)). **W2 done (2026-11-24, QEMU):** PnP drivers get
PCI devices with their resources and message-signaled interrupts, one stack
per device (see [W2 summary](#w2-summary)). **W3 done (2026-11-24, QEMU):**
VEILOS has its own dxgkrnl; a display-only driver takes the POST display
and VEILOS's desktop presents through it (see [W3 summary](#w3-summary)).
**W4: the desktop runs through NVIDIA's driver on the test PC (2026-12-02,
GTX 745, 581.80):** it sets the mode and its copy engine presents the
desktop; choosing the mode at run time through it isn't done (see [W4
progress](#w4-progress)). **W5: programs' command buffers complete on the
GPU (2026-12-13),** a first triangle included; recovery from a GPU hang
(TDR) isn't done (see [W5 progress](#w5-progress)). **W6 in progress
(2026-12-19):** Direct3D 11 programs that opt in draw and run compute
shaders on the GTX 745, with every shader stage, stream output (2026-12-21)
and unordered access views in draws (2026-12-22; see [W6
progress](#w6-progress)). Not started: W7.

## Goal

VEILOS should use real GPUs (NVIDIA, AMD, Intel, any generation their vendor
still supports) by loading **the vendors' own Windows display drivers**, the
ones a user downloads from nvidia.com, amd.com or intel.com. VEILOS provides
the interfaces those drivers expect, and the vendor supplies the code that
knows its hardware and keeps it current. No per-card code in VEILOS.

Windows drivers are the only form all three vendors ship for every
consumer GPU, with full 3D, video and compute, updated monthly. The other
route (Linux's open drivers through a Linux-API shim, as FreeBSD does) would
cover Intel and AMD but not NVIDIA's current driver, and its updates would
come from rebuilding Linux code, not from the vendor. VEILOS already runs
Windows programs, so the user-mode half of a Windows driver fits what it has.

## Where VEILOS is today (honestly)

- **One GPU is driven, once its driver is loaded.** With NVIDIA's driver
  loaded (`DRIVER LOAD`), the GTX 745 shows the desktop and runs Direct3D 11
  programs that ask for it (`VEIL_D3D11=gpu`). No other card has been tried.
  Without a driver the display is the framebuffer the firmware set up (UEFI
  GOP or VBE) at the firmware's mode, or the Bochs/QEMU adapter, and the GPU
  only scans that memory out to the monitor.
- **All other drawing is on the CPU.** The desktop, `src/gfx/gpu_driver.rs`'s
  command queue and `src/gfx/lgpu.rs` (the "logical GPU": a renderer that
  splits pixel work over every core) run on the CPU. So do Win32 Direct3D
  9/11 and OpenGL (`win32/d3d9`, `win32/d3d11`, `win32/opengl32` →
  `src/gfx/raster3d.rs`).
- **`src/gfx/gfx_api.rs` is a stub.** It once claimed DXVK/vkd3d; neither
  exists.
- Boot messages used to say "GPU-accelerated", "VRAM-backed swapchains",
  "D3D → VkIR → GPU". Stage W0 corrected them.
- What helps: Windows user-mode programs run (PE loader, ntdll, kernel32,
  user32, gdi32, d3d9/11, opengl32 of VEILOS's own), an NT object/handle
  model, a registry (`src/nt/registry.rs`), PCI with MSI/MSI-X
  (`src/hal/pci.rs`), and a PE image mapper (`src/exec/modules.rs`).
- **The kernel driver host exists (W1, W2).** `src/nt/ntos/` loads `.sys`
  images into ring 0 and provides the kernel interface they link against
  (ntoskrnl, hal, ksecdd, netio), including PnP, PCI resources and
  interrupts. Every ntoskrnl, hal and ksecdd import of the NVIDIA and Intel
  Arc kernel drivers resolves.
- **dxgkrnl exists (W3).** `src/nt/dxgk/` is VEILOS's display port driver:
  registration through displib, adapter PnP, the DxgkCb callbacks, the VidPN
  objects, and presenting. Since W4 a driver package's .inf is installed
  before the driver loads, and NVIDIA's `nvlddmkm.sys` `DriverEntry`
  and `StartDevice` succeed on a GTX 745. W5 added programs' devices,
  allocations, GPU address spaces and command submission through D3DKMT.

## What a Windows display driver needs

A WDDM driver package has two halves:

1. **Kernel-mode driver** (`nvlddmkm.sys`, `amdkmdag.sys`, `igdkmdn64.sys`):
   a PE32+ image linked against `ntoskrnl.exe`, `hal.dll`, and the display
   port driver `dxgkrnl.sys` (via `displib.lib`'s `DxgkInitialize`, which
   opens `\Device\DxgKrnl` and fetches dxgkrnl's registration function with
   an internal IOCTL). In `DriverEntry` it hands dxgkrnl a table of
   `DxgkDdi*` callbacks; dxgkrnl then calls those for everything and gives the
   driver a `DXGKRNL_INTERFACE` of `DxgkCb*` callbacks back.
2. **User-mode drivers**: DLLs loaded into each program. The Direct3D runtime
   loads the D3D UMD (`nvldumdx.dll`, …), named in the adapter's registry key,
   and talks to it through the documented D3D10/11/12 DDI; the UMD talks to
   the kernel through `D3DKMT*` calls (gdi32 → `NtGdiDdDDI*` system calls →
   dxgkrnl). OpenGL and Vulkan come as vendor ICDs that call `D3DKMT*` too.

So VEILOS must provide, in the kernel:

| Piece | What it is | Size |
|---|---|---|
| **Kernel driver host** | Load `.sys` images into ring 0, resolve imports against VEILOS's own `ntoskrnl`/`hal` exports, run `DriverEntry`. IRQL model, spinlocks, DPCs, timers, events, work items, system threads, pool and contiguous memory, MDLs, `MmMapIoSpace`, PnP and power IRPs with PCI resources, interrupts (MSI), registry and file access, ETW/WMI stubs, bug checks to the crash screen | Large: hundreds of exports, most simple, some (memory, IRQL) subtle |
| **dxgkrnl** | The display port driver: adapter start, `QueryAdapterInfo` (caps, memory segments), child devices and monitors, the VidPN model (topologies and modes, which the OS implements and the driver queries), mode commit, scan-out address, interrupts and DPCs, cursor | Large |
| **VidMm and VidSch** | Video memory manager (allocations, segments or GPU virtual addressing, paging and residency, fences) and the GPU scheduler (per-context queues, preemption, TDR when a GPU hangs) | Very large |
| **D3DKMT system calls** | The `NtGdiDdDDI*` calls UMDs and runtimes make: adapters, devices, contexts, allocations, submit, present, fences | Medium |

and in user mode:

| Piece | What it is |
|---|---|
| **Runtimes** | VEILOS's `d3d11`/`d3d12`/`dxgi` call the vendor UMD through the DDI instead of `raster3d`; `opengl32` loads the vendor ICD; a Vulkan loader for the vendor's Vulkan ICD |
| **Installation** | Read the vendor's INF: copy files, write the service and adapter class keys (`UserModeDriverName`, …). Later: run vendor installers (SetupAPI, driver store) |

Microsoft documents all of this in the Windows Driver Kit (headers and
docs). VEILOS ships none of Microsoft's binaries: its ntoskrnl, hal and
dxgkrnl are its own Rust, and test drivers come from Microsoft's MIT-licensed
Windows-driver-samples, built from source.

## Stages

Each stage ends in something that works and can be tested on its own.

| Stage | Contents | Done when | Tested on |
|---|---|---|---|
| **W0** | Honest status: boot messages, `gpu_driver.rs` / `gfx_api.rs` headers, this document | Nothing on screen claims GPU use that doesn't happen | ✅ Done |
| **W1** | **Import census, then the kernel driver host.** A host tool lists every import of the vendors' `.sys` and UMD files (by DLL and function) and how many VEILOS provides, which sizes and orders the ntoskrnl work. Then: map a `.sys`, apply relocations, resolve imports (unresolved ones refuse the load and are listed), the security cookie, `DriverEntry`, `DRIVER_OBJECT`/`DEVICE_OBJECT`, IRPs (`IoCallDriver`, `IoCompleteRequest`), pool, IRQL and spinlocks, DPCs, timers, events, system threads | A sample WDM driver (built from Windows-driver-samples) loads, creates its device, answers IOCTLs from a Win32 program and unloads | ✅ Done 2026-11-21, QEMU. Met with K1, VEILOS's own WDM test driver built with MSVC against the WDK, rather than a Windows-driver-samples driver ([W1 summary](#w1-summary)) |
| **W2** | **PnP, resources and interrupts.** `AddDevice`, `IRP_MN_START_DEVICE` with a `CM_RESOURCE_LIST` from PCI (BARs, MSI), `IoConnectInterruptEx`, power IRPs (`PoRequestPowerIrp`). Driver binding by PCI ID through the HAL (a "Windows driver" `hal::Driver`). The 41 imports the NVIDIA and Arc kernel drivers still lack after W1 are all here: device stacks (attach and detach, remove locks), device interfaces and properties, device registry keys, PnP notifications, the error log, `IoCancelIrp`, `ObOpenObjectByPointer`, `FsRtlRegisterFileSystemFilterCallbacks`. Also: DPCs queued from an interrupt run when IRQL drops, not on the next tick (W1's carried-forward list). `MmMapIoSpaceEx` and contiguous DMA memory already exist (W1) | A sample PCI driver (or a small one of our own built with the WDK headers) drives a QEMU device through its interrupt | ✅ Done 2026-11-24, QEMU. K2, VEILOS's own PnP driver for QEMU's `edu` device, runs two of them at once ([W2 summary](#w2-summary)) |
| **W3** | **dxgkrnl, display only.** `DxgkInitialize` registration, adapter start, `QueryAdapterInfo`, child relations and status, EDID, the VidPN objects, `CommitVidPn`, `PresentDisplayOnly`. The desktop presents through it | Microsoft's KMDOD sample (a display-only driver over the firmware framebuffer, built from source) runs the VEILOS desktop. Everything dxgkrnl keeps is per adapter from the start ([Several GPUs](#several-gpus)) | ✅ Done 2026-11-24, QEMU. K3, VEILOS's own display-only driver written the way KMDOD works, runs the desktop ([W3 summary](#w3-summary)). Not yet on the PCs |
| **W4** | **A vendor driver, mode-setting.** Load a real vendor `.sys`, get through `DriverEntry`, `StartDevice` and `QueryAdapterInfo`, enumerate monitors, commit a mode, scan out the desktop. Everything it calls that VEILOS lacks shows up here | The desktop at a mode chosen at run time, through the vendor driver | Real hardware: the test PC (GTX 745, NVIDIA 580.x, the last Maxwell branch) or the main PC (Intel Arc) |
| **W5** | **VidMm and VidSch.** Allocations, segments / GPU virtual memory, paging buffers, residency, monitored fences, contexts and submission, `DxgkDdiSubmitCommand`, interrupts → DPC → fence completion, TDR | A `D3DKMT`-level test program allocates, submits a vendor-built command buffer through the UMD and waits on its fence | Real hardware |
| **W6** | **User mode.** `NtGdiDdDDI*` system calls; VEILOS's `d3d11`/`dxgi` drive the vendor UMD through the D3D11 DDI; present through dxgkrnl | A D3D11 triangle and the D3D test programs (`storage/tests/d3d*`, `dx*`) render on the GPU, matching their `.ref` images | Real hardware |
| **W7** | D3D12 DDI; OpenGL ICD in `opengl32`; Vulkan loader and ICD; video decode; installing from the vendor's package; several GPUs working together: copies between adapters, and choosing a program's GPU ([Several GPUs](#several-gpus)) | Games run on the GPU | Real hardware |

W1 to W3 need no GPU and run in QEMU. From W4 on, testing is on real
hardware only: QEMU on a Windows host can't pass a GPU through. Logs go to
the screen and the crash log on disk (`src/sys/crash.rs`).

## W1 summary

**Done 2026-11-21.** VEILOS has a host for Windows kernel drivers.
`src/nt/ntos/` is VEILOS's own Rust implementation of the kernel interface
drivers are written against, plus a loader for `.sys` images. Windows
programs reach drivers the way they do on Windows.

### What exists

| Area | Where | What |
|---|---|---|
| Loader | `image.rs` | Maps a `.sys` into the upper half (PML4 slot 448, shared by every address space), relocates it, binds imports by name (a missing import refuses the load and lists every missing name), sets the /GS cookie, gives each section its own page rights (NX unless executable, read-only unless writable; CR0.WP on), runs `DriverEntry`. `DriverUnload` runs, then the image, `DRIVER_OBJECT` and extension are freed; a driver can be loaded again |
| Exports | `exports.rs` | 422 functions (ntoskrnl 399, hal 4, ksecdd 15, netio 4) and 13 data exports (object types, `KdDebugger*`, `SeExports`, the `Mm*` address limits). `MmGetSystemRoutineAddress` looks names up in the same tables |
| Kernel core | `ke.rs`, `dpc.rs`, `ps.rs` | IRQL as CR8 (as the WDK's inlines expect), spinlocks and queued spinlocks, events, semaphores, mutexes, waits with timeouts (every change to an object's state is under one dispatcher lock, so a wait for all of several takes every one or changes none: `tools/hosttests/tests/waits.rs`), kernel queues; DPCs, one-shot and periodic timers; system threads; work items. Waits below DISPATCH_LEVEL pause (another thread, or HLT) rather than spin. Time from the TSC |
| Per-CPU state | `src/arch/smp.rs` | VEILOS's per-CPU block carries the KPCR/KPRCB fields drivers read through GS (Self, CurrentPrcb, Number, CurrentThread, ProcessorIndex) at Windows' offsets; kernel threads and DPCs run with GS on it |
| Exceptions | `seh.rs` | `__try`/`__except`/`__finally` in drivers: CPU faults inside driver code and raised exceptions dispatch through the driver's `.pdata`; nothing handling one is bug check 0x1E |
| Memory | `pool.rs`, `mm.rs` | Pool (always zeroed), lookaside lists; MDLs (build, probe and lock, map into system space or into the calling program, partial, pages for an MDL); contiguous memory under a limit and boundary; `MmMapIoSpace(Ex)` cached, write-combining or uncached; physical addresses |
| I/O | `io.rs`, `ob.rs` | `DRIVER_OBJECT`, `DEVICE_OBJECT`, IRPs and stack locations, `IoCallDriver`, `IoCompleteRequest` with completion routines, device names and symbolic links, kernel handles |
| Executive and Rtl | `ex.rs`, `rtl.rs`, `rtlx.rs`, `crt.rs` | ERESOURCE, fast and guarded mutexes, SLists, interlocked lists, callback objects, Ex timers, UUIDs; strings, numbers, bitmaps, generic tables, SIDs, ACLs, security descriptors, time fields, registry queries; the CRT ntoskrnl exports, with one MSVC-sized printf for it and `DbgPrint` |
| Zw and Cm | `zw.rs`, `cm.rs` | Files on the VFS (`\??\C:\`, `\DosDevices\`, `\SystemRoot\`), devices by name, named events, links, handle duplication, LUIDs, the registry (open, create, query, set, enumerate), `ZwQuerySystemInformation` (basic, module list), `ZwLoadDriver`/`ZwUnloadDriver` from a Services key |
| ksecdd, hal, netio | `bcrypt.rs`, `misc.rs` | BCrypt: random, SHA-1/2 and HMAC, AES decryption (ECB, CBC, GCM). PCI configuration through `HalGet/SetBusDataByOffset`, the performance counter, stall. The netio module registrar (accepted, nothing attaches) |
| Programs to drivers | `src/nt/file.rs`, `src/nt/syscalls.rs`, ntdll, kernel32 | `CreateFile("\\.\Name")` sends IRP_MJ_CREATE with a real `FILE_OBJECT`; closing sends CLEANUP and CLOSE. `DeviceIoControl` is the `NtDeviceIoControlFile` system call: buffered, direct (the program's pages as an MDL) and neither |
| Terminal | `src/task/terminal.rs` | `DRIVER LOAD <path>`, `UNLOAD <name>`, `OPEN <dev>`, `IOCTL <dev> <code> [text]` (administrators) |

### How it was tested

All in QEMU (WHPX), on 1 and 2 CPUs. Nothing has run on real hardware yet.

- **K1** (`win32/tests/k1`, built output in `storage/tests/`):
  - `veiltest.sys` is a WDM driver built with MSVC against the WDK, as
    vendors build theirs. Its `DriverEntry` runs a 30-part self-test
    covering every area above. It passes as `3fffffff of 3fffffff`, and
    again after an unload and reload.
  - `k1test.exe` is an ordinary Windows program. It opens `\\.\VeilTest`
    and makes 45 checks through `DeviceIoControl`: every IOCTL method,
    the self-test result, waits inside its own request (system thread,
    timer, delay, work item, timer DPC), a driver page mapped into the
    program, the KPCR fields seen from a request, and an unknown code
    failing. It reports `0 failed`.
  - `layout.c` asserts at compile time that every structure offset
    `src/nt/ntos` uses matches the WDK headers. All match.
- **Stage criterion.** "Done when" asked for a Windows-driver-samples
  driver. K1 is VEILOS's own WDM driver instead, written to exercise
  exactly what the vendor drivers import, and covers more than a sample
  would. Windows-driver-samples is still the source for W3's KMDOD.
- **Import census** (`tools/import_census.py`, vendor files read locally,
  not kept): NVIDIA 581.80 `nvlddmkm.sys` and Intel Arc 32.0.101.9175
  `igdkmdnd64.sys` needed 399 distinct ntoskrnl functions between them
  before W1. After W1, 41 are missing, all listed under W2. Loading either
  vendor driver is still refused until W2 provides them.

### Carried forward from W1

Known gaps, each with the stage that needs it:

- ~~**DPCs queued at DISPATCH_LEVEL or above wait for the next 1 ms tick
  on the BSP.**~~ Done in W2: queuing one sends the CPU a self-IPI on a
  priority-class-2 vector, which the local APIC delivers as soon as CR8
  drops below 2 ([W2 summary](#w2-summary)).
- **Not supported yet, returning `STATUS_NOT_SUPPORTED` and logged the first
  time:** process virtual memory, sections, process and token queries and
  power information through `Zw*`; BCrypt asymmetric keys, signature
  checks and key derivation (no RSA or ECC in the kernel). The Arc driver
  imports `BCryptImportKeyPair` and `BCryptVerifySignature`. What it checks
  with them isn't known yet; if it verifies something at start-up, **W4**
  on the Arc needs RSA/ECC.
- **Accepted but never called:** process and image notifications, power
  setting callbacks, ETW, registry callbacks and bug-check callbacks. A
  driver that waits for one of these to fire will show it in **W4**.
- **Work items** each get a thread of their own instead of a shared pool.
  Fine at K1's rate; revisit if a GPU driver queues many.
- **Thread records live in the kernel heap**, which by Windows' address
  rules is in the user range. No driver seen so far checks this.
- **Small differences from Windows:** opening a device after its driver
  unloads fails with `ERROR_INVALID_NAME` (Windows: `ERROR_FILE_NOT_FOUND`).
  The system time drivers see is 1970 until NTP has answered.

## W2 summary

**Done 2026-11-24, in QEMU.** Windows PnP drivers get PCI devices the way
Windows' PnP manager gives them: a device stack per device, started with
its resources, with a message-signaled interrupt whose service routine
queues a DPC that runs as soon as IRQL drops. Each device is separate, so
two devices of one make share a driver and nothing else, which is what
[Several GPUs](#several-gpus) needs from here on.

### What exists

| Area | Where | What |
|---|---|---|
| Binding | `pnp.rs`, `image.rs`, `src/hal/mod.rs` | `DRIVER LOAD` of a driver with `AddDevice` hands it every PCI device no VEILOS driver runs whose hardware or compatible IDs (Windows' forms: `PCI\VEN_&DEV_&SUBSYS_&REV_`, `&CC_`, ...) match the `PCI\VEN_` IDs in its `.inf` beside the `.sys`, or IDs typed after the path. The HAL marks the device as the Windows driver's (`hal::claim`); `DRIVER UNLOAD` gives it back |
| PDOs | `pnp.rs` | VEILOS's own "PCI bus driver" makes `\Device\NTPNP_PCInnnn` for each device and answers what function drivers pass down: start (decode and bus mastering on), remove, capabilities (S0→D0, else D3), IDs, device text, bus information, target relations, `BUS_INTERFACE_STANDARD` (config space reads and writes; no DMA adapter yet), `IRP_MN_READ_CONFIG`/`WRITE_CONFIG`, power (always succeeds) |
| Starting | `pnp.rs` | `AddDevice`, then `IRP_MN_QUERY_CAPABILITIES`, then `IRP_MN_START_DEVICE` with raw and translated `CM_RESOURCE_LIST`s: every BAR (memory, with the large forms past 4 GiB, and I/O ports) and the interrupt; then `IRP_MN_QUERY_PNP_DEVICE_STATE`. Each device gets its Enum key (`Device Parameters`, `Service`, `Driver`, `ClassGUID`) and a Class driver key |
| Interrupts | `intr.rs`, `src/arch/interrupts.rs` | Each device gets its own vector (0x70 to 0x8F: IRQL 7 and 8), its MSI or MSI-X entry 0 pointed at it. `IoConnectInterruptEx` connects message-based, line-based (the same interrupt, without a message id) and fully specified routines. The vector's handler runs every connected routine at the vector's IRQL under its interrupt spin lock, then EOIs. `KeSynchronizeExecution`, `KeAcquire/ReleaseInterruptSpinLock` |
| DPCs | `dpc.rs` | A DPC queued at DISPATCH_LEVEL or above sends this CPU an interrupt on vector 0x2D (priority class 2). The local APIC holds it until CR8 drops below 2 and then runs the DPC queue, as Windows' DISPATCH software interrupt does. K2 measures 1 µs from service routine to DPC (it was up to the next 1 ms tick) |
| Device stacks and IRPs | `io.rs` | Attach and detach, the top and the base of a stack, opens reaching the top of the stack, `IoGetDeviceObjectPointer`, `IoEnumerateDeviceObjectList`, `IoBuildDeviceIoControlRequest` and `IoBuildSynchronousFsdRequest` (buffered, direct and neither; freed and copied back on completion), `IoForwardIrpSynchronously`, `IoCancelIrp` and the cancel spin lock, `PoCallDriver` |
| The rest | `iox.rs`, `pnp.rs` | Remove locks, the error log (to the serial log), named notification and synchronization events, I/O timers, stack limits, device and driver registry keys, `IoQueryFullDriverPath`, device properties (Windows' list) and property data, device interfaces (links, enable and disable, lists, their registry keys), interface-change notifications (with the existing interfaces when asked), `PoRequestPowerIrp` (device power, sent down the stack), `ObOpenObjectByPointer`, and accepted-but-unused file system filter callbacks, WMI registration, relation invalidation and eject requests |
| Terminal | `src/task/terminal.rs` | `DRIVER LOAD <path> [PCI IDs]`; `DRIVER` lists the devices Windows drivers run, with their vectors and interrupt counts |

Exports: 477 functions (ntoskrnl 454, hal 4, ksecdd 15, netio 4) and 13
data exports.

### How it was tested

In QEMU (WHPX, which runs VEILOS on one CPU), with two of QEMU's `edu`
teaching devices (PCI 1234:11E8: registers, a factorial unit and an
interrupt it raises on request, MSI capable).

- **K2** (`win32/tests/k2`, built output in `storage/tests/`):
  - `k2edu.sys` is a WDM PnP function driver built with MSVC against the
    WDK, with `k2edu.inf` naming the device. Per device it checks 22
    things: attaching above its PDO, device properties, registry keys,
    its interface, the resources, the registers through
    `MmMapIoSpaceEx`, config space through the bus interface and through
    `IRP_MN_READ_CONFIG`, `IoConnectInterruptEx`, 8 interrupts each
    reaching its service routine (at IRQL 7) and DPC, the DPC within
    500 µs, a factorial finished by interrupt, `KeSynchronizeExecution` at
    the device's IRQL, the remove lock, `PoRequestPowerIrp`, an I/O timer,
    an IOCTL to the other device's driver through
    `IoBuildDeviceIoControlRequest`, `IoCancelIrp`, interface
    notifications, the error log and named events, stack limits and the
    driver's path, and property data.
  - `k2test.exe` opens `\\.\VeilEdu0` and `\\.\VeilEdu1`: all 22 pass on
    both, the two have different PCI functions and vectors, and 5 more
    interrupts raised on device 0 reach device 0's routine only. It
    reports `0 failed`.
  - Unload removes both stacks (`IRP_MN_REMOVE_DEVICE`), frees the
    vectors and gives the devices back; loading again starts both again.
  - `win32/tests/k1/layout.c` checks every new structure offset (resource
    lists, `IO_CONNECT_INTERRUPT_PARAMETERS`, the message table, the bus
    interface, capabilities, remove locks, the error log packet, stack
    location parameters) against the WDK. All match. K1 still passes.
- **Import census.** Every ntoskrnl, hal and ksecdd import of NVIDIA
  581.80 `nvlddmkm.sys` and Intel Arc 32.0.101.9175 `igdkmdnd64.sys` and
  `igdkmdn64.sys` now resolves.

### Carried forward from W2

- **Display adapters are VEILOS's.** `graphics::LFB_DISPLAY_DRIVER` binds
  every display-class device at boot (or the firmware framebuffer stands in
  for it), so a Windows display driver can't claim one yet. Handing a GPU
  from VEILOS's framebuffer to its vendor driver is the POST-display
  hand-over **W3** plans ([Several GPUs](#several-gpus)).
- **One interrupt message per device.** A device gets one vector, through
  MSI or MSI-X entry 0. GPUs that want several MSI-X messages (one per
  engine) get one: **W4** shows whether a vendor driver minds.
- **No line-based (INTx) interrupts.** VEILOS doesn't read ACPI's PCI
  routing (`_PRT`), so a device without MSI gets no interrupt resource.
  Every GPU of the last fifteen years has MSI.
- **Interrupts go to the CPU that loaded the driver.** No spreading across
  CPUs, and only tested on one CPU (WHPX). The test PC is the first
  multi-core run.
- **No DMA adapters.** `IoGetDmaAdapter` and the bus interface's
  `GetDmaAdapter` give none; GPU drivers map their own memory, but **W5**
  may need them.
- **Power is D0 only.** Set and query power IRPs reach the driver and
  succeed; wait-wake isn't supported, and nothing sleeps (runtime power is
  W7's, for several GPUs).
- **Hot-plug doesn't tell Windows drivers.** PCIe hot-removal of a device
  a Windows driver runs marks it removed without `IRP_MN_SURPRISE_REMOVAL`.
- **The .inf is read for IDs only.** Its `AddReg` and `CopyFiles` sections
  (registry values display drivers read at start) are installation, **W4**
  and **W7**.
- **Opens by pointer stay open.** `IoGetDeviceObjectPointer`'s file object
  isn't closed when the driver dereferences it (no reference counts yet).

## W3 summary

**Done 2026-11-24, in QEMU.** VEILOS has a dxgkrnl of its own
(`src/nt/dxgk/`). A WDDM display-only driver registers with it the way it
does on Windows, takes the display VEILOS was showing, and VEILOS's desktop
presents through the driver; unloading the driver hands the display back.

### What exists

| Area | Where | What |
|---|---|---|
| Registration | `dxgk/mod.rs`, `ntos/zw.rs` | `\Device\DxgKrnl` at boot. displib (the WDK library every display driver links) loads the `DXGKrnl` service (built in: `ZwLoadDriver` answers "already loaded"), opens the device and asks it with internal IOCTLs 0x230047 / 0x23003F (full WDDM) or 0x230043 (display-only) for dxgkrnl's initialize routine; that routine keeps the driver's `DxgkDdi*` table (its own DDI version, per driver) and takes over the driver's AddDevice, dispatch routines and unload |
| Adapters | `dxgk/mod.rs`, `ntos/pnp.rs`, `src/hal/mod.rs` | A device object per adapter (`\Device\VideoN`) attached above the PDO, `DxgkDdiAddDevice`, then on `IRP_MN_START_DEVICE` `DxgkDdiStartDevice` with `DXGK_START_INFO` (a GUID and LUID per adapter) and the `DXGKRNL_INTERFACE`. A display driver may take a display adapter VEILOS's own display driver runs (`hal::claim_display`); it goes back to VEILOS's driver when the Windows driver unloads. Remove calls `DxgkDdiStopDeviceAndReleasePostDisplayOwnership` (display-only) or `DxgkDdiStopDevice`, then `DxgkDdiRemoveDevice` |
| Callbacks | `dxgk/cb.rs` | `DxgkCbGetDeviceInformation` (PDO, resources, the Class driver key, memory size), `AcquirePostDisplayOwnership` (the mode and framebuffer of the VEILOS head on the adapter's memory), `Read/WriteDeviceSpace` (config space), `Map/UnmapMemory`, `QueueDpc` (runs `DxgkDdiDpcRoutine`), `SynchronizeExecution`, `IndicateChildStatus`, `ExcludeAdapterAccess`, power components (accepted), ETW (dropped), the VidPN and monitor interfaces. The others answer `STATUS_NOT_SUPPORTED` and are logged once |
| Bring-up | `dxgk/mod.rs` | After start: `QueryChildRelations`, `QueryChildStatus`, the EDID (`QueryDeviceDescriptor`, header and checksum checked, preferred mode and monitor name read), monitor source modes (`RecommendMonitorModes`), a committed VidPN, `SetVidPnSourceVisibility`, then the head handed over |
| VidPN | `dxgk/vidpn.rs` | VidPN objects with topologies (paths with Windows' defaults: primary, identity scaling and rotation, sRGB, graphics, no protection, default gamma) and source, target and monitor mode sets (create, add, enumerate, pin, assign, release), through `DXGK_VIDPN_INTERFACE`, its topology and mode set interfaces, and `DXGK_MONITOR_INTERFACE`. A commit: `IsSupportedVidPn`, `EnumVidPnCofuncModality` (no pivot, then with the pinned source as pivot), the modes pinned, `IsSupportedVidPn` again, `CommitVidPn` |
| Presenting | `src/gfx/graphics.rs`, `src/gui/ui.rs`, `dxgk/mod.rs` | The head the driver took draws into a copy in system memory; every desktop update and cursor draw calls `DxgkDdiPresentDisplayOnly` with that rectangle. The crash screen still draws on the framebuffer itself |
| Drivers' view of time | `src/nt/kusd.rs` | `KUSER_SHARED_DATA` mapped read-only at `0xFFFFF78000000000` at boot, where drivers read interrupt and system time directly (NVIDIA's DriverEntry does) |
| Terminal | `src/task/terminal.rs` | `DRIVER` also lists display adapters: driver, kind, mode, presents |

### How it was tested

In QEMU (WHPX), with its standard VGA adapter (Bochs, PCI 1234:1111).

- **K3** (`win32/tests/k3`): `k3dod.sys` is a WDDM display-only driver
  built with MSVC against the WDK and displib.lib, written the way
  Microsoft's KMDOD sample works, with `k3dod.inf` naming any VGA adapter
  (`PCI\CC_0300`). `DRIVER LOAD /tests/k3dod.sys`:
  - registers (DDI version 0x11007, WDDM 3.2), takes the adapter from
    VEILOS's Bochs driver, gets its device information (the right PDO,
    resources, RAM, registry key) and the POST display (1024x768, pitch
    4096, X8R8G8B8, at 0xFD000000), and maps it with `DxgkCbMapMemory`;
  - reports one output with an EDID of its own (header and checksum
    good, "VEILOS K3", 1024x768 preferred), adds its monitor mode, fills
    the source and target mode sets, and accepts the VidPN dxgkrnl
    commits (1024x768, the POST mode);
  - then copies what the desktop presents: about 1000 presents and 250
    million pixels in the run's half minute, the terminal's output and
    the moving cursor among them. A screenshot taken after the hand-over
    shows the desktop, including text typed after it, which only the
    driver put on the screen.
  - `DRIVER UNLOAD k3dod` hands the display back (its current mode
    returned by `StopDeviceAndReleasePostDisplayOwnership`), the head
    draws directly again, and the adapter returns to VEILOS's driver.
- `layout.c` checks every structure offset `src/nt/dxgk` uses
  (initialization tables, `DXGKRNL_INTERFACE`, device and display
  information, children, present arguments, the VidPN interfaces, paths
  and modes) against the WDK. All match. K1 and K2 still pass.
- **Stage criterion.** "Done when" names Microsoft's KMDOD sample. K3
  follows KMDOD's design but is VEILOS's own, as K1 and K2 are; building
  KMDOD from Windows-driver-samples needs its source downloaded and stays a
  check to make.
- **NVIDIA's driver.** `nvlddmkm.sys` (581.80, loaded from a scratch image,
  not kept) first read `KUSER_SHARED_DATA` at its kernel address and
  faulted, which the mapping above fixed. Now its `DriverEntry` runs to the
  end: it prints its registry path, asks `ZwQueryInformationProcess` for
  something VEILOS doesn't answer yet, and returns
  `STATUS_OBJECT_NAME_NOT_FOUND`, a registry value its installer would
  have written. That is where W4 starts.

### Carried forward from W3

- **One output per adapter, one mode.** dxgkrnl commits one path (source
  0 to the first connected output) in the POST display's mode, since the
  desktop can't change size after boot. Several outputs, mode changes and
  hot-plug (`DxgkCbIndicateChildStatus` is recorded, nothing re-commits)
  come with **W4**.
- **Only the POST adapter is shown.** A display driver on another adapter
  starts and commits, but VEILOS has no head for it: a second GPU's
  monitors need the desktop to grow heads at run time (**W4**, [Several
  GPUs](#several-gpus)).
- **Full WDDM drivers register but don't render.** Their tables are kept
  and their adapters start; allocations, contexts and submission are
  **W5**. Their interrupt (`DxgkDdiInterruptRoutine`) isn't connected yet.
- **No hardware cursor.** K3, like KMDOD, has none; the cursor is drawn
  into the desktop's copy. `SetPointerPosition/Shape` come with W4.
- **Presenting is synchronous and whole-rectangle.** Every desktop update
  is one `PresentDisplayOnly` with one dirty rectangle; no moves, and no
  `DxgkCbPresentDisplayOnlyProgress`.
- **Not run on real hardware.** On the test PC the POST display is the
  firmware's framebuffer on the GTX 745; a display-only driver there would
  take it the same way.

## W4 progress

W4 is in progress. Its first part makes a vendor driver's package install
and its `DriverEntry` succeed, and starts a full WDDM adapter the way
dxgkrnl does, up to the point where a mode would be committed.

### First part (2026-11-25)

| Area | Where | What |
|---|---|---|
| Installing from the .inf | `src/nt/ntos/inf.rs`, `image.rs`, `pnp.rs` | `DRIVER LOAD` finds the driver's .inf (`<name>.inf` beside the `.sys`, else the .inf in its directory whose `ServiceBinary` is the driver: NVIDIA's is `nv_dispi.inf`) and does what Windows' setup does before a driver first runs. The install section is the one the models sections give the best of the devices' IDs (most specific hardware ID first), with the `.NTamd64`/`.NT` decorations. `[install.Services]` `AddService` writes the service key (`Type`, `Start`, `ErrorControl`, `ImagePath`, `Group`) and runs its `AddReg`, before `DriverEntry`. Before each `AddDevice`, `[install]` `AddReg`/`DelReg` go to the device's driver key and `[install.HW]` to its hardware key (`Device Parameters`). `[Strings]` and `%13%` etc. are substituted; every AddReg value type and flag is handled. Not done: `CopyFiles` (the package stays where it is), `Include`/`Needs`, co-installers |
| Standard keys | `pnp.rs`, `dxgk/mod.rs` | `Control\Class\{GUID}` for the device classes VEILOS files devices under, and `Control\GraphicsDrivers`, made at boot: every Windows has them and NVIDIA's `DriverEntry` opens both without checking |
| Kernel calls | `zw.rs` | `ZwQueryInformationProcess` on the System process (basic information, session, WOW64, image name). `ZwSetSecurityObject` accepted for a valid handle: VEILOS keeps no security descriptors on kernel objects (opening a device is for administrators, whatever its descriptor) |
| Tracing | `cm.rs`, `rtlx.rs`, terminal | `DRIVER TRACE [OFF]` logs every registry key and value a driver looks for and doesn't find, and process queries: how the missing installation was found |
| Full WDDM tables | `dxgk/mod.rs` | `DRIVER_INITIALIZATION_DATA` and `KMDDOD_INITIALIZATION_DATA` share their entries only up to `DxgkDdiQueryAdapterInfo` (0x88); after it the VidPN entries are at other offsets (`CommitVidPn` 0x150, not 0xD8). Each entry now has its offset in each kind of table (`Ddi`), checked in `layout.c`; before this a full WDDM driver's VidPN calls would have gone to the wrong functions |
| Interrupts | `dxgk/mod.rs`, `cb.rs`, `intr.rs` | A full WDDM adapter's interrupt is connected by dxgkrnl before `DxgkDdiStartDevice`, to `DxgkDdiInterruptRoutine` (with the message number when it is MSI). `DxgkCbQueueDpc`, the DPC and `DxgkCbNotifyInterrupt` use a per-adapter record reached through the DeviceHandle, never a lock an interrupt could find held. `DxgkCbSynchronizeExecution` takes the interrupt's lock. `DRIVER` shows the counts |
| Adapter information | `dxgk/mod.rs` | After `DxgkDdiStartDevice`: `DxgkDdiQueryAdapterInfo` for `DXGK_DRIVERCAPS` (WDDM version, pointer, scheduling and memory capabilities) and the memory segments (`QUERYSEGMENT`, or `QUERYSEGMENT3` from WDDM 2.0), logged and kept. Children, their status and the monitor's EDID are read as for display-only drivers; no mode is committed yet, since a full WDDM driver scans out an allocation and dxgkrnl doesn't make one yet |
| Stopping | `dxgk/mod.rs` | `DxgkDdiStopDeviceAndReleasePostDisplayOwnership` (the screen back to VEILOS), then `DxgkDdiStopDevice`, then the interrupt disconnected |
| Logs off a real PC | `src/sys/klog.rs`, terminal | `DMESG SAVE [path]` writes the whole kernel log (the last 128 KiB) to a file |

**NVIDIA in QEMU.** With `nv_dispi.inf` beside `nvlddmkm.sys` and the
GTX 745's ID typed (`DRIVER LOAD /tests/nvlddmkm.sys PCI\VEN_10DE&DEV_1382`,
since QEMU has no NVIDIA card), VEILOS installs from `[Section006]` (1245
service values) and NVIDIA 581.80's `DriverEntry` returns success: it
creates `\Device\NvAdminDevice`, registers with VEILOS's dxgkrnl as a full
WDDM driver, and unloads cleanly. With no card there is no `AddDevice`;
the next step is the test PC.

### On the test PC (2026-11-27/28)

NVIDIA 581.80's `StartDevice` succeeds on the GTX 745. What it took, in
the order the PC showed it (commits on `claude/wddm-w4`):

- **Diagnosing hangs off a real PC.** A hang watchdog on CPU 1 (NMI
  samples, `CRASH HANG`/`BUSY`, an on-screen banner), `DRIVER LOAD` on a
  kernel thread of its own so the desktop stays usable, the kernel log
  saved to `/var/log/driver-load.log` every 15 s, call tracing of every
  import and `DxgkCb*` callback, long-wait records, register dumps of the
  GPU (PFIFO, PBDMA, PGRAPH, the context-switch falcons, the display
  engine), the interrupt states the driver's routine sees and what it
  calls, its DPC runs, and the driver's memory objects saved to the stick.
- **ntos fixes it needed.** Timed operations; KMUTEX owners and
  recursion; per-thread `PsGetCurrentThreadId`; physical memory objects
  and ADLs (2.9) and the 2.4 memory callbacks; kernel-thread stacks in the
  upper half (NVIDIA treated lower-half parameter blocks as user mode);
  bus mastering on the bridges above a device; the desktop giving up the
  POST framebuffer at `AcquirePostDisplayOwnership` (its writes into BAR1
  were MMU faults); and `KeStallExecutionProcessor` at PASSIVE_LEVEL
  sharing the CPU. The last one: NVIDIA's start-up busy-waits for a
  display mode change that its own work item finishes, queued from a DPC
  on the polling thread's CPU, and VEILOS's kernel threads switch only
  where they choose to. The stall happened only when the display engine
  raised its supervisor interrupt, which explains runs that got through.
  K1 tests the pattern.
- **What NVIDIA reports.** WDDM 3.2, 13 engine nodes; segment 1 a 16 GiB
  aperture (system memory), segment 2 its 4 GiB of video memory (not
  CPU-visible). Its 1920x1080 primary: 0x870000 bytes (pitch 8192), 64 KiB
  aligned, segment 2 only, evicted to segment 1, accessed physically.

### Mode-setting plan

1. **Primary placed, mode committed** (`vidmm.rs`): the primary at the
   start of segment 2, `CommitVidPn` with it, `SetVidPnSourceAddress`,
   the source visible. The monitor shows what video memory held.
   **Done on the test PC (2026-12-01)**, the WDDM 3.2 way, each step a run:
   - the mode through `SetTimingsFromVidPn` (NVIDIA refuses `CommitVidPn`;
     the path list is structures, not pointers), the monitor powered (D0)
     first;
   - dxgkrnl's system process, device and context (`device.rs`): the
     process needs `DxgkCbReserveGpuVirtualAddressRange` (`gpuva.rs`) and
     token queries answered (LocalSystem); the context needs
     `EngineAffinity` 1 and `VirtualAddressing` (node 0: a 12 KiB DMA
     buffer in segment 1, 0x11a0 bytes of private data);
   - the scan-out through MPO3 (`SetVidPnSourceAddressWithMultiPlaneOverlay3`,
     one full-screen plane on the system context): NVIDIA's
     `SetVidPnSourceAddress` reads through a per-head object only its
     other paths register;
   - work items off the BSP and a yield at `KeLowerIrql` to PASSIVE (its
     mode set polls in one), and the desktop off the POST framebuffer.
   The monitor shows segment 2's first 8.4 MB as the primary: the old
   frame, read in the primary's layout (a jumble of colours).
2. **A paging context.** The system device and the paging context on
   the paging node (`CreateDevice`, `CreateContext` with `SystemContext`),
   the paging buffers (`QUERYSEGMENT`: 128 KiB in segment 1), and, since
   NVIDIA is a GPU-VA (GpuMmu) driver, the paging process's page tables
   (`CreateProcess`, page-table allocations, `UPDATEPAGETABLE` paging
   operations) as far as the paging buffer itself needs them.
3. **Submission and completion.** `BuildPagingBuffer`, `SubmitCommand`
   with a fence, the interrupt's `DxgkCbNotifyInterrupt` (DMA completed)
   and the DPC (`DxgkCbNotifyDpc`) completing it. Software scheduling only
   (no hardware scheduling, no preemption yet).
4. **The desktop into video memory.** The desktop draws into a system
   memory copy (as for display-only drivers). NVIDIA's primary isn't a
   linear image VEILOS can fill byte for byte (2026-12-01: the old
   frame, at the same place and pitch, showed as a jumble; writing a
   linear test pattern through the POST framebuffer's window turned the
   screen a single colour, black with alpha 0 and green with 0xFF), so
   a `TRANSFER` of rows won't show the desktop. Each present is the
   driver's blit instead: a standard staging allocation
   (`GetStandardAllocationDriverData`, `STAGINGSURFACE`) the CPU writes,
   in the aperture segment, and `DxgkDdiPresent` (Blt, staging to
   primary) on the system context, submitted with a fence: the driver
   converts to the primary's layout.
5. **K4**, a full WDDM test driver for QEMU, to develop 2 and 3 on: its
   "GPU" copies in software when a DMA buffer is submitted, raises the
   interrupt and completes the fence, so the paging path runs in QEMU.
   **Done in QEMU (2026-12-01)** for a WDDM 1.x driver with segments
   (`win32/tests/k4`, `src/nt/dxgk/gpu.rs`): the staging surface mapped
   into the aperture by a paging buffer, then every desktop present a
   `Present` blit, `Patch`, `SubmitCommand` with a fence the driver
   reports done (DxgkCbNotifyInterrupt); the desktop stays live through
   it (over 1,000 presents a run). Left for NVIDIA: GpuMmu, its DMA
   buffers and allocations at GPU virtual addresses (page tables,
   `SubmitCommandVirtual`), and opening allocations on the device.

Runtime mode changes still need the desktop to change size after boot,
which it can't yet (`src/gui/ui.rs` fixes it at boot).

## W5 progress

### W5a, first slice: D3DKMT adapter calls (2026-12-06)

Programs reach dxgkrnl the way a user-mode display driver does on
Windows: gdi32's `D3DKMT*` exports pass their Windows structure, layout
unchanged, to one system call, `VEIL_D3DKMT(op, args*)` (`win32/nt_abi`,
`kmt::*` ops). The kernel side is `src/nt/dxgk/kmt.rs`. It copies the
structure and any private data into kernel buffers before the driver sees
them, and keeps adapter handles per process, dropped when the process ends.

- Done: `EnumAdapters`, `EnumAdapters2` and `EnumAdapters3` (each adapter
  listed is opened, as on Windows); `OpenAdapterFromLuid`,
  `OpenAdapterFromGdiDisplayName` and `OpenAdapterFromDeviceName`;
  `CloseAdapter`; driver-private `Escape` (to `DxgkDdiEscape`, no device yet).
- `QueryAdapterInfo` types done:
  - `UMDRIVERPRIVATE`, passed to the driver's `DxgkDdiQueryAdapterInfo`;
  - `UMDRIVERNAME`, from the driver key's `UserModeDriverName`, one entry
    per D3D version; the package directory (`%13%`) is given as a
    `C:\` path;
  - `UMOPENGLINFO`, `GETSEGMENTSIZE`, `ADAPTERADDRESS`,
    `ADAPTERREGISTRYINFO`, `DRIVERVERSION`, `ADAPTERTYPE`,
    `PHYSICALADAPTERCOUNT` and `WDDM_2_7_CAPS`.
  - Other types are logged as "not done".
- The rest of what NVIDIA's `nvwgf2umx.dll` looks up (devices,
  allocations, synchronization objects, keyed mutexes) is exported but
  logs "isn't done yet" and fails: that is the next slice.
- K4 answers `UMDRIVERPRIVATE` and a test escape, and its .inf names a
  user-mode driver.

Tested with `kmt1.exe` (`win32/tests/w41`), which lists the adapters, queries
each one, passes K4's escape and checks that a closed handle is refused:

- **Windows:** passes against Windows' own dxgkrnl, which checks the
  layouts.
- **QEMU, K4:** the user-mode driver is `C:\tests\k4umd11.dll`, and the
  private data and the escape go through the driver.
- **Test PC, NVIDIA 581.80 on the GTX 745 (UEFI):** one adapter with
  2 sources, render and display, WDDM 3.2, PCI 01:00.0, 4044 MiB of video
  memory, and the user-mode driver `C:\tests\nvldumdx.dll`. NVIDIA
  refuses `UMDRIVERPRIVATE` with an all-zero buffer
  (`STATUS_INVALID_PARAMETER`): its user-mode driver fills in a request
  first, which is seen once `nvldumdx.dll` runs.

### W5a, second slice: NVIDIA's user-mode driver opens (2026-12-06)

`kmt2.exe` (`win32/tests/w42`, C against the WDK's D3D DDI headers)
loads the adapter's D3D11 user-mode driver as the D3D runtime does: it calls
`OpenAdapter10_2`, answers the adapter callbacks through D3DKMT, then calls
`GetSupportedVersions` and `CloseAdapter`.

Getting NVIDIA's loader (`nvldumdx.dll`) to hand over to its driver took
the following:

- **Missing imports.** Added the ones `nvldumdx.dll`, `nvwgf2umx.dll` and
  `nvgpucomp64.dll` need: power queries (a new `powrprof.dll`), ETW trace
  registration, boundary descriptors and private namespaces, processor
  topology, `GetCursorInfo` and friends, display-config queries (which
  answer `ERROR_NOT_SUPPORTED`), `GetCurrentPackageId` (no package) and
  `IsValidLocaleName`.
- **Signature checks.** The loader checks that the shader compiler,
  `nvgpucomp64.dll`, is signed by NVIDIA. It does this with crypt32:
  `CryptQueryObject` on the file's embedded signature, the signer info,
  `CertFindCertificateInStore`, and a test that the signer's name starts
  "NVIDIA ". It resolves `WinVerifyTrust` but doesn't call it.
  - Both are real now, in `win32/secur32` (`certs.rs`, `trust.rs`; its DLL is `sspicli.dll` since 2026-12-22, and `secur32.dll` forwards there); crypt32.dll and
    a new `wintrust.dll` forward there.
  - `WinVerifyTrust` checks the Authenticode image hash, the signer's
    signature over its attributes, and the chain to a code-signing root, for
    code signing. The roots are two DigiCert roots shipped in
    `win32/secur32/src/roots`, plus a few from Mozilla's list.
  - Not yet: timestamps (a certificate that expired after signing fails),
    revocation, catalogs, and Microsoft's roots.
  - `trust1.exe` compares the two implementations. For NVIDIA's DLLs, a
    tampered copy and unsigned files, every crypt32 answer and every
    `WinVerifyTrust` result matches Windows'. Windows' reported chain is one
    certificate longer: it goes through a cross-signed DigiCert root.
- **TLS for forwarder targets.** A DLL reached only through another DLL's
  forwarders was loaded without a TLS index or a DllMain: secur32, reached
  through crypt32. Its TLS then shared slot 0 with `nvgpucomp64.dll`, whose
  C++ runtime read the wrong per-thread epoch, skipped a static mutex's
  constructor and crashed on it. A module's forwarder targets are now
  loaded as its dependencies (`load_forward_targets`). `tls1.exe` checks a
  LoadLibrary'd DLL's TLS slot and a thread-safe static, on Windows and
  VEILOS.

In QEMU (the K4 test driver standing in for the GPU), `nvwgf2umx.dll` is
loaded, opens the adapter and sends its first private request
(`NVDA`-tagged, 49429 bytes) through `pfnQueryAdapterInfoCb`. K4 can't
answer it, so `OpenAdapter10_2` returns `E_NOTIMPL`, as expected there. On
the test PC, `nvlddmkm.sys` answers it.

**On the test PC (2026-12-06):** `OpenAdapter10_2` succeeds on the GTX 745
after its one `QueryAdapterInfo` callback (49393 bytes back), and
`GetSupportedVersions` lists 67 DDIs: D3D10.1 to 11.45 and D3D12 up to
12.80. `CloseAdapter` returns 0.

**Unloading the display driver.** `DRIVER UNLOAD` now runs on a kernel
thread on the driver CPU, as `DRIVER LOAD` does, with the 15 s log saves.
Each stop step is logged, and the log is saved before the driver is asked
to hand the display back and before `DxgkDdiStopDevice`. An unload is
traced: the saves run on a kernel thread on a third CPU, sample the
desktop's and the driver's CPUs and list long waits, and read no GPU
registers (the GPU may be powering down).

On the PC (2026-12-10) NVIDIA now unloads cleanly and the desktop comes
back. It took two fixes:

- **Thread objects.** `KeGetCurrentThread` (KPRCB.CurrentThread) pointed
  at VEILOS's own thread record. NVIDIA's stop waits on its worker
  threads' `KeGetCurrentThread` to end, so that wait never finished (only
  when freed memory happened to be reused). Every kernel thread now has a
  Windows thread object (type 6), signalled when it ends and kept a while
  after; a system thread's is the object its handle names. K1 tests this.
- **The framebuffer handed back.** NVIDIA returns its own 1920x1080
  framebuffer (0xC4000000, pitch 7680), not the firmware's. `give_back`
  wrote to it unmapped and page-faulted. It's now identity-mapped
  (write-combining) first, if it lies in a display device's memory BAR.

After that `DxgkDdiStopDevice`, `DxgkDdiRemoveDevice` and the PnP remove
return 0, and the image is freed.

### W5b, first slice: programs' devices, contexts and paging queues (2026-12-10)

`src/nt/dxgk/kmt.rs`, through gdi32's `D3DKMT*`:

- **Devices.** `CreateDevice` and `DestroyDevice`. A program's first
  device on an adapter makes its process object in the driver
  (`DxgkDdiCreateProcess`, not the system one); the object goes with its
  last device. The WDDM 1 command buffer and lists come back empty.
- **Contexts.** `CreateContextVirtual` and `DestroyContext`
  (`DxgkDdiCreateContext` with VirtualAddressing; the driver's private data
  is copied in and back).
- **Paging queues.** `CreatePagingQueue` and `DestroyPagingQueue`. Each
  queue's monitored fence is a kernel page mapped read-only in the program
  (`FenceValueCPUVirtualAddress`). Nothing pages yet, so it stays 0.
- **Escapes** may name the program's device and context.
- Everything goes when the program ends or the adapter stops (queues and
  fences, contexts, devices, process objects, in that order).

`kmt2.exe` now makes a kernel device, then the user-mode driver's own
device on the WDDM 2.0 interface (11.32): `CalcPrivateDeviceSize`,
`CreateDevice`, `DestroyDevice`. It answers the context, paging-queue and
escape callbacks through D3DKMT. Every other slot of the three callback
tables prints its name when called, so each run shows what a driver needs
next. K4 has a user-mode driver for this, `k4umd11.dll`
(`win32/tests/w42`).

- **Windows (Arc, Windows' dxgkrnl):** Intel's driver makes a paging
  queue, escapes, then asks for allocations (`AllocateCb`).
- **QEMU, K4:** device, paging queue (fence read through a read-only page),
  context with private data and a device escape, then teardown. Passes
  twice in a row, and K4 unloads after.
- **Test PC, NVIDIA:**
  - The driver process, device, two device escapes and the paging queue
    work.
  - `CreateSynchronizationObject2Cb` (four monitored fences) and
    `CreateSynchronizationObjectCb` aren't answered yet, which NVIDIA
    survives.
  - `CreateContextVirtual` (node 0, 3569 bytes private) fails:
    `DxgkDdiCreateContext` calls a `DxgkCb` callback VEILOS lacks and
    returns `STATUS_NO_MEMORY`. That is most likely
    `DxgkCbCreateContextAllocation` (a program context's own GPU memory).
  - Unload is clean after.

### W5b, second slice: context allocations and synchronization objects (2026-12-10)

- **Missing callbacks are named.** Each `DxgkCb` slot VEILOS doesn't fill
  has a stub of its own, which logs the callback by name the first time
  (no `DRIVER TRACE` needed).
- **Context allocations** (`src/nt/dxgk/ctxalloc.rs`):
  - `DxgkCbCreateContextAllocation` places one in the segment the driver
    prefers. In video memory that's the first fit clear of the primary and
    the present engine's page tables; in an aperture segment, cleared
    contiguous system pages.
  - `DxgkCbMapContextAllocation` takes a range of the owner's GPU address
    space. The owner is the process the device or context belongs to,
    recorded before the driver is asked to make it.
  - `DxgkCbDestroyContextAllocation` frees one, and so does the adapter
    stopping.
  - Not yet: page tables behind the mapping, paging the allocation in
    (`INIT_CONTEXT_RESOURCE`) and `DxgkCbUpdateContextAllocation`.
- **Synchronization objects** (`D3DKMTCreateSynchronizationObject`, `...2`
  and `DestroySynchronizationObject`):
  - A monitored fence is a fence page mapped read-only in the program,
    starting at the value asked. Its GPU address is reserved but not
    mapped for the GPU yet.
  - Mutexes, semaphores, fences and CPU notifications are recorded only.
- When a program that made a device ends, the kernel log is saved (a
  thread of its own), so its run is on disk without a driver unload.

Tests:

- **QEMU, K4:** `k4umd11.dll` makes a monitored fence (read back as 5)
  and a semaphore. K4 gives each program context a 64 KiB context
  allocation, mapped in the program's GPU space, and destroys it with the
  context.
- **Test PC, NVIDIA:** `CreateDevice` gets much further.
  - Four monitored fences and eight mutexes are made.
  - The context is made: `DxgkDdiCreateContext` makes three context
    allocations (0x17000, 0x11000 and 0x3000 bytes) in video memory,
    placed after the primary, and doesn't map them. The context's DMA
    buffers are 0x3000 bytes in segment 1.
  - Two device escapes (`0x01000090`) are refused by the driver
    (`STATUS_INVALID_PARAMETER`). Its kernel side also asked
    `ZwQueryInformationProcess` about another process, which VEILOS
    doesn't answer yet; the two may be related.
  - `AllocateCb` isn't answered, so `CreateDevice` fails
    (`E_NOTIMPL`), and everything it made is destroyed cleanly.

Next: allocations (`D3DKMTCreateAllocation2`, `DxgkDdiCreateAllocation`,
placement, `MapGpuVirtualAddress`), with the page tables for a program's
GPU address space.

### W5b, third slice: programs' allocations (2026-12-11)

- **Allocations** (`src/nt/dxgk/allocation.rs`, D3DKMT ops 17–26 and their
  gdi32 exports):
  - `D3DKMTCreateAllocation(2)` asks the driver
    (`DxgkDdiCreateAllocation`) with the program's private data, places
    each allocation, then opens them on the driver's device
    (`DxgkDdiOpenAllocation`, Create set). A resource's allocations are
    made together, and later ones can join it.
  - `DestroyAllocation(2)` closes and destroys them (`DxgkDdiCloseAllocation`,
    `DxgkDdiDestroyAllocation`), and so does the device or the program
    going away.
  - Placement is shared with context allocations (`vram.rs`): first fit in
    video memory, or cleared contiguous pages for an aperture segment.
    Video memory the CPU reaches is cleared; other video memory isn't yet.
  - `ReserveGpuVirtualAddress`, `MapGpuVirtualAddress` and
    `FreeGpuVirtualAddress` hand out ranges of the program's GPU address
    space. The page tables behind them aren't written yet.
  - `MakeResident` and `Evict` succeed with paging fence 0: everything is
    resident from creation until it's destroyed.
  - `Lock2` maps an allocation into the program (system memory, or video
    memory the CPU reaches); `Unlock2` takes it back.
  - Not yet: the allocation flags VEILOS can't honour (bits 1, 5, 11, 12,
    16 and 17) and `pSystemMem`, which are refused with
    `STATUS_NOT_SUPPORTED`.
- **Callbacks for handles:** `DxgkCbGetHandleData`, `AcquireHandleData`
  and `ReleaseHandleData`, `GetHandleParent` and `EnumHandleChildren`.
- **D3DKMT calls run with interrupts on.** A driver call that waits on its
  own interrupts, DPCs or work items no longer stops the CPUs that need
  them.
- **Finding a freeze:**
  - From a program's first D3DKMT call, a thread on another CPU (not the
    program's, the driver's or the desktop's) saves the kernel log every
    3 s while it has changed.
  - If a call has run for 8 s, that thread samples the program's CPU (the
    watchdog's NMI) and logs where it is, at what IRQL, and the driver
    functions on its stack.
  - When the program ends, its exit code is logged and the log is saved.

The freeze on the test PC: NVIDIA's `DxgkDdiOpenAllocation` calls
`DxgkCbAcquireHandleData`, which VEILOS didn't have yet. Its placeholder
returned `STATUS_NOT_SUPPORTED`, but this callback returns a pointer, so
the driver used `0xC00000BB` as its allocation's data and hung. The
placeholder's "missing callback" line never reached the log, because it is
written after the call. The log saved one step at a time while the
driver's calls were traced showed the callback as the last thing called.

Tests:

- **QEMU, K4:** `k4umd11.dll` makes a resource of two allocations (8 KiB
  in the aperture, 64 KiB of video memory) and one more allocation, makes
  them resident, reserves 1 MiB of GPU space and maps each allocation (the
  video one inside the reserved range), writes and reads each back
  through `Lock2`, evicts them, and frees everything with the device. K4
  opens the first allocation through `AcquireHandleData` and
  `ReleaseHandleData`, as NVIDIA's driver does, and the rest through
  `GetHandleData`. Video memory reads back as zero. A 10 s escape checks
  the stuck-call sampler. Both runs pass and K4 unloads.
- **Test PC, NVIDIA:** `CreateDevice` gets to its first command
  submission.
  - 38 allocations are made, opened, mapped in the program's GPU space
    and freed. Most are 16–128 KiB in segment 1 (system memory); one,
    768 KiB, is in video memory.
  - 22 `Lock2`s, 28 `MakeResident`s, two contexts and 113 synchronization
    objects succeed.
  - `pfnSubmitCommandCb` is called twice and kmt2 doesn't answer it yet,
    so `CreateDevice` fails (`E_NOTIMPL`). Everything is destroyed cleanly
    and kmt2 exits with 0.
  - Also unanswered: `pfnPerformAmortizedProcessingCb` and
    `QueryAdapterInfo2` type 1.

Next: command submission (`pfnSubmitCommandCb`, then `D3DKMTSubmitCommand`
to `DxgkDdiSubmitCommandVirtual`), with page tables for the program's GPU
address space so the GPU can reach what it's given.

### W5b, fourth slice: programs' page tables (2026-12-12)

`src/nt/dxgk/procmmu.rs` writes the page tables behind a program's GPU
address space, for a GpuMmu driver where the present engine runs (NVIDIA):

- Each program's process gets a root table (8192 entries, 64 MiB each) in
  video memory, written through PRAMIN in the present engine's format.
  Leaf tables (4 KiB pages, 64 MiB each) are added as ranges are mapped.
- `MapGpuVirtualAddress` and `DxgkCbMapContextAllocation` write the
  entries: video memory (memory kind 0, pitch), or system memory as
  non-coherent (7) or, for cached memory, coherent (5).
- Each of the program's contexts gets the root through
  `DxgkDdiSetRootPageTable` as soon as it's made.
- Entries are cleared when an allocation or a range is freed, and the
  tables go back with the process or the adapter.
- Not yet: TLB flushes after entries change (`DXGK_OPERATION_FLUSH_TLB`).
  Entries are only added before first use, so nothing is remapped while
  the GPU may hold it.

Tests:

- **QEMU, K4:** not GpuMmu, so no tables; the allocation test passes as
  before.
- **Test PC, NVIDIA:** the program's root went in video memory, both
  contexts took it, and all 38 mappings read back as written (two root
  entries, the 8–9 GiB range). `CreateDevice` stops at `pfnSubmitCommandCb`
  as before, nothing faulted, and kmt2 exits with 0.

Next: submission (`pfnSubmitCommandCb` through `D3DKMTSubmitCommand` to
`DxgkDdiSubmitCommandVirtual` on the program's context).

### W5b, fifth slice: programs' command buffers reach the GPU (2026-12-12)

`D3DKMTSubmitCommand` (D3DKMT op 27, `src/nt/dxgk/submit.rs`) hands a
program's command buffer to the driver's `DxgkDdiSubmitCommandVirtual`
on the context's node. The user-mode driver's private data is copied into
a buffer of the context's size, and fences come from one sequence per node,
which the present engine (gpummu.rs) shares. Completion is the node's own
`DMA_COMPLETED` notification (node at +0xC), never the adapter-wide count.

What it took on the GTX 745, in order:

- **Thread start race** (`mm::memory::map_page`): seven of NVIDIA's
  user-mode driver threads started at once, and two lost their TEB pages
  when two CPUs made the same new page table. Mapping now holds a lock.
- **Programs' event handles in drivers** (`ntos/ob.rs`): right after making
  a context, NVIDIA's user-mode driver sends escape `0x01000090` with its
  events, and the kernel driver references them with
  `ObReferenceObjectByHandle(UserMode, ExEventObjectType)`. VEILOS knew
  only kernel handles, the escape was refused, the context was never
  registered, and NVIDIA refused every command buffer (its handler takes an
  unregistered context's buffers only as kernel paging work). A program's
  event now gives a pool KEVENT tied to it: `KeSetEvent`/`KeResetEvent`/
  `KeClearEvent` reach the program's event.
- **`QueryAdapterInfo2` type 2** (an application-specific driver blob, kept
  by the runtime): answered "none" (the buffer back as it came). Answering
  "not implemented" made `CreateDevice` fail with that code.
- **Monitored fences for the GPU** (kmt.rs): each fence page is mapped
  (cache-coherent) at its GPU address in the program's space.

Result on the PC: NVIDIA's D3D11 user-mode driver makes its device; its
copy-engine buffer (node 5) completes in 1 ms and the GPU writes the
program's monitored fences. Its graphics-engine buffers (node 0) are
accepted but don't complete within a second, and write no fences: next.

While submission is new, a refused buffer is tried once more with the
user-mode driver's own private data size (one buffer was refused with the
context's size and accepted with the user-mode driver's).

**The graphics engine (2026-12-12, later).** Its first buffer raised a GPU
page fault (`DMA_PAGE_FAULTED`, kept by the interrupt callback and reported
with the submission): a write to GPU address 0. NVIDIA's graphics contexts
make three context allocations with `MapGpuVirtualAddress`, which asks
dxgkrnl to map each one in the context's GPU space and hand the address to
the driver in an `INIT_CONTEXT_RESOURCE` paging operation. VEILOS now does
that before the context's first submission (`ctxalloc::init_for_context`,
`gpummu::init_context_resource`): no fault since, and the refusal with the
context's private data size went with it.

The graphics buffers still don't complete. When one doesn't, the engines'
registers are logged (`gpu::log_engines`; meanings from nouveau's
documentation). On the PC: the graphics engine has the program's channel
context loaded (FECS's current context is its instance) and is idle with
no exceptions; PBDMA 0 has the channel with no interrupts, stopped at GP
entry 0x73 of 0xf9 with the buffer's first graphics methods queued (bind
0xA140 on subchannel 2, 0x902D on 3); the scheduler is enabled. Nothing is
in error: the handover from PBDMA to the graphics engine is waiting.

**Graphics buffers complete (2026-12-13).** The waiting was an empty
graphics context. NVIDIA's graphics context allocation sets
`ExplicitResidencyNotification` (DXGK_ALLOCATIONINFOFLAGS 0x10000): dxgkrnl
must tell the driver where it is resident (`NOTIFY_RESIDENCY`, paging
operation 15) before using it. VEILOS didn't, so at `INIT_CONTEXT_RESOURCE`
NVIDIA asked its resource manager (a deferred `0x2080012d` call) to
initialize the context at physical address 0, and FECS loaded a context
nobody had written. VEILOS now sends `NOTIFY_RESIDENCY` (segment and offset)
first (`gpummu::notify_residency`): the context gets its image and both of
kmt2's graphics buffers complete in a millisecond. Still to do: notify
non-residency before such an allocation is freed.

Found with breakpoint probes (`src/nt/ntos/probe.rs`): with `DRIVER TRACE`
on, an int3 at each listed address in a driver; a hit logs the registers
and memory the probe asks for, puts the byte back and resumes. The list is
kept empty between investigations, since addresses belong to one build.

**First picture from the GPU (2026-12-14).** `kmt2 render` uses NVIDIA's
D3D11 driver the way a program would. It makes a 64x64 R8G8B8A8 render
target, clears it to (1, 0.5, 0.25, 1), copies it to a staging texture,
flushes, maps it and checks every pixel. On the test PC all 4096 pixels
read `ff407fff`. Both submissions completed: the 3D engine's (node 0) and
the copy engine's (node 5). D3D lets 0.5 round to 127 or 128, so the test
allows each channel to be one off. Three things were missing:

- **Memory kinds.** VEILOS mapped every video memory page as pitch (kind 0).
  The 3D engine writes NVIDIA's render targets block-linear, so it stopped
  with "3D-C MEMLAYOUT Violation". Now, when a program maps a video memory
  allocation, VEILOS has the driver build an `UPDATE_PAGE_TABLE` paging
  buffer (operation 11) for it, with the allocation's handle and the
  driver's process object, and doesn't submit it. NVIDIA's buffer starts
  with the entries it would write, so VEILOS writes those
  (`procmmu::use_driver_entries`). The render target got kind 0xfe; other
  allocations got 0. Naming dxgkrnl's process handle instead of the
  driver's object stopped the PC.
- **Fence signals and waits.** These D3DKMT calls are now implemented
  (ops 28-31): `SignalSynchronizationObjectFromGpu2`,
  `WaitForSynchronizationObjectFromCpu`, `WaitForSynchronizationObjectFromGpu`
  and `SignalSynchronizationObjectFromCpu`. A program's command buffer has
  finished by the time `SubmitCommand` returns, so a signal "from the GPU"
  takes effect at once, and a wait checks the values. NVIDIA passes a
  value (0) where an array of values is expected, and it signals its
  mutexes too (a no-op here). When the signal failed, NVIDIA treated its
  device as removed.
- **kmt2's callbacks.** kmt2 now answers `SetPriorityCb` (a hint) and
  `SetErrorCb`.

**First triangle (2026-12-16).** `kmt2 triangle` also draws over the
cleared target, the way a D3D11 program does:

- It makes shaders: `tri_vs.hlsl` builds the three corners from
  `SV_VertexID`, so there's no vertex buffer or input layout, and
  `tri_ps.hlsl` returns a constant colour. fxc compiles them, and
  `shaderhdr.py` extracts the program tokens the driver takes.
- It makes D3D11's default rasterizer, blend and depth states, with
  culling off.
- It sets the viewport, the render target and a triangle list, then
  calls `Draw(3)`.

The triangle covers the upper-left half. Every pixel is checked against
what Windows' WARP rasterizer draws for the same shaders; pixels on the
diagonal are skipped. It passed on the test PC the first time: all 1953
inside pixels were `ffffbf40`, the rest were the clear colour, and the
3D engine's buffer completed in under a millisecond. VEILOS needed no
changes for the draw.

## W6 progress

### W6a: Direct3D 11 programs on the GPU through d3d11.dll (2026-12-17)

VEILOS's `d3d11.dll` can now make its device on the adapter's own D3D11
user-mode driver, as Windows' runtime does, so an ordinary program's
calls reach the GPU. `win32/d3d11/src/hw/` is the C test `kmt2` redone in
the DLL:

- it opens the adapter's driver (`OpenAdapter10_2`);
- it makes a kernel device and the driver's device on the WDDM 2.0
  interface (11.32);
- it answers the driver's callbacks through gdi32's D3DKMT calls.

The structures are Windows'. `win32/d3d11/ddi/layout.c` prints every
offset, size and function-table slot MSVC gives them from the WDK's
headers, and `ddi/gen.sh` writes that into `hw/layout.rs`. Nothing is
copied by hand.

On the GPU so far:

- buffers and 2D textures, including initial data;
- render target views;
- clears, CopyResource, CopySubresourceRegion and UpdateSubresource;
- Map, through the function the runtime would pick: staging, dynamic
  vertex/index buffer, dynamic constant buffer, other dynamic, or the
  generic one.

Present copies the back buffer into a staging texture on the GPU and the
CPU puts it in the window, as GDI does. Shaders, states and draws still go
through the software path: next.

For now a program opts in with `VEIL_D3D11=gpu` (`gpu trace` logs every
callback) and a HARDWARE device. If the GPU device can't be made, device
creation fails (`DXGI_ERROR_UNSUPPORTED`) rather than quietly falling back
to software.

Two things that `kmt2`'s globals had hidden:

- **The runtime's handles are memory.** NVIDIA reads through the
  runtime's adapter handle during `CreateDevice`. The adapter, device and
  core-layer handles are now zeroed blocks; the device's first word points
  to VEILOS's device.
- **`pfnEscapeCb` takes the adapter.** Its first parameter is the
  runtime's adapter, unlike the other device callbacks; the device is the
  structure's `hDevice`.

Tested with `dxg1.exe` (`win32/tests/w43`). It makes a HARDWARE device and
swap chain, then checks five things, each read back through a staging
texture: a clear, an upload, an update plus a region copy, a dynamic buffer
written through Map, and the back buffer. Then it cycles its window
through colours for 3 seconds.

- **Windows:** passes with Windows' own D3D11, which checks the test.
- **QEMU:** passes on the software renderer (`dxg1 soft`). The GPU path
  fails cleanly with no GPU, and with K4, whose driver has no resource
  functions.
- **GTX 745 (2026-12-17):** passes. The window cycled colours on screen.
  The clear reads `ff407fff`, the GPU's rounding (the software renderer
  gives `ff4080ff`). The driver made 100 submissions, 98 on the 3D engine
  and 2 on the copy engine, and all completed.

### W6b: shaders, states and draws on the GPU (2026-12-18)

On the GPU path, `d3d11.dll` now gives the driver the program's whole
pipeline, so draws run on the GPU too. `win32/d3d11/src/hw/pipe.rs` holds
it:

- vertex and pixel shaders, from the program's own bytecode, with their
  signatures built from its declarations;
- input layouts;
- blend, depth-stencil, rasterizer and sampler states;
- shader resource and depth-stencil views;
- Draw, DrawIndexed, DrawInstanced and DrawIndexedInstanced, plus depth
  and stencil clears and GenerateMips.

The pipeline is only brought up to date at a draw. VEILOS keeps what it
last set on the driver and sends only what differs, as the runtime does.
Where the program set no state, VEILOS's own default state objects stand in.

Not on the GPU yet: geometry, hull, domain and compute shaders, unordered
access views, stream output, DrawAuto and indirect draws, and cube
textures. A draw that needs one of them is left out, with a line in the
log, rather than drawn wrongly.

What the GTX 745 showed about how the driver expects to be used:

- **Never unbind what the program didn't.** Clearing all 128 texture
  slots, or slots the driver never had a view in, makes NVIDIA's driver
  fault. VEILOS now only sends the slots in use.
- **Objects the driver has set stay until a draw replaces them.** A
  released view, buffer or state that is still bound is destroyed after
  the next draw has set something else in its place.
- **A view keeps its resource.** A texture is only destroyed after every
  view of it is gone, and a view's driver object goes before it lets go
  of its texture. Otherwise the driver, unbinding the old view, reads the
  destroyed texture.
- **The WDDM 2.0 table takes the WDDM 2.0 view struct.**
  `pfnCreateShaderResourceView` there takes
  `D3DWDDM2_0DDIARG_CREATESHADERRESOURCEVIEW`, whose 2D part ends with a
  plane number. With the older, shorter struct the driver read junk as
  the plane, which only mattered for depth/stencil textures.

`VEIL_D3D11` options for diagnosis: `trace` (every driver call and
callback), `threads` (let the driver make its own threads), `level0` (no
pipeline level) and `nohazard` (no read-after-write calls). `dx2 gpu OPTS
FILE` passes OPTS on, counts differences when OPTS has `stats`, and
writes what it drew as FILE.

Tested with `dx2` (`win32/tests/w29`). It draws 12 panels and compares them
with what WARP, Windows' software renderer, draws:

- **Windows:** `dx2` and `dx2 gpu` pass 12 of 12 on the host's GPU.
- **QEMU:** `dx1` and `dx2` pass 24 of 24 on the software renderer. The GPU
  path fails cleanly with no GPU, and with K4.
- **GTX 745 (2026-12-18):** `dx2 gpu` runs to the end, and 11 of 12 panels
  match. Panel 2, a mipmapped texture on a quad in perspective, doesn't:
  1,164 of its pixels differ by more than 4, by up to 68.

Panel 2 is the GPU's own difference, not VEILOS's. `dxq` (`win32/tests/w29`)
draws that quad ten ways and saves the picture. On the GTX 745 its texture
coordinates and their screen derivatives match WARP's exactly. Only the mip
level the GPU works out from them differs: up to 0.4 levels higher where the
texture is most stretched. Direct3D leaves that calculation some leeway.
The difference is the same whichever way the quad is split or its triangles
ordered.

### W6c: cube textures, queries and the CPU host aperture (2026-12-19)

On the GPU path `d3d11.dll` now also has:

- **Cube textures:** cube and cube-array textures, their shader resource
  views, and render target and depth-stencil views of their faces. On the
  driver a cube is its own kind of resource (`D3D10DDIRESOURCE_TEXTURECUBE`)
  whose array size counts faces, and its views are of the cube kind too.
- **Queries on the GPU:** events, occlusion counts, timestamps (with their
  disjoint query) and pipeline statistics come from the driver
  (`pfnCreateQuery`, `pfnQueryBegin`/`End`, `pfnQueryGetData`). A query
  that isn't ready yet is reported through SetErrorCb as
  `DXGI_DDI_ERR_WASSTILLDRAWING`, which becomes `S_FALSE` for the program.
  The API's pipeline statistics query (4) is the DDI's Direct3D 11 one (8).
- **Predication:** `SetPredication` goes to the driver at the next draw.
  The predicate counts as bound, so it isn't destroyed while it's set.

The kernel's VidMm gained the **CPU host aperture**. On the GTX 745,
segment 2 is video memory the CPU can't address directly: it reaches it
through a window on the card (BAR1; 3,584 pages at CPU 0xc02c0000), whose
pages the driver points at video memory on request
(`DxgkDdiMapCpuHostAperture`). `D3DKMTLock2` of a CPU-visible allocation
in such a segment now takes aperture pages, has the driver map the
allocation there, and gives the program those pages. They're unmapped
(`DxgkDdiUnmapCpuHostAperture`) when the allocation goes. Before this,
Lock2 refused, and NVIDIA's user-mode driver crashed on the refusal.
Programs' new video-memory allocations are also cleared through the
aperture now, so no program sees what another left there. Context
allocations aren't cleared yet.

Tests:

- `dxg2` (`win32/tests/w43`, new) checks an event, exact occlusion counts
  (4,096 and 2,048 samples), a predicated draw skipped and one drawn,
  pipeline statistics and timestamps. It passes on Windows (the host GPU
  and WARP).
- `dx1 gpu` and `dx3 gpu` now really select VEILOS's GPU path (they set
  `VEIL_D3D11` as `dx2` does; before, they ran on the software renderer).
  `dx1`'s panel 10 now gives its second buffer zeroed data, since a buffer
  made without data has undefined contents (on the GTX 745, NVIDIA's
  reused memory read as 0xff). A failing `dx1` panel now prints where it
  differs.
- **QEMU:** `dx1`, `dx2` and `dx3` pass 36 of 36 on the software renderer.
  The GPU path fails cleanly with no GPU, and with K4.
- **GTX 745 (2026-12-19):** `dx1 gpu` and `dx3 gpu` pass 12 of 12, `dxg2`
  passes, and `dx2 gpu` is 11 of 12 as in W6b (panel 2).

Still not on the GPU: geometry, hull, domain and compute shaders, unordered
access views, stream output, DrawAuto and indirect draws, and deferred
contexts.

### W6d: compute shaders, unordered access views and indirect draws (2026-12-19)

On the GPU path `d3d11.dll` now also has:

- **Compute shaders:** `CreateComputeShader` makes the driver's shader
  (`pfnCreateComputeShader`). `Dispatch` and `DispatchIndirect` set the
  compute stage's shader, constant buffers, shader resource views,
  samplers and unordered access views, sending only what changed, then call
  `pfnDispatch` or `pfnDispatchIndirect`.
- **Unordered access views** of buffers (including raw, append and counter
  buffers) and of 1D, 2D and 3D textures (`pfnCreateUnorderedAccessView`),
  with `ClearUnorderedAccessViewUint` and `ClearUnorderedAccessViewFloat`.
  A resource the driver can't have bound twice at once is unbound first:
  before it's set as a compute UAV, its shader resource views on the
  vertex and pixel shader stages go, and the reverse. Compute views are
  bound to the compute stage only; graphics-stage UAVs still aren't
  supported on the GPU.
- **Indirect draws:** `DrawInstancedIndirect` and
  `DrawIndexedInstancedIndirect` (`pfnDrawInstancedIndirect`,
  `pfnDrawIndexedInstancedIndirect`).
- **Deferred contexts on the GPU:** VEILOS records a deferred context's
  calls and replays them through the immediate context. A replayed
  `Map(WRITE_DISCARD)` now maps the resource on the driver and copies the
  data in. Before, the data reached only VEILOS's software copy, so the
  GPU drew without it (`dx7` panel 2).

A kernel fix came out of the PC test. VEILOS runs Windows drivers'
interrupt routines and DPCs (including timer DPCs, on the 1 ms tick)
straight from its interrupt handlers. Those save only the general
registers, because the kernel itself uses no SSE. Drivers are MSVC code
that uses XMM0-5 freely, which Windows allows because its interrupt entry
saves those registers. So an interrupt landing in a program could give it
back with another value in an XMM register. On the GTX 745 that made
NVIDIA's shader compiler build a string with a 72 GB capacity, and `dx4`
crashed at random. `ntos::with_saved_sse` now keeps the interrupted code's
x87/SSE state (`fxsave`/`fxrstor`) around `intr::dispatch` and the DPC
queue. Only legacy SSE is kept, as on Windows: a driver using AVX must call
`KeSaveExtendedProcessorState`.

Tests:

- `dx4` (compute: structured, raw and typed buffers, a shared-memory
  reduction, atomics) and `dx7` (deferred contexts, UAV clears) now set
  `VEIL_D3D11` for `gpu`, as `dx1`-`dx3` do. So do `dx5` and `dx6`. A
  failing panel prints where it differs. `dx4`'s `order` buffer and `dx7`'s
  raw buffer get zeroed data, since a buffer made without data is undefined
  (`InterlockedMax` kept NVIDIA's leftover 0xFFFFFFFF words).
- **Windows:** `dx1`-`dx7 gpu` pass 12 of 12 on the host GPU.
- **QEMU:** `dx1`, `dx2`, `dx3`, `dx4` and `dx7` pass 60 of 60 on the
  software renderer, and `dxg1` passes. The GPU path fails cleanly with no
  GPU, and with K4.
- **GTX 745 (2026-12-19):** `dx4 gpu` and `dx7 gpu` pass 12 of 12, with
  their buffer values equal to WARP's. `dx2 gpu` is 11 of 12 as before
  (panel 2).

Still not on the GPU: geometry, hull and domain shaders, stream output,
DrawAuto, and unordered access views on the graphics stages.

### W6e: geometry shaders, stream output and tessellation (2026-12-21)

On the GPU path `d3d11.dll` now also has:

- **Geometry shaders** (`pfnCreateGeometryShader`), with their signatures
  taken from the shader's signature chunks.
- **Stream output** (`pfnCreateGeometryShaderWithStreamOutput`). Each
  declaration entry becomes the register holding its semantic (in its
  stream) and those components, counted from the element's first
  component as the software path does. A gap is
  `D3D10_SO_DDI_REGISTER_INDEX_DENOTING_GAP`. A vertex shader's code is
  given as no program, meaning a geometry shader that passes vertices on,
  as the runtime does. `SOSetTargets` goes to the driver at the next draw
  (`pfnSoSetTargets`). An offset the program set is sent once; after that
  draw the targets go on from where it left them. `DrawAuto` is
  `pfnDrawAuto`.
- **Hull and domain shaders** (`pfnCreateHullShader`,
  `pfnCreateDomainShader`, sized by `pfnCalcPrivateTessellationShaderSize`),
  with input, output and patch constant signatures. The parser now reads
  the patch constant signature (PCSG/PSG1) and each output element's
  stream (OSG5).
- **Every graphics stage's bindings:** constant buffers, shader resource
  views and samplers are now set for the hull, domain and geometry stages
  as well as the vertex and pixel ones. Each stage gets the default sampler
  where its shader samples an empty slot.

The PC test found one mistake. A signature chunk names a tessellation
factor by its kind, with the semantic index telling the edges apart
(`D3D_NAME_FINAL_TRI_EDGE_TESSFACTOR` is 13 for all three). The DDI uses
the bytecode's names, one for each factor (`D3D11_SB_NAME_FINAL_TRI_U_EQ_0_EDGE_TESSFACTOR`
and the rest, 17-19). Passed through unchanged, they left the driver with
no tessellation factors, and it dropped every patch. `sig_entries` now maps
them by semantic index: quad edges 11-14, quad insides 15-16, triangle
edges 17-19, triangle inside 20, line detail and density 21 and 22.

Tests:

- **QEMU:** `dx1`-`dx7` pass 84 of 84 on the software renderer, and `dxg1`
  passes. `dx5`'s streamed values are WARP's. The GPU path fails cleanly
  with no GPU, and with K4.
- **GTX 745 (2026-12-21):** `dx5 gpu` (point sprites, exploded triangles,
  adjacency, stream output from a vertex shader and from a geometry shader,
  DrawAuto, appending across draws) and `dx6 gpu` (triangle and quad
  patches, integer and fractional odd partitioning, factors from a constant
  buffer) pass 12 of 12. Both of `dx5`'s streamed buffers equal WARP's.
  `dx4 gpu` also passes 12 of 12 again, with no crash after W6d's SSE fix.

Left for W6f: unordered access views on the graphics stages.

### W6f: unordered access views in draws, and append buffers' counts (2026-12-22)

On the GPU path `d3d11.dll` now also has:

- **Unordered access views on the drawing stages.** They go to the driver
  with the render targets (`pfnSetRenderTargets`), in the slots after them:
  the views set, their starting counts, and the range of slots that
  changed, emptied ones included. A draw may have no render target at all.
- **Starting counts** for append and counter views, for draws and
  dispatches. Like a stream output offset, a count goes to the driver once,
  with the next draw or dispatch, and the view then goes on from there. On
  a deferred context only the first command recorded after the call has it.
- **CopyStructureCount** (`pfnCopyStructureCount`), also on deferred
  contexts.
- **Windows' binding rules**, checked against Windows itself:
  `OMSetRenderTargets` takes every drawing-stage view off, and the longer
  call empties the slots outside its range. Setting an unordered access
  view takes off shader resource views, and the other pipeline's unordered
  access views, that share a subresource with it. A shader resource view of
  something set for writing isn't set.

Two mistakes in earlier slices came up on the way:

- A draw or dispatch that read one level of a texture and wrote another
  didn't tell the driver that the level it read had just been written
  (`pfnShaderResourceViewReadAfterWriteHazard`).
- Setting the same stream output offset twice in a row, with a draw
  between, was taken as no change, so the second draw appended.

The software renderer still has no unordered access views in draws, and
its append buffers no counts.

Tests:

- **`dxg3`** (`win32/tests/w43`), for GPUs only. It passes on Windows, on a
  GPU and on WARP.
- **QEMU:** `dx1`-`dx7` pass 84 of 84 on the software renderer, and `dxg1`
  passes. `dxg3` fails cleanly with no GPU, and with K4, which unloads.
- **GTX 745 (2026-12-22):** `dxg3` passes all nine checks, and `dx4 gpu` and
  `dx5 gpu` pass 12 of 12 again.

## A second monitor

A Windows display driver can show up to two outputs of its adapter
(`MAX_OUTPUTS`, `dxgk/mod.rs`), each with its own part of the desktop:

- **Which outputs.** The monitors connected when the driver loads, no more
  than the driver has sources. The one whose EDID prefers the firmware's
  mode is source 0 and keeps that mode. The next is source 1, in the mode
  its own EDID prefers, or 1920x1080 if that needs over 16 MiB (a 4K TV). A
  second monitor without an EDID isn't shown. There is no hot-plug yet.
- **Mode set** (`vidpn.rs`, `vidmm.rs`). One VidPN has a path per output.
  Each path's modes are pinned in turn, since one can narrow the next, and
  `SetTimingsFromVidPn` gets all the paths at once (`CommitVidPn` is called
  once per source). Each source has its own primary, one after the other in
  video memory. If two outputs don't work together, the first is shown
  alone.
- **Presents** (`gpummu.rs`). Each output has its own staging surface and
  primary in the present engine's address space, now two leaf tables.
- **Desktop** (`gfx/graphics.rs`). Source 1 is a new head, placed right of
  the others unless `/etc/display.cfg` says otherwise. The GUI loop adds it
  and takes it away when the driver stops, as it does a change made in
  Settings.

WDDM 1.x drivers (`gpu.rs`) still show one output.

Tests (2026-12-22):

- **QEMU:** `k3two.sys` is K3 built with a second, 800x600 output, whose
  picture goes to a spare part of QEMU's video memory where a test can read
  it. The desktop spans both outputs, `DISPLAYS` lists both, and unloading
  leaves one display. Loading it again works. K3 and K4 still load, show the
  desktop and unload.
- **GTX 745 with one monitor:** works as before; `dxg3` passes 9 of 9 and
  `dx4 gpu` 12 of 12.
- **Not tried yet:** two monitors on the GTX 745. The two-path
  `SetTimingsFromVidPn` and the present engine's second output have never
  run on hardware, and QEMU doesn't reach them.

## HDMI and DisplayPort sound

A graphics card's sound is an HD Audio function of its own (01:00.1 on the
GTX 745), which VEILOS's own driver plays on (`drivers/audio.rs`):

- **When.** Once a full WDDM driver has set its mode (`gpu_display_started`),
  the GUI loop wakes the function and binds it. Until then it's left asleep,
  so the display driver's start is as it was without it. It stops before the
  display driver does.
- **Which monitor.** The display driver tells the card's codec about the
  monitor (the ELD: its name, how it's connected, the formats it takes). An
  output is listed only while a monitor that takes sound is there.
- **Playing.** 48 kHz 16-bit stereo, with the audio infoframe set by the
  codec's HDMI verbs.
- **Choosing.** Sound goes to one device at a time, the onboard one unless
  another is chosen (`SOUND OUTPUT`, or the volume flyout). The choice is
  kept by the output's name, so it's used again when that monitor is back.

Tests (2026-12-22):

- **GTX 745:** `SOUND TEST` was heard from the headphone jack of an HDMI
  monitor (Lenovo T24i-2L), and the log shows the card playing at 48 kHz.
- **QEMU:** with two sound cards, each recorded to a file, the test tone is
  only in the chosen one's, left then right.
- **Not tried yet:** DisplayPort, plugging the monitor in or out while
  running, unloading NVIDIA's driver and sleep with HDMI sound on. Surround
  sound and compressed formats aren't there.

## W1 record

The notes written while W1 was built, in order. The summary above is the
current state; these keep the detail and what each test found.

### W1 import census (2026-11-21)

`tools/import_census.py` on two current driver packages (read only, kept
out of the repository): NVIDIA 581.80 (R580, the last branch for
Maxwell/Pascal; lists the GTX 745, `DEV_1382`) and Intel Arc 32.0.101.9175
(the A770 in the main PC, from its driver store).

| Driver part | NVIDIA 581.80 | Intel Arc 32.0.101.9175 | VEILOS has today |
|---|---|---|---|
| Kernel driver | `nvlddmkm.sys`: 336 imports (327 ntoskrnl, 4 hal, 4 netio, 1 ksecdd) | `igdkmdnd64.sys`: 259 (240 ntoskrnl, 15 ksecdd BCrypt, 4 hal) | none |
| D3D11/D3D12 UMD | `nvwgf2umx.dll` 342, `nvd3dumx.dll` 288 | `igd10umt64xe.dll` 215, `igd12um64xe2.dll` 222 | 89–96 % |
| OpenGL ICD | `nvoglv64.dll` 385 | `igxe2hpgicd64.dll` 213 | 89–95 % |
| Vulkan | (in `nvoglv64.dll`) | `igvk64.dll` 196 | 94 % |
| Loader / shader compiler | `nvldumdx.dll` 135, `nvgpucomp64.dll` 187 | `igc-default64.dll` 184 | 97–99 % |

- **Kernel:** the two drivers together use 399 distinct ntoskrnl functions,
  168 of them shared. By area: Rtl 68 (strings, bitmaps, generic tables,
  security descriptors), Ke 68 (IRQL, spinlocks, DPCs, timers, events,
  waits), Io 57 (devices, IRPs, work items, interrupts, PnP and interface
  registration), Ex 46 (pool, resources, fast mutexes, SLists, callbacks),
  Zw 41 (registry, files, sections), C runtime 38, Mm 32 (contiguous and I/O
  memory, MDLs), Ps 21, a few Etw/Ob/Se/Po/Cm/Kd. hal: 4 (PCI config,
  performance counter, stall). That is W1's list; most entries are small.
- **Neither kernel driver imports dxgkrnl.** Both reach it at run time
  (`IoGetDeviceObjectPointer` on `\Device\DxgKrnl`, from `displib`), so the
  DxgkDdi/DxgkCb interface, VidPN, VidMm and VidSch don't show in an import
  list: they are W3–W5's work and the largest part.
- **User mode is mostly there already:** VEILOS's own DLLs provide 89–99 % of
  what the vendors' UMDs and ICDs import; each lacks a few dozen functions,
  mostly in kernel32, user32 and advapi32. The UMDs' real dependency is the
  D3DKMT calls and the runtimes' DDI, which an import list doesn't show
  either (they go through gdi32's `D3DKMT*`, a handful of exports).

### W1 kernel driver host, first slice (2026-11-21)

`src/nt/ntos/`: VEILOS's own implementation of the kernel interface, 89
exports so far (pool, IRQL as CR8, spinlocks including queued ones, events,
semaphores, mutexes and waits, time, DriverObject/DeviceObject/IRPs with
IoCallDriver and IoCompleteRequest and its completion routines, device
names and links, strings, version, the CRT, DbgPrint with printf). Pool and
driver images live in the upper half (PML4 slot 448), as drivers expect.
The loader maps a `.sys`, relocates it, binds every import by name
(refusing the load with a list when one is missing), sets the /GS cookie
and calls `DriverEntry`.

K1 (`win32/tests/k1`): a WDM driver built with clang-cl against the WDK.
`layout.c` asserts every structure offset `src/nt/ntos` uses against the WDK
headers at compile time (all matched). In QEMU, `DRIVER LOAD
/tests/veiltest.sys` runs its DriverEntry (pool zeroed, IRQL 2 under its
spinlock, event waits time out and succeed as they should, device and link
created); `DRIVER OPEN` sends create and close; `DRIVER IOCTL` gets its
echo reversed, its counters, and `STATUS_INVALID_DEVICE_REQUEST` for an
unknown code; `DRIVER UNLOAD` runs its unload routine.

### W1 second slice (2026-11-21)

124 exports now. Added:
- **Windows programs reach drivers.** `CreateFile("\\.\Name")` opens a
  device: `NtCreateFile` sees a device name, sends IRP_MJ_CREATE with a
  real `FILE_OBJECT`, and the handle sends IRP_MJ_CLEANUP and IRP_MJ_CLOSE
  when it closes. `DeviceIoControl` is a new system call,
  `NtDeviceIoControlFile`: METHOD_BUFFERED goes through a pool buffer;
  METHOD_NEITHER hands the driver the program's own pointers, with SMAP
  lifted.
- **System threads** (`PsCreateSystemThread`, waitable, and
  `PsTerminateSystemThread`).
- **DPCs**: run at once, at DISPATCH_LEVEL, when queued below it; at the
  next 1 ms tick otherwise.
- **Timers**: one-shot and periodic, checked every tick, signalling
  waiters and queueing their DPC.
- **Work items**: `IoQueueWorkItem(Ex)` and `ExQueueWorkItem`, each on a
  thread of its own.
- **Registry**: `Zw*Key` and `RtlWriteRegistryValue` on VEILOS's registry
  through kernel handles. A driver's Services key exists before its
  `DriverEntry` runs.

K1 grew to match. Its driver self-tests all of the above in `DriverEntry`,
and `k1test.exe`, an ordinary Windows program, opens `\\.\VeilTest` and
checks the following through `DeviceIoControl`: buffered and
METHOD_NEITHER IOCTLs, the create on its handle, the self-test results,
and an unknown code failing with `ERROR_INVALID_FUNCTION`. In QEMU: all
passed (self-test `1f of 1f`, `k1test: 0 failed`).

### W1 third slice: SEH in drivers (2026-11-21)

`src/nt/ntos/seh.rs` brings `__try`/`__except`/`__finally` to drivers. It is
adapted from VEILOS's user-mode SEH (ntdll's unwinder and dispatcher, and
ucrtbase's `__C_specific_handler`).

- **CPU faults** in ring 0 whose RIP lies in the driver image region:
  nt_exception's entry stubs send them to `kernel_entry`. That builds a
  `CONTEXT` and `EXCEPTION_RECORD`, moves off the IST stack onto the
  driver's own, and dispatches through the driver's `.pdata` with the
  interrupt flag as it was.
- **Software exceptions**: `RtlRaiseException`, `ExRaiseStatus`,
  `ProbeForRead/Write` and `RtlUnwind(Ex)` are assembly stubs that capture
  their caller's registers first. VEILOS's own frames have no Windows
  unwind tables, so every walk starts in driver code.
- An unwind made during a dispatch starts from the context that exception
  was raised in (kept per thread).
- **Unhandled**: an exception no driver frame takes is bug check 0x1E, as
  on Windows.
- Data exports `MmUserProbeAddress`, `MmHighestUserAddress` and
  `MmSystemRangeStart`.

K1's driver is now built with MSVC, as vendors build theirs. clang-cl's
`__try` only catches exceptions raised by calls; MSVC also catches a fault
in the `__try` body itself. In QEMU every part passed, and `k1test` checks
each:
- a page fault caught by `__except` (`STATUS_ACCESS_VIOLATION`);
- `ExRaiseStatus` caught two calls up, with both `__finally` blocks run;
- `ProbeForRead` refusing a kernel address and passing a user one;
- `EXCEPTION_CONTINUE_EXECUTION` resuming after `RtlRaiseException`.

### W1 memory for drivers (2026-11-21)

`src/nt/ntos/mm.rs`:
- **MDLs**: `IoAllocateMdl`, `MmBuildMdlForNonPagedPool`,
  `MmProbeAndLockPages` (raising into the driver's `__try` for a bad
  page; a program's not-yet-made pages are touched first),
  `MmMapLockedPagesSpecifyCache`, `IoBuildPartialMdl`, and
  `MmAllocatePagesForMdl(Ex)` / `MmFreePagesFromMdl`.
- **Contiguous memory** below a limit and within a boundary
  (`MmAllocateContiguousMemory(SpecifyCache)`, `MmAllocateNonCachedMemory`).
- **Device memory**: `MmMapIoSpace(Ex)` and `MmUnmapIoSpace`, cached,
  write-combining or uncached (VEILOS's PAT).
- `MmGetPhysicalAddress` and `MmIsAddressValid`.
- Mappings go in a system-PTE range of the ntos region. Programs' requests
  with `METHOD_IN_DIRECT`/`METHOD_OUT_DIRECT` get their output buffer as an
  MDL (`Irp->MdlAddress`).

K1 tests each of these: contiguous memory below 4 GiB with consecutive
physical pages, the same pages through `MmMapIoSpace`, an MDL over pool
whose PFNs match `MmGetPhysicalAddress`, pages for an MDL mapped and
written, and a `METHOD_OUT_DIRECT` request writing 9000 bytes across three
of the program's pages (and nothing either side). All passed in QEMU
(`3fff of 3fff`, `k1test: 0 failed`). 163 exports now.

### W1 census, most of the way (2026-11-21)

386 functions and 12 data exports now. The NVIDIA and Arc kernel drivers
together lack 97 imports, down from 399:

- `crt.rs`: the sprintf family, narrow and wide, with one printf engine for
  all of ntos (MSVC sizes: `l` is 32-bit); bounded and `_s` string
  functions; `sqrt`.
- `rtlx.rs`: counted-string conversions and numbers, bitmaps, generic
  tables, SIDs, ACLs and security descriptors, `RtlTimeToTimeFields`,
  resource-descriptor encoding, `RtlCheckRegistryKey`,
  `RtlCreateRegistryKey`, and `RtlQueryRegistryValues` (direct values,
  query routines, subkeys, defaults).
- `ex.rs`: ERESOURCE (recursive exclusive, shared), fast and guarded
  mutexes, SLists in Windows' header layout, lookaside lists, interlocked
  lists, callback objects, Ex timers, UUIDs, and the object-type and
  debugger data exports.
- `misc.rs`: kernel queues, processor queries, and accepted-but-unused
  registrations (process and image notifications, power settings, ETW,
  registry callbacks, bug-check callbacks). Also tokens, pageable-section
  calls, reserved mappings and `MmCopyMemory`.

K1 checks each group in its self-test (now 22 parts, `3fffff`), and
layout.c checks the new structures against the WDK (with ntifs.h for
SECURITY_DESCRIPTOR). In QEMU: `3fffff of 3fffff`, `k1test: 0 failed`.

The 97 left, by area:
- **Device stacks and PnP** (attach and detach, remove locks, device
  interfaces and properties, device registry keys, PnP notifications, error
  log, `IoConnectInterruptEx`, PCI config through `HalGet/SetBusDataByOffset`,
  `PoRequestPowerIrp`): that's W2.
- **`Zw*` files, sections, events, processes, tokens and system
  information**: on VEILOS's VFS and objects.
- **BCrypt from `ksecdd.sys`** (15) and the network module registrar from
  `netio.sys` (4).
- **`SeExports`.**

### W1: Zw, BCrypt, HAL, SeExports (2026-11-21)

445 exported functions. Every import of the NVIDIA and Arc kernel drivers
now resolves except 41, all W2's: the device stack and PnP (attach,
detach, remove locks, device interfaces and properties, device registry
keys, PnP notifications), `IoConnectInterruptEx`, the error log,
`IoCancelIrp`, `PoRequestPowerIrp`, `ObOpenObjectByPointer` and
`FsRtlRegisterFileSystemFilterCallbacks`.

- `zw.rs`:
  - files on the VFS (`\??\C:\`, `\DosDevices\`, `\SystemRoot\`), and
    devices by name with kernel-side IOCTLs;
  - named events, symbolic links, handle duplication, LUIDs;
  - registry enumeration (`ZwEnumerateValueKey`, `ZwEnumerateKey`,
    `ZwQueryKey`);
  - `ZwQuerySystemInformation` (basic, and the module list with the
    kernel and loaded drivers);
  - `ZwLoadDriver`/`ZwUnloadDriver` through a Services key's `ImagePath`.

  Process virtual memory, sections, process and token queries and power
  information return `STATUS_NOT_SUPPORTED` and log it the first time.
- `bcrypt.rs` (ksecdd.sys) uses the kernel's crypto crates:
  - random numbers;
  - SHA-1/256/384/512, plain or HMAC;
  - AES-128/192/256 decryption in ECB, CBC (PKCS#7) and GCM.

  Asymmetric keys and key derivation return `STATUS_NOT_SUPPORTED` (no RSA
  or ECC crate in the kernel yet).
- `misc.rs`: `SeExports` (privilege LUIDs and the well-known SIDs), the
  netio.sys network module registrar (accepted; nothing attaches), and
  `HalGet/SetBusDataByOffset` on PCI configuration space.

The first run caught a data-export rule. A `dllimport` declaration
(`extern NTKERNELAPI PSE_EXPORTS SeExports`) reads the exported variable's
value, so `SeExports` must hold a pointer to the structure. Plainly
declared ones (`extern POBJECT_TYPE *ExEventObjectType`) bind to the
exported address itself. The driver had read a privilege LUID as the
pointer.

K1 now has 29 self-test parts, `1fffffff`. The new ones:
- `ZwCreateFile`/`Write`/`Read`/`QueryInformationFile` round trip;
- a named event opened twice;
- the device's symbolic link;
- registry enumeration;
- the driver finding itself in the module list;
- SHA-256 and HMAC-SHA256 test vectors and the FIPS-197 AES vector;
- PCI 00:00.0's vendor ID;
- `SeExports`' LocalSystem SID.

layout.c checks SE_EXPORTS and the information structures. In QEMU:
`1fffffff of 1fffffff`, `k1test: 0 failed`.

W1 is finished. The last items:
- ~~per-section protection~~: done. After relocation each page of a driver
  image gets its sections' rights: no-execute unless the section is
  executable, writable only if the section is writable. K1 calls a `ret`
  stored in `.data` inside `__try` and gets an access violation (passed).
  CR0.WP is on, so ring 0 can't write read-only sections either.
- ~~freeing an unloaded image~~: done. DRIVER UNLOAD calls DriverUnload,
  then frees the image's pages, the DRIVER_OBJECT and its extension. K1
  unloads, loads again (self-test passes again) and unloads. The reload
  found that named events outlived their handles; as in Windows, the name
  now goes with the last handle.
- ~~mapping an MDL into a program (`UserMode`)~~: done.
  MmMapLockedPagesSpecifyCache with UserMode reserves a view in the calling
  program and maps the MDL's pages there; MmUnmapLockedPages takes it back.
  K1's program reads the driver's pattern through it and writes a byte the
  driver then sees (passed).
- ~~`KeGetCurrentThread` and the other GS inlines~~: done. VEILOS's
  per-CPU block now carries the KPCR/KPRCB fields drivers read through GS:
  Self 0x18, CurrentPrcb 0x20, Number 0x184, CurrentThread 0x188 (each
  kernel thread's own record, set on every switch) and ProcessorIndex
  0x1A4. Kernel threads run with GS there, and DPCs run from an interrupt
  that came from user mode switch it there too. K1 checks it in
  DriverEntry, in a system thread and inside a program's request (all
  passed). The thread records are in the kernel heap, which by Windows'
  rules is a user-range address; no driver seen so far checks that.

### Waits inside a program's request (2026-11-21)

A driver's IOCTL runs inside the program's system call, with interrupts
off. The concern was that its waits would never see the 1 ms tick that
fires timers and DPCs. A negative control with the old loop (yield, then
spin) passed every wait too: yielding hands the CPU to another thread (on
the boot CPU, the desktop's), which runs with interrupts on, so ticks
still came. Waits below DISPATCH_LEVEL now pause the way VEILOS's own
system calls do (`ke::pause`): another ready thread on this CPU, else HLT
with interrupts on until the next interrupt, and off again after. That's
the same result without spinning when nothing else is ready.

The bug the test did find was in the clock: `KeQuerySystemTime(Precise)`
came from the 1 ms tick count, which lags whenever ticks arrive late
(WHPX delivers them in bursts), so a 30 ms delay could measure under
20 ms. It now comes from the TSC (plus the NTP offset): 29.5–29.8 ms in
four runs.

K1's `IOCTL_VEIL_WAITTEST`, sent by `k1test`, waits inside the request on
a system thread, a timer object, `KeDelayExecutionThread`, a work item and
a timer's DPC. All five passed in QEMU on 1 CPU (twice) and on 2 CPUs.

Opening a device after its driver unloads fails with `ERROR_INVALID_NAME`
where Windows says `ERROR_FILE_NOT_FOUND`. The system time drivers see is
VEILOS's wall clock, which is 1970 until NTP has answered.

## Several GPUs

**Planned (agreed 2026-11-24).** A PC may have GPUs of different makes
(for example an Intel Arc, an NVIDIA card and an AMD card) with each
vendor's driver loaded at once. The aim is to use each card for what it's
good at. How work is shared between GPUs and the CPU is the HAL's part:
[HAL_DESIGN.md, Several GPUs](HAL_DESIGN.md#several-gpus-of-different-makes-planned).
This section covers what the driver layer must do for it.

On Linux, NVIDIA and Intel drivers have clashed over one shared OpenGL
library, X11's one-driver-per-screen model and GPL-only buffer sharing.
None of that applies here. WDDM was built for several adapters: Windows
has run NVIDIA, AMD and Intel drivers side by side since Windows 7. Each
vendor driver talks only to dxgkrnl, never to another vendor's driver, and
each adapter has its own registry key, user-mode driver, memory manager
and scheduler. VEILOS gets the same if its dxgkrnl keeps that separation.

### Each GPU on its own (from W3)

The drivers don't need to know about each other. VEILOS has to:

- **Keep everything per adapter.** Adapter LUID, VidPN and monitors,
  segments and allocations (VidMm), contexts, queues and fences (VidSch),
  interrupts and DPCs, TDR, and the `D3DKMT` handles a program holds. No
  global "the GPU". This is cheap to build in from W3 and costly to add
  later. The current code has single-GPU assumptions to replace when
  dxgkrnl arrives:
  - `src/gfx/gpu_driver.rs`: `primary()` sends all submissions to one
    device.
  - `src/gfx/graphics.rs`: every display head after the first must use the
    first one's mode. Monitors on different GPUs will often want different
    modes.
- **Hand over the firmware's display.** Only one GPU is the one the
  firmware started (the POST adapter), and VEILOS draws on its framebuffer
  until a driver takes over (`graphics::bind_firmware_framebuffer`, the
  `"firmware"` head). Before that adapter's driver starts, VEILOS must stop
  drawing there and drop the head, or both write the same memory. WDDM's
  calls for this are `DxgkCbAcquirePostDisplayOwnership` and
  `DxgkDdiStopDeviceAndReleasePostDisplayOwnership`. The other GPUs never
  had the firmware display.
- **Negotiate each driver's version separately.** An older driver (NVIDIA
  580.x for the GTX 745) and a current one (Intel Arc) ask for different
  `DXGKDDI_INTERFACE_VERSION`s. dxgkrnl answers each at the version it asks
  for, and the Windows version VEILOS reports must satisfy every loaded
  driver's checks.
- **Accept shared failure.** Every vendor driver runs in ring 0, so one
  crashing takes the others down, as on Windows. A hung GPU is recovered
  by its own TDR without touching the others.

### GPUs working together (W7)

- **Copies between adapters.** A program renders on one GPU and its window
  is on a monitor wired to another; or one GPU's results feed another. The
  first version copies through system memory (GPU A to RAM, RAM to GPU B),
  which is slow but works for any pair of vendors. WDDM's cross-adapter
  resources are the faster path, later.
- **Choosing a program's GPU.** Which adapter DXGI lists first, per
  program, as Windows' per-app graphics preference does. A program that
  creates a second device (for compute, say) can have it placed on a
  different GPU. CUDA goes to NVIDIA on its own. This is the placement
  policy the HAL describes.
- **Power.** A GPU with no work should sleep. That needs WDDM's runtime
  power management (`DxgkDdiSetPowerComponentFState` and related) and the
  HAL's runtime power states for bound devices (HAL 7G covers only
  unbound ones). Without it, extra cards cost idle power instead of saving
  it.

## Rules

- **Vendor drivers run in ring 0, inside VEILOS.** A bug in them can take
  down VEILOS, as on Windows. Security Mode should load only drivers whose
  Authenticode signature checks out (vendor-signed packages), and the user
  installs a driver explicitly.
- **Licensing:** vendor drivers are the user's download under the vendor's
  licence; VEILOS doesn't redistribute them. No Microsoft binaries in the
  repository (WDK headers are used to write VEILOS's own code; samples are
  built from MIT source).
- **Version:** VEILOS's dxgkrnl reports the WDDM version it implements
  (`DXGKDDI_INTERFACE_VERSION`) and the Windows version drivers check
  (registry, `RtlGetVersion`). Current drivers need WDDM 2.x or later.
- **Fallback:** without a driver for the GPU (or when one fails to start),
  VEILOS keeps the firmware framebuffer and CPU rendering, as now. A driver
  failure must never leave the PC without a display.
- Before W4: a boot-time improvement for every GPU, choosing the monitor's
  native resolution from the firmware's mode list and EDID in the UEFI
  bootloader stage, so the CPU-rendered desktop is at least at the right
  resolution everywhere.

## Risks

- **Scale.** ReactOS has worked toward WDDM for years and has only early,
  experimental support. Expect W1–W3 to take weeks each and W4–W6 months.
- **Undocumented behaviour.** Vendor drivers rely on details of Windows
  beyond the documentation (call order, timing, registry values, IRQL at
  each callback). Each one is found on real hardware, one failure at a time.
- **Checks in the drivers.** OS version checks, and some drivers refuse to
  load outside the Windows versions they support.
- **Old hardware:** NVIDIA's 580 branch is the last for Maxwell/Pascal, so
  the test PC's GTX 745 gets no newer drivers. Newer cards are the target;
  the GTX 745 is still a useful first test.
