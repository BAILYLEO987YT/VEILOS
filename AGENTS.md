# AGENTS.md

Instructions for AI coding agents working on VEILOS. This file is loaded at the
start of every session, so it is kept short: [README.md](README.md) has the
full overview, layout tables and build options.

**Writing an app or game *for* VEILOS, not VEILOS itself?** Stop here and read
[sdk/README.md](sdk/README.md) and [sdk/templates/AGENTS.md](sdk/templates/AGENTS.md)
(`{SDK}` there is the `sdk` folder). The rest of this file and the kernel's code don't
apply to apps.

VEILOS is a from-scratch x86_64 OS in Rust (`no_std`, bare-metal target
`x86_64-unknown-none` with `build-std`) that runs Windows programs through its
own NT syscall layer and Rust-written Windows DLLs.

## Toolchain: use the pinned nightly

`rust-toolchain.toml` only says `nightly`, so a fresh install picks up the
newest nightly, and on recent ones the `x86_64 0.14` dependency fails to
compile (`E0046: missing forward_overflowing, backward_overflowing`). That
error is the toolchain, not the code. Use the nightly CI pins
(`RUSTUP_TOOLCHAIN` in `.github/workflows/release.yml`):

```bash
rustup toolchain install nightly-2026-05-11 --profile minimal --component rust-src,llvm-tools-preview
```

## Checking a change

The quickest way to verify a change is `cargo check`; both of these run on Linux:

```bash
cargo +nightly-2026-05-11 check                  # kernel (repo root), ~45 s cold
(cd win32 && cargo +nightly-2026-05-11 check)    # Windows DLLs, ~20 s cold
```

- The kernel currently builds with about 21 warnings. Don't treat them as
  failures, and don't add new ones.
- The kernel's parsers (disks, PE images, fonts, GIF, INF, registry, VSH and
  more) have host-side tests: `bash tools/hosttests/run.sh test` takes
  seconds, and `run.sh` alone also fuzzes and reports coverage. Run it after
  changing a file listed in `tools/hosttests/src/targets.rs`, and
  `bash tools/fscrash/run.sh quick` (power cuts, about a minute) after changing
  `src/fs`. After changing how accounts or owners are loaded or saved:
  `python3 tools/accounts_test/run.py KERNEL.img OUTDIR`. After changing the
  Wi-Fi panel (`gui/wifi_panel.rs`, `drivers/net/wifi.rs`), on a `wifi-test`
  build: `python3 tools/wifi_test/run.py KERNEL.img OUTDIR`. After changing the
  power modes or meter (`arch/powermode.rs`, `cpupower.rs`, `meter.rs`), on a
  `power-test` build: `python3 tools/power_test/run.py KERNEL.img OUTDIR`; the
  brightness (`gfx/backlight.rs`): `tools/power_test/brightness.py`, the same way.
  After changing when the screen goes off, sleep or the lid (`sys/idle`,
  `sys/awake.rs`, `net/mesh_sleep.rs`): `python3 tools/idle_test/run.py --boot
  KERNEL.img` (about 4 minutes).
  After changing the mouse (`task/mouse.rs`, `task/pointer.rs`, its page in
  Settings), on a `power-test` build: `python3 tools/pointer_test/run.py KERNEL.img OUTDIR`.
  After changing Start, Search, the tray's panels or signing in:
  `python3 tools/desktop_test/run.py KERNEL.img OUTDIR` (about a minute).
  After changing the first-time setup (`gui/login/setup_steps.rs`) or how the
  clock is set (`sys/clock_sync.rs`, `timezone.rs`), with a second image built
  with `wifi-test`: `python3 tools/setup_test/run.py KERNEL.img OUTDIR WIFI.img`
  (about a minute).
  After changing Bluetooth (`drivers/usb/bt.rs`, `a2dp.rs`, its page or panel),
  on a normal release build:
  `python3 tools/bluetooth_test/run.py KERNEL.img OUTDIR`.
  After changing how a network is joined (`bss.rs`, `sae.rs`, `wpa.rs`, `pmf.rs`):
  `bash tools/wpa_test/run.sh` joins a real access point's software, hostapd.
  After changing the list of installed programs or how they're removed
  (`userland/programs.rs`): `python3 tools/programs_test/run.py KERNEL.img OUTDIR`
  (about two minutes).
  After changing what Native apps get (`src/native`, `win32/veil`, `sdk/lib`):
  `python3 tools/native_test/run.py KERNEL.img OUTDIR` (about a minute).
  `cargo test` doesn't apply to the kernel itself.
- Runtime verification is a QEMU boot to the desktop:
  `bash tools/boot_test.sh DIR tcg` (CI does this after
  `bash tools/package_release.sh`). This is slow, so run it only when a change
  affects boot or runtime behaviour.
- To run one Windows program in QEMU and get its output, exit code and a
  screenshot: `python3 tools/test_rig.py --run /tests/w1test.exe` (a path on the
  VEILOS disk). With no arguments it runs the browser targets
  (`BROWSER_DESIGN.md`), which downloads about 1.3 GB the first time.
