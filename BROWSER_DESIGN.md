# VEILOS browsers: getting Chromium running

**Status:** plan, 2026-12-21. Nothing here is built yet. The measurements are from that day, with an unmodified Windows build of Chromium (snapshot r1779442) on VEILOS `eb96a08` in QEMU (TCG).

## Goal

Run unmodified 64-bit Windows Chrome, Edge and Brave. All three are built on Chromium, so nearly all the work is shared, and Electron apps use the same base. Firefox is a bonus: a different engine, but it needs many of the same Windows pieces. It hasn't been measured, and VEILOS doesn't run it today either.

"Working" means: open a window, load HTTPS sites, scroll, type, open tabs, download a file, play sound, close, and reopen with the profile intact.

**Not in the first version:** Widevine (Netflix and similar), passkeys and Windows Hello, printing, WebUSB, casting, Chrome's own updater.

## Where VEILOS is today

**The loader takes Chromium as it is.** Every image that was tried maps, relocates and starts.

### Imports

| Module | Imported at | Functions | Exported by VEILOS | Export that only fails | Absent |
|---|---|---|---|---|---|
| `chrome.exe` | load | 254 | 236 | 0 | 18 |
| `chrome.dll` | load | 493 | 416 | 7 | 70 |
| `chrome.dll` | first use | 808 | 392 | 39 | 377 |
| `chrome_renderer.dll` | load | 421 | 372 | 4 | 45 |
| `chrome_renderer.dll` | first use | 544 | 295 | 25 | 224 |

- Absent first-use imports matter only when that feature runs. Many are Bluetooth, HID, USB, smart cards, event logs and printing.
- "Exported" only says the name is there. Several exports report success and do nothing (below), and those are harder to find than missing ones.

### What runs

