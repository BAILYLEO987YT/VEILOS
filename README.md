# VEILOS

**A from-scratch operating system, written in Rust, that runs Windows programs natively and lets you switch between security and speed while it's running.**

[![Build and release](https://github.com/BAILYLEO987YT/VEILOS/actions/workflows/release.yml/badge.svg)](https://github.com/BAILYLEO987YT/VEILOS/actions/workflows/release.yml)
[![License: OCVSAL 1.0](https://img.shields.io/badge/license-OCVSAL%201.0-lightgrey)](LICENSE)

[![OctoCounts](https://api.octocounts.com/badge/BAILYLEO987YT/VEILOS/branch/main)](https://octocounts.com/github/BAILYLEO987YT/VEILOS/tree/main)

> [!WARNING]
> VEILOS is an early, experimental project. It has checks and general case boundary's to not cause damage or harm to a test device and any already populated drives, though not every possibility is yet tested so it is advised when booting on hardware please ensure this hardware is designated test hardware or all data is backed up and replaceable.

> [!WARNING]
> VEILOS is currently under rapid development and there is no current version of a version update software so software versions can become outdated quickly and will require a re-install for an update, though files and data won't be lost each version with isolate you to that version until a self-update program is created at a later date.

## Why VEILOS?

- **Security and speed, switchable at runtime.** *Security Mode* (the default) enforces every capability check, keeps a full audit trail, writes through to disk and enforces W^X. *Performance Mode* uses a write-back disk cache, quieter logging and a longer time slice for the focused program, and measures about 2x faster at file creation and 6x faster at starting programs in QEMU. ASLR, SMEP and SMAP are on in both modes. Switch live, without rebooting, with `MODE SECURITY` or `MODE PERFORMANCE` in the terminal. A single program can also run in the other mode: *Open in Security Mode* / *Open in Performance Mode* in the right-click menus of the desktop, the file manager and Start pins, `RUN SECURITY file` in the terminal, or `MODE APP pid SECURITY|PERFORMANCE|FOLLOW`. When the system switches, a popup asks for each running program whether it follows or stays. Windows programs' own connections go through the firewall (`FIREWALL`, `/etc/firewall.txt`) in Security Mode.
- **Windows programs run natively.** There's no virtual machine and no Linux underneath. VEILOS implements the Windows NT interface itself, as user-mode DLLs written in Rust, in the same spirit as Wine and ReactOS.
- **Customisable all the way down.** Behaviour, not just colours. The shell, window snapping, themes and policy are driven by scripts you can edit.
- **Rust all the way down.** The kernel, drivers, network stack, and Windows DLLs are all Rust.

For the full vision, see [VEILOS_DESIGN.md](VEILOS_DESIGN.md).

## Try it

You don't need Rust. Every push to `main` is built and boot-tested in CI, then published as a zip.

1. Download **[VEILOS.zip](https://github.com/BAILYLEO987YT/VEILOS/releases/latest/download/VEILOS.zip)** and unzip it.
2. Install [QEMU](https://www.qemu.org/download/) (`brew install qemu` on macOS, `sudo apt install qemu-system-x86` on Debian/Ubuntu).
3. Run it:
   - **Windows:** double-click `run-windows.bat`
   - **macOS / Linux:** `sh run.sh`
4. On the first boot, the setup wizard creates your account: a username, a password or PIN (recommended, but you can skip it and turn on auto-login), and whether to keep the guest account. After that you sign in from the account tiles. A disk from an older VEILOS keeps its accounts and asks which one becomes the first admin.

The first boot can take a minute or two, because VEILOS runs emulated. VirtualBox and VMware aren't supported yet: the only display driver is for QEMU's. Files you create are kept in `veilos-storage.img`, and the boot messages go to `serial.log`.

## Status

VEILOS can currently do the following, in QEMU:

| Area | What works |
|---|---|
| **Desktop** | Window manager with snapping and tiling, taskbar, launcher, notifications, terminal, file manager (browse and open), text editor, image viewer, multiple displays and runtime resolution |
| **Windows compatibility** | Console and classic GUI programs: `cmd.exe`, Notepad, regedit, Git Bash, git, cargo, curl, and more. A real registry, GDI with TrueType text, common controls, dialogs and menus. Direct3D 9 / 11 and OpenGL are in progress. Windows kernel drivers (`.sys`) load, answer programs' requests and run PCI devices with their interrupts (Plug and Play), and a Windows display-only driver can present the desktop through VEILOS's own dxgkrnl: the first steps toward running the GPU vendors' own drivers ([WDDM_DESIGN.md](WDDM_DESIGN.md)) |
| **Kernel** | Preemptive multitasking, SMP, per-process address spaces, threads |
| **Accounts** | A first-boot wizard, account tiles and a lock screen (their look customisable from VSH, their behaviour not), passwords, PINs and several sign-in steps, sign-in delays instead of lockouts, plug-in sign-in methods that admins install as `.sys` drivers (`SIGNIN`), saved keys with a recovery key, file ownership, and a security log ([ACCOUNTS_DESIGN.md](ACCOUNTS_DESIGN.md)) |
| **Hardware** | SATA (AHCI) with GPT/MBR, FAT32 read/write, NTFS and exFAT read-only, virtio-net (with NIC bonding), Intel HD Audio, PCIe hot-plug |
| **Networking** | DHCP, TCP/UDP, DNS and TLS |

## Building from source

You'll need:

- **Rust nightly** with `rust-src` and `llvm-tools-preview`. [`rust-toolchain.toml`](rust-toolchain.toml) installs it automatically through `rustup`. CI pins `nightly-2026-05-11`; see [`release.yml`](.github/workflows/release.yml).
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
# for a USB stick until VEILOS drives USB storage: veilos-{bios,uefi}-ram.img.
sh tools/build.sh --disk 1G
sh tools/build.sh --ramdisk 64M

# Build the release zip (dist/VEILOS.zip), as CI does
bash tools/package_release.sh
```

The kernel targets `x86_64-unknown-none` with `build-std`, linked in the top 2 GiB; see [`.cargo/config.toml`](.cargo/config.toml). It boots through [`bootloader` 0.11](https://github.com/rust-osdev/bootloader), on BIOS and UEFI alike, and draws on the framebuffer the firmware sets up until a display driver takes over. The QEMU options are in [`tools/run.sh`](tools/run.sh). VEILOS mounts as `/` only a volume with `VEILOS.VOL` at its root (other volumes are read-only); `tools/mkdisk.py` adds it, and `tools/addmarker.py IMAGE` adds it to an older disk image.

To test the mesh/cluster networking, [`run_dual.ps1`](run_dual.ps1) starts two VEILOS VMs connected by a socket network (Windows PowerShell). Mesh nodes only work with nodes they're paired with: `MESH PAIR peerN` in the terminal (or Pair in the mesh manager) shows the same code on both machines, and once both people confirm, DFS and remote exec between them are authenticated and encrypted (Noise); `PEERS` shows which nodes are paired. A paired node's DFS only reaches the other's `/mesh` folder (`DFSGET peer1 /notes.txt` reads its `/mesh/notes.txt`). A native app with the `mesh` ability can send work to paired nodes that accept it (a Compute or Delegate node, not a Tenant) when `MESH_OFFLOAD_POLICY` is `always`, or under `ask` once someone at the machine runs `MESH ALLOW <app id>` (for that boot); `MESH JOBS` shows the jobs going out and the kernels running here.

### Trying a change on a real PC

> [!WARNING]
> Test versions are not assured to work, though being double checked and used to test features it may or may not be stable for regular use. It is not advised to run a test build as a normal every day version.

Every push to a branch other than `main` builds test disk images: the **Test images** workflow ([`test-images.yml`](.github/workflows/test-images.yml)), which also runs by hand from the Actions tab for any branch. Open the run, download the artifact under *Artifacts* (or `gh run download -R BAILYLEO987YT/VEILOS <run-id>`), and write one image to a USB stick with Rufus (DD mode) or `dd`:

- `veilos-uefi-disk.img`: UEFI PCs, with Secure Boot off;
- `veilos-bios-disk.img`: BIOS/CSM PCs;
- `veilos-uefi-ram.img`, `veilos-bios-ram.img`: the system loaded into memory (changes are lost), for when VEILOS can't reach the stick.

Nothing reaches `main` or the release until the branch is merged. To build the same images locally: `sh tools/build.sh --disk 4G` (and `--ramdisk 128M`), output in `target/x86_64-unknown-none/debug/`.

### Windows system DLLs

VEILOS's own `ntdll.dll`, `kernel32.dll`, `user32.dll` and the rest are built from the [`win32/`](win32) workspace. Prebuilt copies are committed to [`storage/system`](storage/system), so you only need to rebuild them if you change that code. [`win32/build.sh`](win32/build.sh) does it. It's written for Git Bash on Windows and needs LLVM (`clang-cl`, `lld-link`) installed. The Win32 test programs are under [`win32/tests`](win32/tests), with prebuilt binaries in [`storage/tests`](storage/tests) (some tests are designed to cause errors to where if they do they count as passed, though its best to assume no errors is a pass).

Native VEILOS apps (the plan is in [NATIVE_ABI_DESIGN.md](NATIVE_ABI_DESIGN.md); steps N1 to N4 run them with files, memory, the console, threads, crews and windows defined by VSH scripts, rounded or masked and with frames of their own, so far, N5 made the mesh paired-only and encrypted, and N6 lets them send pure functions of their own exe, *mesh kernels*, to paired machines, running a piece here again whenever a machine fails; N7 opens crews, system information and app windows to Windows programs that carry a manifest; N8 shows them the CPUs behind the logical one, performance and efficiency cores, SMT and caches, and places them on a set of CPUs, which the user's `APP_PLACEMENT` overrides) are PE programs that import only `veil.dll`. Build one with any compiler that targets `x86_64-pc-windows-msvc`, from Rust with [`sdk/veil`](sdk/veil) or from C and C++ with [`sdk/include/veil.h`](sdk/include/veil.h) and [`sdk/lib/veil.lib`](sdk/lib/veil.lib), then mark it native with `veilpack pack APP.exe --manifest veil.toml -o APP.exe`. A Windows program can use the same calls through the bridge: link it with `veil.lib` as well and pack it with `veilpack pack --windows PROGRAM.exe --manifest veil.toml -o PROGRAM.exe`, which keeps it a Windows program and adds the manifest (without one, every native call is refused). [`sdk/examples`](sdk/examples) has both kinds. **To write an app, start with [`sdk/README.md`](sdk/README.md)**, the guide: `sh sdk/new_app.sh c|rust FOLDER APP_ID` copies a template ([`sdk/templates`](sdk/templates): a window app in C or in Rust whose `build.sh` makes the signed `.vpk`). The build scripts run on Linux and in Git Bash on Windows: C apps need LLVM (`clang`, `lld-link`), Rust apps link with Rust's own `rust-lld`. Build `veilpack` from outside the repository, because the repository's `.cargo/config.toml` targets the kernel:

```bash
cargo +nightly-2026-05-11 build --release --manifest-path /path/to/VEILOS/tools/veilpack/Cargo.toml
```

The native test apps are in [`sdk/tests`](sdk/tests): `sh sdk/tests/hello_native/build.sh` builds `hello_native` in C and in Rust into `storage/tests/` (run them with `RUN /tests/hello_native_c.exe` in the terminal; `APPLOG` shows what they did), and `sh sdk/tests/crew_bench/build.sh` builds `crew_bench` in C and Rust (threads, `veil_wait`/`veil_wake`, crews and a speedup benchmark) and `tlb_probe` (which must end with an access violation: it reads a page another CPU freed). `sh sdk/tests/ui_demo/build.sh` builds `ui_demo` (Rust) into `storage/tests/ui_demo/`, an app whose window comes from its `ui.vsh`: run it, then copy its `example_override.vsh` to `/home/<you>/apps/org.veilos.tests.ui_demo.vsh` with `CP` and `APPUI RELOAD ui_demo` to see a user override restyle it. `sh sdk/tests/shape_demo/build.sh` builds `shape_demo` (Rust) into `storage/tests/shape_demo/`: a rounded window whose title bar its script draws, and a window in the outline of a PNG mask (`WINDOW_SHAPE`, `WINDOW_FRAME`); its `system_frame_override.vsh`, copied to `/home/<you>/apps/org.veilos.tests.shape_demo.vsh`, gives the rounded one the desktop's frame back. `sh sdk/tests/win_bridge/build.sh` builds `win_bridge`, a Windows console program (it imports `kernel32.dll`) that runs a crew job through the bridge and is refused a call its manifest doesn't declare, and `win_bridge_bare.exe`, the same program without a manifest, which is refused every native call. `sh sdk/tests/hw_place/build.sh` builds `hw_place`, an app whose manifest asks for efficiency cores: it lists the CPUs and checks that its threads and crew stay on the CPUs it was placed on. `HW` in the terminal shows the CPUs as apps see them and `HW APPS` where placed apps run; a CPU without performance and efficiency cores (any VM) can be given simulated ones with `HW SIMULATE 2-3` (administrators). To place an app yourself, put a list like `var APP_PLACEMENT = [ { app: "org.veilos.tests.crew_bench_c", cpus: "2-3" }, { app: "org.example.indexer", placement: "efficiency" } ];` in your `/home/<you>/user.vsh`: it beats what the app asks for. `sh sdk/tests/mode_test/build.sh` builds `mode_answer` and `mode_late`, native apps that answer a mode switch within its deadline or don't (both lose write access to their writable code on leaving Performance Mode), and `mode_win`, a Windows program that tries a writable and executable page, listens on port 47100 and writes a file: run it with `RUN SECURITY /tests/mode_win.exe` on a Performance system and `MODE` shows it written through while other programs cache. `sh sdk/tests/grants_test/build.sh` builds the grant tests: `grant_perf` reserves CPUs for a crew (`HW CORES` in a second terminal shows nothing else runs there), drops abilities and writes through or back; `grant_secret` (a Windows program with the bridge) holds secret memory and seals pages, and `secret_reader` tries to read it. `sh sdk/tests/ring_test/build.sh` builds `ring_test`, the `perf.rings` test: file reads and writes, wake-ups and errors through a ring, then a polled ring that makes no system call; run it in Performance Mode and, when it asks, switch it with `MODE APP <pid> SECURITY` and back. `sh sdk/tests/cell_test/build.sh` builds `cell_test`, the `sec.cells` test: parts of the app run as cells (processes of their own with fewer abilities), messages through their channels, a hostile cell, memory limits and the most cells there are; run it in Performance Mode and, when it asks, switch it the same way (a cell follows its app, and `MODE APP` on a cell's pid is refused). `sh sdk/tests/mem_test/build.sh` builds `mem_test`, the `perf.memory` test: 2 MiB pages, memory brought in up front, protection changes on part of a 2 MiB page, and `veil_mem_stats`; run it in Performance Mode and switch it the same way when it asks. `sh sdk/tests/net_test/build.sh` builds `net_test` and `sh sdk/tests/net_bridge/build.sh` builds `net_bridge`, the `perf.flows` and `sec.endpoints` tests: native sockets (`veil_net_*`) and Winsock through the bridge, reaching only the endpoints they declare, and in Performance Mode skipping the firewall for those alone. They need the host to answer (TCP echo on 7001 and 7002, UDP echo on 7003, nothing on 7004, a DNS server for `echo.test`); start `net_test` in Security Mode and switch it with `MODE APP <pid> PERFORMANCE` when it asks. `sh sdk/tests/input_test/build.sh` builds the `sec.input` tests into `storage/tests/input_test/`: `input_test`, a sign-in window with a `field` for the user name, a `secure` password field and a `private` recovery code (it prints what its fields send it), `input_plain`, the same app without the grant, and three Windows programs: `keyspy`, which polls GetAsyncKeyState and opens a window asking for the focus every 15 seconds, `pwedit`, a window with a Windows password edit, and `winpoke`, which goes for another program's window through ntdll (start it, then `pwedit` from a second terminal: it tries everything while the password edit has the focus, then again after Alt+Tab, and logs each result as `winpoke:` on the serial log). Run `input_test` in one terminal and `keyspy` in another, then type into the password field: `keyspy` sees none of those keys, its windows open behind, and Print Screen covers the field and the code. `sh sdk/tests/vault_test/build.sh` builds the `sec.vault` test into `storage/tests/vault_test/`: `vault_test` (run it twice, with a reboot between: the first run writes its vault, the next reads it back), the same exe in `other/` (refused: the vault is bound to the first), and `vault_plain`, without the grant. `VAULT` in the terminal lists your app vaults; `VAULT BIND` and `VAULT DELETE` move or remove one. `sh sdk/tests/pkg_test/build.sh` builds the package test into `storage/tests/pkg_test/`: three versions of one app as `.vpk` packages (the third renames its program), the second signed by another key, a tampered copy, and `holder/`, a copy that keeps the installed app's `notes.txt` open; it makes two throwaway developer keys in its `build/` folder each time. Each run also prints what `veil_self_check` (`sec.self_check`) says: intact as installed, not installed from `holder/`, changed once you `CP` something over one of the installed files.

To ship an app, sign it into a package (`.vpk`, NATIVE_ABI_DESIGN.md §11): `veilpack keygen -o dev.key` once (keep that file private and backed up: updates must be signed by the same key), then `veilpack package --key dev.key APP.exe [--dir assets] [--file README.txt] -o APP.vpk`, which adds the manifest's UI scripts and the app's own DLLs itself; `veilpack inspect APP.vpk` checks one. On VEILOS, opening a `.vpk` (or `PKG INSTALL /path/APP.vpk` in the terminal) installs it for the signed-in user in `/home/<you>/apps/<id>/` and pins it to the Start menu; `PKG LIST`, `PKG INFO`, `PKG REMOVE <id> [ALL]` and `PKG FORGET <id>` manage them. An installed app with the `sec.self_check` grant can ask the kernel whether its files are still the ones its signed package installed (`veil_self_check`), and refuse secrets if they aren't.

`veil.h`, `veil.def` and `veil.lib` are generated from [`win32/veil_abi`](win32/veil_abi) by `veilpack header`, `veilpack def` and `llvm-lib /def:sdk/lib/veil.def /machine:x64 /out:sdk/lib/veil.lib`; regenerate them when that crate changes.

## Repository layout

| Path | Contents |
|---|---|
| [`src/`](src) | The kernel (layout below) |
| [`win32/`](win32) | The Windows system DLLs (Rust, built as real PE DLLs) and the Win32 test programs |
| [`storage/`](storage) | The disk contents VEILOS boots with: system DLLs, config and themes, fonts, wallpapers, test programs |
| [`sdk/`](sdk) | The native app SDK: the `veil` Rust crate, `veil.h` and `veil.lib` for C and C++, examples |
| [`tools/`](tools) | Disk-image builder, release packaging and boot-test scripts, launcher scripts that ship in the zip, `veilpack` |
| [`.github/workflows/`](.github/workflows) | CI: builds, boots the result in QEMU, and publishes the latest release |

### The kernel (`src/`)

| Path | Contents |
|---|---|
| [`main.rs`](src/main.rs) | Entry point, boot sequence, the print and serial macros |
| [`arch/`](src/arch) | GDT, interrupts, I/O APIC, SMP bring-up, the timebase |
| [`mm/`](src/mm) | Physical memory, the kernel heap, per-process address spaces, ASLR |
| [`sched/`](src/sched) | Processes, kernel threads, the scheduler, the worker pool |
| [`hal/`](src/hal) | The device model and driver binding, PCI, PCIe hot-plug |
| [`drivers/`](src/drivers) | Storage (AHCI, IDE, NVMe), network (e1000, r8169, virtio-net, iwlwifi, WPA2), USB, audio |
| [`fs/`](src/fs) | The VFS, the block layer, FAT, exFAT, NTFS |
| [`net/`](src/net) | The network stack, TLS, the distributed mesh (task capsules, checkpoints) |
| [`security/`](src/security) | Security Mode, execution policy, capabilities, sandboxing, users, credentials, encryption |
| [`exec/`](src/exec) | PE parsing, the loaders, the DLL registry |
| [`nt/`](src/nt) | The Windows NT personality: system services, objects, memory, threads, files, registry, consoles, `ntos/` (the kernel interface for Windows drivers), `dxgk/` (dxgkrnl, the display port driver Windows display drivers register with) |
| [`gfx/`](src/gfx) | Framebuffers, the GPU command model, 2D and 3D rendering, fonts, image decoders |
| [`gui/`](src/gui) | Windows and the UI runtime, the widget toolkit, the compositor, the desktop, the clipboard |
| [`vsh/`](src/vsh) | The VSH shell and its language |
| [`sys/`](src/sys) | Kernel log, crash screen, power, profiler, debugger, stability tests, hypervisor, installer, compression |
| [`userland/`](src/userland) | Native apps, the app repository, the package manager, SDKs, the native runtime, distribution |
| [`task/`](src/task) | The async executor, keyboard and mouse input, the terminal |

## Documentation

| Document | What it covers |
|---|---|
| [VEILOS_DESIGN.md](VEILOS_DESIGN.md) | Philosophy and long-term vision: the Security/Performance duality, Windows compatibility, customisation, the Adaptive Resource Engine, Cluster Mode |
| [WIN32_DESIGN.md](WIN32_DESIGN.md) | How Windows programs run: the loader, the NT syscall ABI, the DLLs and the graphics stack |
| [ACCOUNTS_DESIGN.md](ACCOUNTS_DESIGN.md) | Accounts, sign-in and permissions: the wizard, login and lock screens, sign-in methods, saved keys, file ownership, the security log |
| [NATIVE_ABI_DESIGN.md](NATIVE_ABI_DESIGN.md) | The plan for the native app ABI: named versioned system calls, crews (all-CPU work splitting), mesh offload, apps styled and laid out by VSH |
| [HAL_DESIGN.md](HAL_DESIGN.md) | The hardware abstraction layer: device registry, multi-CPU and multi-device rendering, hot-plug, power states |
| [V1_CHECKLIST.md](V1_CHECKLIST.md) | What's left before VEILOS could be someone's everyday system |
| [AUDIT_2026-10.md](AUDIT_2026-10.md) | A code audit from October 2026 |
| [goal.md](goal.md), [ideas.txt](ideas.txt) | The original goals and the idea backlog |
| [SHELL.vsh](storage/SHELL.VSH), [config.vsh](storage/config.vsh), [DARK.vsh](storage/THEMES/DARK.VSH) | documented examples of how to use the custom scripting language to control the OS customisation |

## Roadmap

In rough priority order (details in the design document and checklist):

1. **Single-machine excellence.** UEFI boot, USB, NVMe, a real network card, ACPI, an installer, a crash-safe filesystem, and a web browser, so VEILOS can be used on a normal PC.
2. **Developer platform.** A native, capability-secure target for Rust programs.
3. **Cluster Mode.** Share work between trusted VEILOS machines.
4. **Distributed and cloud features.**

## License

VEILOS is **source-available, not open source**, under the [Open Core Ventures Source Available License 1.0](LICENSE). You may modify, test and share modifications for **non-production use**. Using it in production needs a commercial agreement with the copyright holder. Any feedback or contributions you submit are licensed to the project's owner without restriction.

---

Built by Baily Hyslop.