- The desktop draws only what changed (`src/gui/damage.rs`): whatever changes
  something shown must say so there. After changing that, build with
  `sh tools/build.sh --features damage-check`, use what you changed in QEMU, and
  look in the serial log for `[DAMAGE] STALE` (a part that wasn't redrawn).
- What is drawn in Rust (title bars, questions, panels, the older apps) takes
  its boxes from `src/gui/look.rs`: `panel`, `button`, `field`, `check`, `chosen`,
  `bar`. Their looks are in `storage/LOOK.VSH` and the theme, so don't draw
  buttons and boxes with `fill_rect` and fixed colours. `Style::builtin` has the
  same values, for when the file can't be used: change both.
- After changing the question about programs going online (`src/net/online.rs`,
  its card in `SHELL.VSH`) or how sockets wait for it:
  `python3 tools/test_rig.py online chrome-sandbox-online`. Other targets
  aren't asked.
- Building boot images (`sh tools/build.sh`) also needs `nightly-2026-11-01`
  for `tools/mkimage`. See README.md.
- `sh win32/build.sh` builds the DLLs into `storage/system/`, where the
  prebuilt ones are committed. It runs on Linux (`clang`, `lld-link`,
  `llvm-objdump`, `python3`), and on Windows in Git Bash. Without the Windows SDK it
  keeps the committed `sspicli.dll` (`win32/secur32`: Schannel, certificates);
  after changing that, run `sh win32/secur32/build_linux.sh`. `VEILOS_SYSTEM=DIR`
  builds into another folder: then copy only the DLLs you meant to change.

## Reading the repo efficiently

- Many source files are 70–250 KB (for example `src/userland/apps.rs`,
  `src/gui/desktop.rs`,
  `src/nt/subsystem.rs`, `src/drivers/net/iwlwifi.rs`, `src/gfx/raster3d.rs`,
  `src/net/distributed.rs`, `src/task/terminal.rs`, `src/vsh/vsh_lang.rs`,
  `win32/opengl32/src/lib.rs`). Search them for the function you need and read
  that range, rather than reading the whole file.
- The design docs are large and some have very long lines (`WIN32_DESIGN.md`
  is ~155 KB on ~200 lines, `NATIVE_ABI_DESIGN.md` ~170 KB, `WDDM_DESIGN.md`
  ~110 KB, `BROWSER_DESIGN.md` ~60 KB, the rest 7 to 50 KB). Search them for the relevant heading; only open the doc for the
  area you're changing:
  - Windows programs, NT syscalls, DLLs, GDI, installers, 32-bit programs, `cmd.exe` → `WIN32_DESIGN.md`
  - Windows display/kernel drivers, dxgkrnl → `WDDM_DESIGN.md`
  - running Chromium-based browsers, "Get a browser", the sandbox → `BROWSER_DESIGN.md`
  - accounts, sign-in, permissions, security log → `ACCOUNTS_DESIGN.md`
  - device model, PCI, hot-plug, laptops, heat, power modes, sleep → `HAL_DESIGN.md`
  - overall vision, Security/Performance modes → `VEILOS_DESIGN.md`
  - native app ABI → `NATIVE_ABI_DESIGN.md`
  - online updates, the boot selector, release signing → `UPDATE_DESIGN.md`
  - power cuts, the journal → `CRASH_SAFETY_DESIGN.md`
  - what's left for v1 → `V1_CHECKLIST.md` (update its row when a change
    finishes or alters one)
- Syscall numbers and layouts shared by the kernel and `ntdll.dll` live in
  `win32/nt_abi`. Change both sides together.
- The native app ABI lives in `win32/veil_abi` (call numbers, manifest), used
  by the kernel, `win32/veil` (veil.dll), `sdk/veil` and `tools/veilpack`.
  After changing it, regenerate `sdk/include/veil.h`, `sdk/lib/veil.def` and
  `sdk/lib/veil.lib` (see README.md). Run host tools and their tests from
  outside the repo with `--manifest-path`: the root `.cargo/config.toml`
  forces the kernel target and `build-std`.
- Skip unless the task is about them: `storage/` (the boot disk contents:
  binaries, fonts, images, prebuilt DLLs and test `.exe`s), `target/`,
  `scratch/` (one-off reverse-engineering helpers), and `*.lock` files.

## Conventions

- Kernel module map: see the "The kernel (`src/`)" table in README.md.
- Commits: a short subject describing the change; multi-part features use a
  series prefix (e.g. `Accounts A3: file ownership, ...`).
- CI (`.github/workflows/`) builds and QEMU-boot-tests every push. Pushes to
  `main` publish the public `latest` release, so work on a branch.
- Source-available licence (OCVSAL 1.0, see `LICENSE`). Don't add code
  copied from incompatible sources.
- No Microsoft, NVIDIA or Google binaries in the repository, tests included:
  `python3 tools/check_binaries.py` (CI runs it) fails on a tracked one.
