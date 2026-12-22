# VEILOS browsers: getting Chromium running

**Status:** B0 to B3 are done (2026-12-22): Chrome runs without a window, loads a page over HTTPS and draws it. The plan is from 2026-12-21, and the measurements are from that day, with an unmodified Windows build of Chromium (snapshot r1779442) on VEILOS `eb96a08` in QEMU (TCG).

## Goal

Run unmodified 64-bit Windows Chrome, Edge and Brave. All three are built on Chromium, so nearly all the work is shared, and Electron apps use the same base. Firefox is a bonus: a different engine, but it needs many of the same Windows pieces. It hasn't been measured, and VEILOS doesn't run it today either.

"Working" means: open a window, load HTTPS sites, scroll, type, open tabs, download a file, play sound, close, and reopen with the profile intact.

**Not in the first version:** Widevine (Netflix and similar), passkeys and Windows Hello, printing, WebUSB, casting, Chrome's own updater.

## Where VEILOS is today

**The loader takes Chromium as it is.** Every image that was tried maps, relocates and starts.

### Imports

Before B1. Since B3, none that `chrome.exe`, `chrome.dll` or `content_shell.exe` asks for is absent: what VEILOS doesn't have fails and says so.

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
| Node 26.15.1 (V8, as in Chromium) | Before B2, compiled JavaScript, WebAssembly, worker threads, timers and file access worked; `child_process.fork`, a listener on 127.0.0.1 and `console.log` output failed. Since B2 all of them work. |
| `chrome.exe` | Before B1, stopped at its first missing call, `RtlFormatCurrentUserKeyPath`. Since B3 it runs with its GPU, network and renderer processes, and `--headless` loads pages, runs their scripts, and prints or draws them. |
| `content_shell.exe` (Chromium's engine with a minimal window) | Before B1, ended itself in the sandbox set-up, which `--no-sandbox` doesn't avoid: `GetProcessWindowStation` answered 0. Since B3 it shows a page, in one process. |

### Blockers found

| # | Problem | Evidence | Stage |
|---|---|---|---|
| 1 | **Done.** Any program could panic the kernel by passing a non-canonical pointer (`0xaaaa…`, Chromium's fill for uninitialised memory) to a system call, or ask for memory to be committed, freed or mapped at a kernel address. | Fixed and tested by `win32/tests/w44` (`ptr1.exe`). | B0 |
| 2 | **Done.** `PEB.LoaderLock` (+0x110) was null. `chrome_elf.dll` reads its owner to ask whether it's inside a `DllMain`, so it's a real lock now: held through startup, thread starts and `LoadLibrary`, and free when the program's entry runs. | Tested by `win32/tests/w45` (`start1.exe`) | B1 |
| 3 | **Done.** No window station or desktop objects. They're the kernel's now (`nt/winsta.rs`): `WinSta0` with `Default` and `Winlogon`, others by name, and a process and its threads each on one. Security set on them is kept and given back, but **not enforced** until B6, and `SwitchDesktop` to another desktop fails. | `start1.exe` | B1 |
| 4 | **Done.** Commit state was kept per region, not per page: committing 8 KiB of a 16 MiB reservation made `VirtualQuery` call all of it committed, and decommitting one page leaked the rest at release. It's kept per page now (`nt/commit.rs`). | `win32/tests/w46` (`mem1.exe`) | B2 |
| 5 | **Done.** Releasing a region walked every page of it, so a 1 TiB V8 reservation would have taken over a minute at exit. It visits only the page tables that exist. | `mem1.exe` | B2 |
| 6 | **Done.** Committed memory got its frames at once: 256 MiB untouched took 465 ms and used 256 MiB. A page gets its frame when it's first touched. | `mem1.exe` | B2 |
| 7 | **Done.** Completion ports lived in `kernel32` with fixed tables and a thread for each blocked pipe read. They're kernel objects now, with requests that stay pending and can be cancelled (`nt/io.rs`). | `win32/tests/w46` (`ipc1.exe`) | B2 |
| 8 | **Done.** Named pipe modes were ignored, and `TransactNamedPipe` and `GetNamedPipeHandleState` failed. Pipes have message mode, quotas, transactions, instance limits and disconnection (`nt/pipe.rs`). | `ipc1.exe`; Node's `fork` | B2 |
| 9 | **Done early.** Overlapped `WSARecv` and `WSASend` finished at once or failed, and there was no `AcceptEx` or `ConnectEx`. They stay pending now (`nt/sockio.rs`). libuv can't listen without them, so this moved from B3 to B2. Still missing: completion routines, and `AcceptEx` with a first message. | `ipc1.exe`; Node's listener | B2 |
| 10 | **Done.** There was no `dwrite.dll`, and Chromium removed its GDI text path. Now there is one, over the kernel's font engine (`win32/dwrite`), with Liberation Sans, Serif and Mono for Arial, Times New Roman and Courier New. | `win32/tests/w47` (`page1.exe`); the rig's `chrome-https` | B3 |
| 11 | `CreateDIBSection` ignores its section argument. Chromium's software compositor shares pixels between processes this way, so windows would stay blank. | `gdi32/dib.rs` | B4 |
| 12 | COM has no classes, and image pages aren't shared between processes, so each renderer has its own copy of what it touches of a 257 MB DLL | `kernel32/com.rs`, `nt/demand.rs` | B4, B5 |
| 13 | File locks, job objects, `SuspendThread` and thread contexts are stubs, some of which report success | `kernel32` | B5, B6 |
| 14 | `ntdll`'s stubs encode `mov r10, rcx` as `49 89 CA`; Windows uses `4C 8B D1`. Chromium's sandbox patches these stubs by matching their bytes. | Disassembled; the sandbox's check is from knowledge of its source, not yet seen failing | B6 |
| 15 | **Done.** `brave.exe` and `content_shell.exe` weren't in Security Mode's W^X exemptions (`chrome.exe` and `msedge.exe` were) | `security/mode.rs` | B1 |
| 16 | **Done.** `CommandLineToArgvW` wasn't found under the API set Chromium asks (`api-ms-win-downlevel-shell32`), which it takes for an empty command line: `--no-sandbox` and every other switch was dropped without a word. | `page1.exe` | B3 |
| 17 | **Done.** `NtQueryObject` knew only a handle's flags. Chrome's children check that the shared memory they're given is a `Section`, and ended themselves. | `page1.exe` | B3 |
| 18 | **Done.** Section handles had no access of their own, so one duplicated to read could still write. Chromium tests this before it trusts one. | `page1.exe` | B3 |
| 19 | **Done.** A file's access was kept by the open file, not by each handle, so one duplicated only to read said it could write, and could. Chrome ended itself over it when it shared a cache database, on the first real site. Each file and pipe handle goes by its own access now: for reading, writing, cutting short, renaming, deleting, mapping, and being passed on. | `page1.exe` | B3 |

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
| **B2: memory and IPC ✅** | Per-page commit state, frames on first touch, release that visits only committed pages. Completion ports in the kernel. Real pipe modes and transactions. Node's three failures, which needed pending socket I/O (#9). | A memory test matches Windows; Node's `fork` works; a parent and child exchange 10,000 messages | 1-2 weeks |
| **B3: a page, no window ✅** | `dwrite.dll` over the existing font engine: collections, matching, fallback, metrics, outlines, glyph bitmaps. `GetAdaptersAddresses`. The absent load-time imports, and security descriptors from text (SDDL). | Headless `--dump-dom` of a local file, then of an HTTPS site, then `--screenshot` with correct text | 1-2 weeks |
| **B4: a window** | #11, `UpdateLayeredWindow`, regions, `dwmapi`, `uxtheme`, `shlwapi`, raw input, the COM classes it asks for | `content_shell`, then Chrome, shows a page; mouse, keyboard and scrolling work | 1-2 weeks |
| **B5: daily use** | File locks, `ReplaceFileW`, sharing modes, folder watching, job objects, WASAPI sound, file dialogs, shared image pages. Then Edge and Brave. | The "working" list above, in all three; ten tabs for an hour | 2-3 weeks |
| **B6: sandbox** | #14, restricted and AppContainer tokens, integrity levels, separate desktops, thread contexts, mitigation policies | Chrome runs without `--no-sandbox`, and a renderer can't open the user's files | 2-4 weeks |
| **B7: after** | An Electron app; compositing on the GPU; installers (`setup.exe`); Firefox | Each on its own | not sized |

**Dates.** B0 to B4, the first browser window, add up to about 4 to 7 weeks at November's pace: **mid-January to early February 2027**. Through B6 it's about 8 to 14 weeks. A browser by Christmas Eve 2026 isn't realistic. **B0, plus a start on B1, is.**

**Electron** apps can be tried from B4, and don't need B5's Edge and Brave work. They add Node's side, which B2 covers.

## Risks

- **DirectWrite is as much as Chromium uses.** Text layout (`IDWriteTextLayout`) and the rest log their names and fail.
- **The filesystem isn't crash-safe,** and a browser profile is many small databases written all the time. A power cut could damage more than the profile. Do the journal (V1_CHECKLIST.md) before calling B5 finished.
- **Memory.** Up to 512 MB of kernel heap, 256 KiB of it per thread. A browser with ten tabs may have hundreds of threads. Measure in B4.
- **Chromium changes every few weeks.** Pin one build per stage and move forward between stages.
- **Emulation is slow** and trips Chromium's own timers: under QEMU without KVM, headless Chrome takes about two minutes to show a page, and with 2 CPUs its first network process can give up waiting (15 s) and be started again. Check on the test PC too.

## Measuring again

How far each target gets, and what stops it (`--list` names them, `--help` says the rest):

```bash
python3 tools/test_rig.py
```

It downloads the pinned builds the first time, about 720 MB. On 2026-12-22:

| Target | Result |
|---|---|
| `ptr1` | Passes, and so do B1's to B3's tests: `--run /tests/start1.exe`, `mem1.exe`, `ipc1.exe`; `page1` is a target |
| `node` | All 9 checks: `console.log`, JIT, wasm, files, timers, workers, 127.0.0.1, named pipes and `fork` |
| `content_shell` | Loads a page from a file and runs its script, in one process |
| `chrome` | `--headless --dump-dom` of a file: prints the page as its script left it, and exits with 0 |
| `chrome-https` | `--headless --screenshot` of a page over HTTPS, from a server the rig starts. The picture is checked: a box, ink where each line is, and where the sans, serif and monospaced lines end. (Run once by hand against a real site, https://pypi.org: drawn correctly. The build machine's gateway re-signs traffic, so its certificate was allowed by key) |

Both Chrome targets take 2 to 4 minutes; `--cpus 4` helps. Each logs what it goes without, among them: sandbox access lists on its profile folders and restricted tokens (B6), sound devices (B5), changes to the network and to the hosts file, the system proxy settings, and USB and touch devices.

The imports:

```bash
python3 tools/import_census.py chrome-win/chrome.dll
```

Builds are at `storage.googleapis.com/chromium-browser-snapshots/Win_x64/<revision>/` (`chrome-win.zip`, `content-shell.zip`). The census counts an export that only fails as provided and adds load-time and first-use imports together; the table above separates them.