| Program | Result |
|---|---|
| Node 26.15.1 (V8, as in Chromium) | Compiled JavaScript, WebAssembly, worker threads, timers and file access work. `child_process.fork`, a listener on 127.0.0.1 and `console.log` output fail. |
| `chrome.exe` | Before B1, stopped at its first missing call, `RtlFormatCurrentUserKeyPath`. Since B1, `chrome.dll` loads and runs; the next missing call is `GetThreadPriorityBoost`. |
| `content_shell.exe` (Chromium's engine with a minimal window) | Before B1, ended itself in the sandbox set-up, which `--no-sandbox` doesn't avoid: `GetProcessWindowStation` answered 0. Since B1 it makes its window station and desktop, and stops when it asks for the user's languages. |

### Blockers found

| # | Problem | Evidence | Stage |
|---|---|---|---|
| 1 | **Done.** Any program could panic the kernel by passing a non-canonical pointer (`0xaaaa…`, Chromium's fill for uninitialised memory) to a system call, or ask for memory to be committed, freed or mapped at a kernel address. | Fixed and tested by `win32/tests/w44` (`ptr1.exe`). | B0 |
| 2 | **Done.** `PEB.LoaderLock` (+0x110) was null. `chrome_elf.dll` reads its owner to ask whether it's inside a `DllMain`, so it's a real lock now: held through startup, thread starts and `LoadLibrary`, and free when the program's entry runs. | Tested by `win32/tests/w45` (`start1.exe`) | B1 |
| 3 | **Done.** No window station or desktop objects. They're the kernel's now (`nt/winsta.rs`): `WinSta0` with `Default` and `Winlogon`, others by name, and a process and its threads each on one. Security set on them is kept and given back, but **not enforced** until B6, and `SwitchDesktop` to another desktop fails. | `start1.exe` | B1 |
| 4 | **Commit state is kept per region, not per page** (`nt/memory.rs`). Committing 8 KiB of a 16 MiB reservation makes `VirtualQuery` call all of it committed. Decommitting one page marks all of it reserved, so a later release skips freeing the rest. | Reproduced; the leak is from reading `virtual_free` | B2 |
| 5 | Releasing a region walks every page of it. 1 GiB with one page committed took 77 ms, so a 1 TiB V8 reservation would take over a minute at exit (extrapolated, under TCG). | Measured | B2 |
| 6 | Committed memory gets its frames at once: 256 MiB untouched took 465 ms and used 256 MiB | Measured | B2 |
| 7 | Completion ports live in `kernel32` with fixed tables (16 ports, 128 files, 64 pending, 256 queued) and a thread per blocked pipe read. Chromium's IPC is built on this. | `kernel32/iocp.rs` | B2 |
| 8 | Named pipe modes are ignored, `TransactNamedPipe` and `GetNamedPipeHandleState` fail | Node's `fork` stops on the second | B2 |
| 9 | Overlapped `WSARecv`/`WSASend` finish at once or fail; they never stay pending | `ws2_32/lib.rs` | B3 |
| 10 | **No `dwrite.dll`.** Chromium removed its GDI text path, so there's no fallback. | `chrome.dll` and the renderer import it at load | B3 |
| 11 | `CreateDIBSection` ignores its section argument. Chromium's software compositor shares pixels between processes this way, so windows would stay blank. | `gdi32/dib.rs` | B4 |
| 12 | COM has no classes, and image pages aren't shared between processes, so each renderer has its own copy of what it touches of a 257 MB DLL | `kernel32/com.rs`, `nt/demand.rs` | B4, B5 |
| 13 | File locks, job objects, `SuspendThread` and thread contexts are stubs, some of which report success | `kernel32` | B5, B6 |
| 14 | `ntdll`'s stubs encode `mov r10, rcx` as `49 89 CA`; Windows uses `4C 8B D1`. Chromium's sandbox patches these stubs by matching their bytes. | Disassembled; the sandbox's check is from knowledge of its source, not yet seen failing | B6 |
| 15 | **Done.** `brave.exe` and `content_shell.exe` weren't in Security Mode's W^X exemptions (`chrome.exe` and `msedge.exe` were) | `security/mode.rs` | B1 |

## Approach

- **Software drawing first.** The GPU path needs shared textures and more of DXGI than `d3d11.dll` has (`OpenSharedResource` is a stub). It can follow without holding up the rest.
- **Smallest program first:** Node, then `content_shell`, then headless Chrome, then the full window. Each adds one layer, so a failure points at that layer.
- **`--no-sandbox` until B6,** in development only. Without it, a malicious page that breaks the renderer has the user's full rights. Don't offer a browser to users as an everyday one before B6.
- **No functions that pretend to succeed.** A missing call names itself; a false success costs days.
- **Browsers stay out of the repository.** Test disks are made with `mkdisk.py --add`.

## Stages

The estimates are rough guesses, scaled from this repository's own history (Win32 S1 to S6 took about 5 days, WDDM W1 to W6d about 4 weeks). B3 and B4 are the least certain.

| Stage | Work | Done when | Guess |
|---|---|---|---|
| **B0: test rig ✅** | Fix #1. A way to start a program at boot and log its output and exit code, in test builds only (`src/sys/autorun.rs`). A script that makes a browser disk and runs the targets (`tools/test_rig.py`). | One command prints how far each target got, and bad pointers give an error | 1-2 days |
| **B1: starts ✅** | #2, #3, #15. The registry through `ntdll` (`NtOpenKeyEx`, `NtCreateKey`, `NtDeleteKey`, values, `RtlFormatCurrentUserKeyPath`). The 18 absent `chrome.exe` imports; those for things VEILOS doesn't have (ending a job, thread power hints, crash modules) fail and say so. Access lists and security descriptors that are really built and read (`kernel32/acl.rs`); the old calls reported success and did nothing. | The rig's `chrome` gets to "chrome.dll loaded"; `content_shell` gets past sandbox set-up | 2-4 days |
| **B2: memory and IPC** | Per-page commit state, frames on first touch, release that visits only committed pages. Completion ports in the kernel. Real pipe modes and transactions. Node's three failures. | A memory test matches Windows; Node's `fork` works; a parent and child exchange 10,000 messages | 1-2 weeks |
| **B3: a page, no window** | `dwrite.dll` over the existing font engine: collections, matching, fallback, metrics, outlines, glyph bitmaps. Pending socket I/O, `GetAdaptersAddresses`. The absent load-time imports, and security descriptors from text (SDDL). | Headless `--dump-dom` of a local file, then of an HTTPS site, then `--screenshot` with correct text | 1-2 weeks |
| **B4: a window** | #11, `UpdateLayeredWindow`, regions, `dwmapi`, `uxtheme`, `shlwapi`, raw input, the COM classes it asks for | `content_shell`, then Chrome, shows a page; mouse, keyboard and scrolling work | 1-2 weeks |
| **B5: daily use** | File locks, `ReplaceFileW`, sharing modes, folder watching, job objects, WASAPI sound, file dialogs, shared image pages. Then Edge and Brave. | The "working" list above, in all three; ten tabs for an hour | 2-3 weeks |
| **B6: sandbox** | #14, restricted and AppContainer tokens, integrity levels, separate desktops, thread contexts, mitigation policies | Chrome runs without `--no-sandbox`, and a renderer can't open the user's files | 2-4 weeks |
| **B7: after** | An Electron app; compositing on the GPU; installers (`setup.exe`); Firefox | Each on its own | not sized |

**Dates.** B0 to B4, the first browser window, add up to about 4 to 7 weeks at November's pace: **mid-January to early February 2027**. Through B6 it's about 8 to 14 weeks. A browser by Christmas Eve 2026 isn't realistic. **B0, plus a start on B1, is.**

**Electron** apps can be tried from B4, and don't need B5's Edge and Brave work. They add Node's side, which B2 covers.

## Risks

- **DirectWrite is the largest new piece.** Start with only the calls Chromium makes, logging the rest by name.
- **The filesystem isn't crash-safe,** and a browser profile is many small databases written all the time. A power cut could damage more than the profile. Do the journal (V1_CHECKLIST.md) before calling B5 finished.
- **Memory.** Up to 512 MB of kernel heap, 256 KiB of it per thread. A browser with ten tabs may have hundreds of threads. Measure in B4.
- **Chromium changes every few weeks.** Pin one build per stage and move forward between stages.
- **Emulation is slow** and may trip Chromium's own hang timers. From B3 on, check on the test PC too.

## Measuring again

How far each target gets, and what stops it (`--list` names them, `--help` says the rest):

```bash
python3 tools/test_rig.py
```

It downloads the pinned builds the first time, about 720 MB. On 2026-12-22:

| Target | Result |
|---|---|
| `ptr1` | Passes, and so does `--run /tests/start1.exe` (B1's test) |
| `node` | 5 of 9: JIT, wasm, files, timers and workers work; `console.log`, 127.0.0.1, named pipes and `fork` don't |
| `content_shell` | Stops at `GetThreadPreferredUILanguages`. With `--zero`, at the check that there's a language (`l10n_util_win.cc:88`) |
| `chrome` | Loads `chrome.dll`, then stops at `GetThreadPriorityBoost`. On the way its crash reporter fails: `ConvertStringSecurityDescriptorToSecurityDescriptorW` and `TransactNamedPipe` (#8) aren't there. With `--zero`, it ends because its crash server didn't start |

The imports:

```bash
python3 tools/import_census.py chrome-win/chrome.dll
```

Builds are at `storage.googleapis.com/chromium-browser-snapshots/Win_x64/<revision>/` (`chrome-win.zip`, `content-shell.zip`). The census counts an export that only fails as provided and adds load-time and first-use imports together; the table above separates them.
