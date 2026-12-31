# VEILOS

**A from-scratch operating system, written in Rust, that runs Windows programs natively and lets you switch between security and speed while it's running.**

[![Build and release](https://github.com/BAILYLEO987YT/VEILOS/actions/workflows/release.yml/badge.svg)](https://github.com/BAILYLEO987YT/VEILOS/actions/workflows/release.yml)
[![License: OCVSAL 1.0](https://img.shields.io/badge/license-OCVSAL%201.0-lightgrey)](LICENSE)

[![OctoCounts](https://api.octocounts.com/badge/BAILYLEO987YT/VEILOS/branch/main)](https://octocounts.com/github/BAILYLEO987YT/VEILOS/tree/main)

![The VEILOS desktop: the File Manager, the Terminal and Settings, tiled](docs/images/desktop.png)

*VEILOS in QEMU, 31 December 2026: its File Manager, Terminal and Settings.*

[Try it](#try-it) · [Install and update](#install-and-update) · [What works](#what-works) · [The mesh](#the-mesh) · [Building](#building-from-source) · [Repository layout](#repository-layout) · [Documentation](#documentation) · [Roadmap](#roadmap)

> [!WARNING]
> **VEILOS is early and experimental.** It has checks to avoid harming the PC it runs on or the drives already in it (it only writes to its own volumes, unless you tell `INSTALL` to erase a disk), but not every case has been tested. On real hardware, use a test machine, or one whose data is backed up and replaceable.

> [!NOTE]
> **It changes quickly.** A copy installed on a UEFI PC [updates itself](#install-and-update) from the releases here, keeping your users, files and settings. The one you run in QEMU doesn't: download it again.

## Why VEILOS?

- **Security and speed, switchable at runtime.** *Security Mode* (the default) enforces every capability check, keeps a full audit trail, writes through to disk and enforces W^X. *Performance Mode* uses a write-back disk cache, quieter logging and a longer time slice for the focused program, and measured about 2x faster at file creation and 6x faster at starting programs in QEMU. ASLR, DEP, SMEP and SMAP are on in both modes. Switch without rebooting, from Settings or with `MODE SECURITY` and `MODE PERFORMANCE` in the terminal. A single program can also run in the other mode: *Open in Security Mode* / *Open in Performance Mode* in the right-click menus, or `RUN SECURITY file` in the terminal.
- **Windows programs run natively.** There's no virtual machine and no Linux underneath. VEILOS implements the Windows NT interface itself, with user-mode DLLs written in Rust, in the same spirit as Wine and ReactOS.
- **You decide who goes online.** The first time a program wants the internet, VEILOS holds it and asks you. The answer is remembered, and Settings can change it.
- **Windows drivers too.** VEILOS loads Windows kernel drivers, and NVIDIA's own display driver runs its desktop on a real GTX 745.
- **Customisable all the way down.** Behaviour, not just colours. The taskbar, Start, title bars, window snapping and themes are scripts you can edit, and so are the windows of the File Manager, Terminal, Settings and Mesh Manager.
- **Rust all the way down.** The kernel, drivers, network stack and Windows DLLs are all Rust.

For the full vision, see [VEILOS_DESIGN.md](VEILOS_DESIGN.md).

## Try it

You don't need Rust. Every push to `main` is built and boot-tested in CI, then published as a zip.

1. Download **[VEILOS.zip](https://github.com/BAILYLEO987YT/VEILOS/releases/latest/download/VEILOS.zip)** and unzip it.
2. Install [QEMU](https://www.qemu.org/download/) (`brew install qemu` on macOS, `sudo apt install qemu-system-x86` on Debian/Ubuntu). Versions 8.1 to 8.2.5, 9.0.0 and 9.0.1 (Ubuntu 24.04 has 8.2.2) have a bug that can crash Chrome and other programs that compile code as they run; newer ones don't.
3. Run it:
   - **Windows:** double-click `run-windows.bat`
   - **macOS / Linux:** `sh run.sh`
4. On the first boot, a setup wizard asks for your keyboard layout, Wi-Fi network (without a cable) and time zone, then creates your account: a username, a password or PIN (recommended, but you can skip it and turn on auto-login), a recovery key for your saved keys, and whether to keep the guest account. After that you sign in from the account tiles. A disk from an older VEILOS keeps its accounts and asks which one becomes the first admin.

The first boot can take a minute or two, because VEILOS runs emulated. VirtualBox and VMware aren't supported yet. Everything you do is kept in `veilos.img`, and the boot messages go to `serial.log`.

**Some things to try:** press the Windows key for Start, or Win+S to search. *Get a browser* in Start downloads Brave (about 250 MB) from its maker, checks its signature and installs it. Win+arrow keys tile windows. Type `HELP` in the terminal for its commands. Right-click a file for *Open with*, and double-click an `.exe` to run it.

## Install and update

VEILOS runs installed on two real PCs so far, listed below. Others are untried, so read the warning at the top first.

- **Start it from a USB stick.** Write a disk image to a stick, with Secure Boot off: `veilos-uefi.img` from the zip, or a [test image](#trying-a-change-on-a-real-pc). On Windows, [`tools/writestick.ps1`](tools/writestick.ps1) does it.
- **Install it.** *Install VEILOS* (in Search, and in Settings under Storage) **erases a whole disk** and puts the running system on it, with its users and settings. It can't install beside another system yet.
- **Update it.** Settings, System, Updates looks for a new release, downloads it and installs it at the next start, when an administrator asks. Releases are signed, and VEILOS goes back to the old version if the new one doesn't start. This needs UEFI. A BIOS installation is updated from a newer VEILOS on a stick, with `UPDATE <disk>`.
- **Test builds.** The same page can follow test builds, which may not work. *Go back to ...* there, or F8 while VEILOS starts, returns to the build before.
- **When it doesn't start,** F8 opens recovery: safe mode, default settings, and turning off drivers.

[UPDATE_DESIGN.md](UPDATE_DESIGN.md) has the details.

## What works

Most of this is checked in QEMU first, then used on two real PCs: the "test PC" (i7-6700, GTX 745, Intel 7265 Wi-Fi and Bluetooth) and a laptop (Dell Inspiron 3583, Qualcomm QCA9377 Wi-Fi). [V1_CHECKLIST.md](V1_CHECKLIST.md) says what was checked where, and what's missing.

| Area | What works |
|---|---|
| **Desktop** | A taskbar and Start menu with pins and installed programs, search, window snapping and tiling, Alt+Tab, full-screen video, shortcuts, a notification centre, dark, light and high-contrast themes, per-user personalisation, several displays, 100/200/300% scaling and a magnifier |
| **Apps** | File Manager (copy, move, drag and drop, undo, thumbnails, Recycle Bin, zip files, *Open with*, your own icons, a Unix or Windows style), Terminal (tabs, side by side, zoom), Text Editor, Settings, Task Manager, music player, PDF and image viewers, clipboard history, screenshots and a log viewer |
| **Web browsers** | Chrome, Edge and Brave run with their sandbox and sound. *Get a browser* fetches Brave from its maker, and web links in other programs open in it |
| **Windows programs** | VS Code, Notepad, regedit, Git Bash, git, cargo, Node.js, curl, OpenTTD and more, unchanged (you bring the programs; none are included). A real registry, GDI with TrueType text, common controls, dialogs, sockets and TLS, and clipboard and drag and drop with the desktop. The Terminal knows Windows' commands and runs batch files, for programs too |
| **Installing programs** | NSIS, Inno Setup (64-bit and 32-bit) and MSI installers. What they install is in Start and Search, and is removed in Settings |
| **3D graphics** | Direct3D 9, Direct3D 11 (feature level 11_0) and OpenGL 1.1 on a multi-core CPU renderer. Direct3D 11 on the GPU through NVIDIA's own driver is **in progress**: programs opt in, on the test PC ([WDDM_DESIGN.md](WDDM_DESIGN.md)) |
| **Native apps** | Programs written for VEILOS in C or Rust ([`sdk/README.md`](sdk/README.md)): a manifest saying what each may do, threads and crews across every CPU, windows laid out by VSH scripts, a Security or Performance mode per program with its own grants, work sent to paired machines, and signed packages each user installs. The SDK has one tool, documentation and starter projects |
| **Windows drivers** | Kernel drivers (`.sys`) load, answer programs' requests and run PCI devices, isolated by the IOMMU (VT-d) where there is one |
| **Kernel** | Preemptive multitasking on up to 64 CPUs, per-process address spaces, AVX, and a crash screen with saved reports. Idle CPUs rest, and memory nobody needs keeps recently read files |
| **Power and heat** | Sleep and wake, by itself when idle or when the lid closes. Efficient, Balanced and Performance power modes with a power meter (Intel), battery and brightness, temperatures, and turning the PC off if the processor or a graphics card it can read (NVIDIA, up to Turing) overheats |
| **Accounts and security** | A question before a program first goes online, a firewall, a first-boot wizard, account tiles and a lock screen, passwords, PINs, plug-in sign-in methods, saved keys with a recovery key, file ownership, and security and audit logs ([ACCOUNTS_DESIGN.md](ACCOUNTS_DESIGN.md)) |
| **Storage** | SATA (AHCI), NVMe and USB drives, GPT and MBR, FAT32 read/write with a journal that survives power cuts, exFAT read-only until an administrator turns writing on, NTFS read-only |
| **Devices** | USB keyboards, mice and hubs with hot-plug, laptop touchpads over I2C (scrolling, taps, dragging), Intel HD Audio, Bluetooth headphones paired in Settings or from the taskbar, PCIe hot-plug |
| **Networking** | DHCP or static IPv4, TCP/UDP, DNS and TLS over virtio-net, Intel and Realtek (RTL8106E, RTL8168G) Ethernet, and WPA2 and WPA3 Wi-Fi (802.11n and ac) on Intel 7265/3165 and Qualcomm QCA9377 cards, joined from the taskbar, hidden networks included. The clock sets itself from the internet. A cable and Wi-Fi work at the same time, each with its own address |

**The biggest gaps:**

- **Graphics cards.** Web pages, games and the desktop are drawn by the CPU, except for programs that opt in on the test PC with NVIDIA's driver.
- **Windows programs.** Many still stop at something VEILOS doesn't have yet; the Terminal says which function. 32-bit programs run as far as installers need, and larger ones are untried.
- **Hardware.** Two PCs is a small sample. Other Wi-Fi cards and Bluetooth keyboards, mice and microphones might not work.
- **Not there at all:** printing, IPv6, sound recording, a screen reader, and work or school Wi-Fi sign-in (802.1X).

## The mesh

VEILOS PCs can work together: run commands on each other, keep a folder the same, and share native apps' work.

- **Pairing.** Nodes only work with nodes they're paired with. `MESH PAIR peerN` in the Terminal (or Pair in the Mesh Manager) shows the same code on both PCs. Once both people confirm, their connections are authenticated and encrypted (Noise). `PEERS` shows who is paired.
- **Files.** Paired nodes keep their `/mesh` folder the same (`MESH SYNC` shows how it stands), and file transfers reach nothing else (`DFSGET peer1 /notes.txt` reads its `/mesh/notes.txt`).
- **Work.** A native app with the `mesh` ability can send work to paired nodes that accept it (Compute or Delegate nodes) when `MESH_OFFLOAD_POLICY` is `always`, or under `ask` once someone at the PC runs `MESH ALLOW <app id>`, for that boot. `MESH JOBS` shows it.
- **The map.** The Mesh Manager draws the Controller, the Hubs under it (a Hub is the controller of a smaller group) and the other PCs. Drag a PC onto a Hub to put it under it, or use `MESH LINK <hub> <node>`. This arranges the mesh; it doesn't change which PC work is sent to. Its look is `/system/apps/mesh/ui.vsh`.

To test it, [`run_dual.ps1`](run_dual.ps1) starts two connected VMs (Windows PowerShell), and `python3 tools/mesh_test/run.py target/x86_64-unknown-none/debug/veilos-bios.img OUTDIR` (Linux) starts six, pairs five and moves one under a Hub.

## Building from source

You'll need:

- **Rust nightly** with `rust-src` and `llvm-tools-preview`. Use the version CI pins, `nightly-2026-05-11` (see [`release.yml`](.github/workflows/release.yml)): `rustup toolchain install nightly-2026-05-11 --component rust-src,llvm-tools-preview`, then `export RUSTUP_TOOLCHAIN=nightly-2026-05-11`. [`rust-toolchain.toml`](rust-toolchain.toml) only says `nightly`, and the newest ones fail to compile the `x86_64` dependency.
- **A second, newer nightly for the boot image builder** (`tools/mkimage`, bootloader 0.11): `rustup toolchain install nightly-2026-11-01 --component rust-src,llvm-tools-preview`. The bootloader's own stages need nightly-2026-07-10 or later; `MKIMAGE_TOOLCHAIN` picks another.
- **QEMU** (`qemu-system-x86_64`)
- **Python 3**, used by the disk-image tools

```bash
# Build the kernel and boot it in QEMU (reads the disk from ./storage)
sh tools/run.sh            # BIOS (SeaBIOS)
sh tools/run.sh --uefi     # UEFI (QEMU's OVMF)

# Build the boot images only: target/x86_64-unknown-none/debug/veilos-{bios,uefi}.img
sh tools/build.sh

# One bootable disk (bootloader, kernel and a 1 GB VEILOS volume from storage/):
# veilos-{bios,uefi}-disk.img. Or the volume loaded into memory with the kernel,
# for when VEILOS can't reach the disk it started from: veilos-{bios,uefi}-ram.img.
sh tools/build.sh --disk 1G
sh tools/build.sh --ramdisk 64M

# Build the release zip (dist/VEILOS.zip), as CI does
bash tools/package_release.sh
```

The kernel targets `x86_64-unknown-none` with `build-std`, linked in the top 2 GiB; see [`.cargo/config.toml`](.cargo/config.toml). It boots through [`bootloader` 0.11](https://github.com/rust-osdev/bootloader), on BIOS and UEFI alike, and draws on the framebuffer the firmware sets up until a display driver takes over. The QEMU options are in [`tools/run.sh`](tools/run.sh). VEILOS mounts as `/` only a volume with `VEILOS.VOL` at its root (other volumes are read-only); `tools/mkdisk.py` adds it, and `tools/addmarker.py IMAGE` adds it to an older disk image.

### Trying a change on a real PC

> [!WARNING]
> Test builds are for trying out changes. They may not work or be stable, so don't use one as your everyday version.

Every push to a branch other than `main` builds test disk images: the **Test images** workflow ([`test-images.yml`](.github/workflows/test-images.yml)), which also runs by hand from the Actions tab for any branch. Open the run, download the artifact under *Artifacts* (or `gh run download -R BAILYLEO987YT/VEILOS <run-id>`), and write one image to a USB stick:

- `veilos-uefi-disk.img`: UEFI PCs, with Secure Boot off;
- `veilos-bios-disk.img`: BIOS/CSM PCs;
- `veilos-uefi-ram.img`, `veilos-bios-ram.img`: the system loaded into memory (changes are lost), for when VEILOS can't reach the stick.

On Windows, [`tools/writestick.ps1`](tools/writestick.ps1) writes the image and reads it back to check it. It **erases the stick**, and shows you which one first:

```powershell
powershell -ExecutionPolicy Bypass -File tools\writestick.ps1 "C:\path\to\veilos-uefi-disk.img"
```

It only writes to USB disks; with more than one connected, add `-Disk N` to say which. Rufus (DD mode) or, on Linux, `dd` works too.

Nothing reaches `main` or the release until the branch is merged. To build the same images locally: `sh tools/build.sh --disk 4G` (and `--ramdisk 128M`), output in `target/x86_64-unknown-none/debug/`.

### Windows system DLLs

VEILOS's own `ntdll.dll`, `kernel32.dll`, `user32.dll` and the rest are built from the [`win32/`](win32) workspace. Prebuilt copies are committed to [`storage/system`](storage/system), so you only need to rebuild them if you change that code. [`win32/build.sh`](win32/build.sh) does it. It needs LLVM (`clang`, `lld-link`) and runs on Linux, or in Git Bash on Windows; only `sspicli.dll` needs the Windows SDK, and the committed one is kept without it. The Win32 test programs are under [`win32/tests`](win32/tests), with prebuilt binaries in [`storage/tests`](storage/tests) (a few tests cause an error on purpose and pass when it happens; for the rest, no errors is a pass).

### Native VEILOS apps

Native apps are programs written for VEILOS itself, in C or C++ ([`sdk/include/veil.h`](sdk/include/veil.h), [`sdk/lib/veil.lib`](sdk/lib/veil.lib)) or Rust ([`sdk/veil`](sdk/veil)): PE files that import only `veil.dll`, carry a manifest saying what they may do, and ship as signed packages (`.vpk`) that each user installs. Windows programs can use the same calls through a bridge. **To make one, app or game, read [`sdk/README.md`](sdk/README.md).** It needs no copy of this repository: the SDK for [Windows](https://github.com/BAILYLEO987YT/VEILOS/releases/latest/download/VEILOS-SDK-Windows.zip) or [Linux](https://github.com/BAILYLEO987YT/VEILOS/releases/latest/download/VEILOS-SDK-Linux.zip) has the tool, the headers, the documentation and five starter projects.

```
veilpack new game-c mygame org.example.mygame "My Game"
veilpack ui mygame --png window.png
veilpack build mygame
```

From a clone, `sh sdk/build_veilpack.sh` (or `sdk\build_veilpack.ps1`) builds `veilpack`. To try a package, put it in the `shared` folder next to the release's launch scripts before starting VEILOS and run `PKG INSTALL /mnt/d1p0/mygame.vpk` in its terminal. The design, with the reasons, is in [NATIVE_ABI_DESIGN.md](NATIVE_ABI_DESIGN.md); the test apps for each feature are in [`sdk/tests`](sdk/tests).

`veil.h`, `veil.def`, `sdk/docs/calls.md` and `veil.lib` are generated from [`win32/veil_abi`](win32/veil_abi) by `veilpack header`, `veilpack def`, `veilpack calls` and `llvm-lib /def:sdk/lib/veil.def /machine:x64 /out:sdk/lib/veil.lib`; regenerate them when that crate changes.

## Repository layout

| Path | Contents |
|---|---|
| [`src/`](src) | The kernel (layout below) |
| [`win32/`](win32) | The Windows system DLLs (Rust, built as real PE DLLs) and the Win32 test programs |
| [`storage/`](storage) | The disk contents VEILOS boots with: system DLLs, config and themes, fonts, wallpapers, test programs |
| [`sdk/`](sdk) | The native app SDK: the guide, C and Rust templates, the `veil` Rust crate, `veil.h` and `veil.lib`, examples and test apps |
| [`docs/`](docs) | Pictures for this page |
| [`tools/`](tools) | Disk-image builder, release and SDK packaging, the USB stick writer, the boot selector for updates, launcher scripts that ship in the zip, `veilpack` (the native app tool), and the tests: the rig that runs Windows programs in QEMU and says how far they got (`test_rig.py`), host tests of the parsers (`hosttests`), and a QEMU test for each of most features (`*_test`; [AGENTS.md](AGENTS.md) says when to run which) |
| [`.github/workflows/`](.github/workflows) | CI: builds, boots the result in QEMU, publishes the latest release (signed for updates) and the test build, and runs the host, SDK and update tests |

### The kernel (`src/`)

| Path | Contents |
|---|---|
| [`main.rs`](src/main.rs) | Entry point, boot sequence, the print and serial macros |
| [`arch/`](src/arch) | GDT, interrupts, I/O APIC, SMP bring-up, CPU power modes, meter and temperature, resting when idle, the timebase |
| [`mm/`](src/mm) | Physical memory, the kernel heap, per-process address spaces, ASLR |
| [`sched/`](src/sched) | Processes, kernel threads, the scheduler, the worker pool |
| [`hal/`](src/hal) | The device model and driver binding, PCI, PCIe hot-plug, the IOMMU (VT-d) |
| [`drivers/`](src/drivers) | Storage (AHCI, IDE, NVMe), network (e1000, r8169, virtio-net, iwlwifi, ath10k, WPA2 and WPA3), USB (storage, input, Bluetooth), touchpads, audio |
| [`fs/`](src/fs) | The VFS, the block layer, what was read kept in memory (`file_cache.rs`), FAT, exFAT, NTFS |
| [`net/`](src/net) | The network stack and its settings, TLS, HTTPS for updates, the question before a program goes online, internet time, the mesh (pairing, shared folder, task capsules, checkpoints) |
| [`security/`](src/security) | Security Mode, execution policy, capabilities, sandboxing, users, file ownership, sign-in methods, credentials, encryption |
| [`exec/`](src/exec) | PE parsing, the loaders, the DLL registry |
| [`nt/`](src/nt) | The Windows NT personality: system services, objects, memory, threads, files, registry, consoles, `ntos/` (the kernel interface for Windows drivers), `dxgk/` (dxgkrnl, the display port driver Windows display drivers register with) |
| [`native/`](src/native) | Native VEILOS apps: their system calls, windows, packages, modes and grants, and the built-in apps with VSH windows |
| [`gfx/`](src/gfx) | Framebuffers, the backlight, the GPU command model, 2D and 3D rendering, fonts, image decoders |
| [`gui/`](src/gui) | Windows and the UI runtime, the widget toolkit, the compositor, the desktop, the shared look (`look.rs`), sign-in and first setup, search, shortcuts, notifications, the clipboard |
| [`vsh/`](src/vsh) | The VSH shell and its language |
| [`sys/`](src/sys) | Kernel log, crash screen, recovery, ACPI, power, sleep and cooling, time zones and the clock, keyboard layouts, profiler, debugger, stability tests, hypervisor, installer, online updates, compression, "Get a browser" |
| [`userland/`](src/userland) | Built-in apps (File Manager, Terminal, Settings, Mesh Manager, Text Editor, Task Manager, music, PDF, zip, Logs), the list of installed programs, the Install VEILOS window |
| [`task/`](src/task) | The async executor, keyboard, mouse and pointer settings, the Terminal's commands |

## Documentation

| Document | What it covers | State |
|---|---|---|
| [VEILOS_DESIGN.md](VEILOS_DESIGN.md) | Philosophy and long-term vision: the Security/Performance duality, Windows compatibility, customisation, the Adaptive Resource Engine, Cluster Mode | Vision |
| [V1_CHECKLIST.md](V1_CHECKLIST.md) | What works and what's left before VEILOS could be someone's everyday system, and the idea list's progress | Kept current |
| [WIN32_DESIGN.md](WIN32_DESIGN.md) | How Windows programs run: the loader, the NT syscall ABI, the DLLs, the graphics stack, installers, 32-bit programs and `cmd.exe` | Built |
| [WDDM_DESIGN.md](WDDM_DESIGN.md) | Running the GPU vendors' own Windows drivers: the kernel driver host, dxgkrnl, video memory, Direct3D on the GPU | In progress |
| [BROWSER_DESIGN.md](BROWSER_DESIGN.md) | Running Chrome, Edge and Brave: "Get a browser", the sandbox, the stages, and the test rig | They run; the GPU is left |
| [UPDATE_DESIGN.md](UPDATE_DESIGN.md) | Updating VEILOS from inside VEILOS: releases, signing, test builds, and falling back | Built |
| [CRASH_SAFETY_DESIGN.md](CRASH_SAFETY_DESIGN.md) | How the disk stays whole when the power goes | Built |
| [ACCOUNTS_DESIGN.md](ACCOUNTS_DESIGN.md) | Accounts, sign-in and permissions: the wizard, login and lock screens, sign-in methods, saved keys, file ownership, the security log | Built |
| [HAL_DESIGN.md](HAL_DESIGN.md) | The hardware abstraction layer: device registry, multi-CPU and multi-device rendering, hot-plug, laptops, heat, power modes and sleep | Built; several GPUs planned |
| [sdk/README.md](sdk/README.md) | Making Native apps and games: the tools, starter projects and reference | Kept current |
| [NATIVE_ABI_DESIGN.md](NATIVE_ABI_DESIGN.md) | The native app ABI: named versioned system calls, crews (all-CPU work splitting), mesh offload, apps styled and laid out by VSH, a mode and grants per program, signed packages | Built; GPU placement and `perf.gpu` wait for WDDM, shadow stacks for CET |
| [AUDIT_2026-10.md](AUDIT_2026-10.md) | A code audit from October 2026, with notes on what was fixed soon after | Snapshot |
| [goal.md](goal.md), [ideas.txt](ideas.txt) | The original goals and the idea backlog | Reference |
| [AGENTS.md](AGENTS.md) | Checking a change, reading the repository and its conventions, written for AI coding agents | Kept current |

To customise VEILOS, start from the commented scripts it ships with: [SHELL.VSH](storage/SHELL.VSH) (the taskbar and Start), [ICONS.VSH](storage/ICONS.VSH) (its icons), [LOOK.VSH](storage/LOOK.VSH) (title bars, buttons and boxes), [config.vsh](storage/config.vsh) (settings) and [DARK.VSH](storage/THEMES/DARK.VSH) (a theme). The File Manager, Terminal, Settings and Mesh Manager have their own, `ui.vsh`, in [`storage/system/apps`](storage/system/apps); [storage/README.md](storage/README.md) says where your version of one goes.

## Roadmap

In rough priority order (details in the [design document](VEILOS_DESIGN.md) and the [checklist](V1_CHECKLIST.md)):

1. **Single-machine excellence.** A polished VEILOS for everyday use on a normal PC. Browsers, installers, updates and sleep are in place; what's left is polish, more Windows programs and more hardware.
2. **Games.** The next big milestone: browsers and games on the GPU, through the vendors' own drivers.
3. **Developer platform.** A native, capability-secure target for Rust and C programs: built ([`sdk/README.md`](sdk/README.md)) and growing; its GPU parts wait for the WDDM work.
4. **Cluster Mode.** Share work between trusted VEILOS machines: [the mesh](#the-mesh) is its start.
5. **Distributed and cloud features.**

## License

VEILOS is **source-available, not open source**, under the [Open Core Ventures Source Available License 1.0](LICENSE). You may modify, test and share modifications for **non-production use**. Using it in production needs a commercial agreement with the copyright holder. Any feedback or contributions you submit are licensed to the project's owner without restriction.

---

Built by Baily Hyslop.
