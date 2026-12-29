# VEILOS browsers: getting Chromium running

**Status:** B0 to B4 are done (2026-12-22): Chrome runs in a window, where typing, clicking, scrolling, menus, tabs, pointer lock, and moving, sizing and closing it work. It runs with its sandbox on (2026-12-25; B6, in part: see "The sandbox" for what isn't finished). The plan is from 2026-12-21, and the measurements are from that day, with an unmodified Windows build of Chromium (snapshot r1779442) on VEILOS `eb96a08` in QEMU (TCG).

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
| `chrome.exe` | Before B1, stopped at its first missing call, `RtlFormatCurrentUserKeyPath`. Since B3 it runs with its GPU, network and renderer processes, and `--headless` loads pages, runs their scripts, and prints or draws them. Since B4 it has its window. |
| `content_shell.exe` (Chromium's engine with a minimal window) | Before B1, ended itself in the sandbox set-up, which `--no-sandbox` doesn't avoid: `GetProcessWindowStation` answered 0. Since B3 it shows a page, in one process, and since B4 in a window that can be used. |

### Blockers found

| # | Problem | Evidence | Stage |
|---|---|---|---|
| 1 | **Done.** Any program could panic the kernel by passing a non-canonical pointer (`0xaaaa…`, Chromium's fill for uninitialised memory) to a system call, or ask for memory to be committed, freed or mapped at a kernel address. | Fixed and tested by `win32/tests/w57` (`ptr1.exe`). | B0 |
| 2 | **Done.** `PEB.LoaderLock` (+0x110) was null. `chrome_elf.dll` reads its owner to ask whether it's inside a `DllMain`, so it's a real lock now: held through startup, thread starts and `LoadLibrary`, and free when the program's entry runs. | Tested by `win32/tests/w45` (`start1.exe`) | B1 |
| 3 | **Done.** No window station or desktop objects. They're the kernel's now (`nt/winsta.rs`): `WinSta0` with `Default` and `Winlogon`, others by name, and a process and its threads each on one. Security set on them is kept and given back, and since B6 a sandbox is held to it. `SwitchDesktop` to another desktop fails. | `start1.exe` | B1 |
| 4 | **Done.** Commit state was kept per region, not per page: committing 8 KiB of a 16 MiB reservation made `VirtualQuery` call all of it committed, and decommitting one page leaked the rest at release. It's kept per page now (`nt/commit.rs`). | `win32/tests/w46` (`mem1.exe`) | B2 |
| 5 | **Done.** Releasing a region walked every page of it, so a 1 TiB V8 reservation would have taken over a minute at exit. It visits only the page tables that exist. | `mem1.exe` | B2 |
| 6 | **Done.** Committed memory got its frames at once: 256 MiB untouched took 465 ms and used 256 MiB. A page gets its frame when it's first touched. | `mem1.exe` | B2 |
| 7 | **Done.** Completion ports lived in `kernel32` with fixed tables and a thread for each blocked pipe read. They're kernel objects now, with requests that stay pending and can be cancelled (`nt/io.rs`). | `win32/tests/w46` (`ipc1.exe`) | B2 |
| 8 | **Done.** Named pipe modes were ignored, and `TransactNamedPipe` and `GetNamedPipeHandleState` failed. Pipes have message mode, quotas, transactions, instance limits and disconnection (`nt/pipe.rs`). | `ipc1.exe`; Node's `fork` | B2 |
| 9 | **Done early.** Overlapped `WSARecv` and `WSASend` finished at once or failed, and there was no `AcceptEx` or `ConnectEx`. They stay pending now (`nt/sockio.rs`). libuv can't listen without them, so this moved from B3 to B2. Still missing: completion routines, and `AcceptEx` with a first message. | `ipc1.exe`; Node's listener | B2 |
| 10 | **Done.** There was no `dwrite.dll`, and Chromium removed its GDI text path. Now there is one, over the kernel's font engine (`win32/dwrite`), with Liberation Sans, Serif and Mono for Arial, Times New Roman and Courier New. | `win32/tests/w47` (`page1.exe`); the rig's `chrome-https` | B3 |
| 11 | **Done.** `CreateDIBSection` ignored its section argument. Chromium's software compositor shares pixels between processes this way, so windows would have stayed blank. | `win32/tests/w48` (`view1.exe`) | B4 |
| 12 | Half done. Image pages are shared between processes now, until one is written to (`nt/demand.rs`). COM still has no classes; it names each that's asked for. Chrome goes without: sound devices, the network list, the firewall, virtual desktops, touch gestures and input methods. | The rig's logs, `[COM]` | B4, B5 |
| 13 | **Done.** File locks and sharing modes, `ReplaceFileW`, folder watching, job objects and priorities are real (`nt/locks.rs`, `watch.rs`, `job.rs`, `priority.rs`). Threads can be stopped, and their registers read and changed (`nt/suspend.rs`). | `file1.exe`, `job1.exe` (`win32/tests/w50`), `prio1.exe` (`w53`), `thread1.exe` (`w62`) | B5, B6 |
| 14 | **Done.** Chromium's sandbox patches system call stubs that it knows by their bytes. `ntdll`'s are Windows 10's now, byte for byte, and `NtCreateFile`, `NtOpenFile`, `NtQueryFullAttributesFile` and `NtSetInformationThread` are stubs too: `ntdll` used to do part of their work (pipes, the NUL device), which the kernel does now. | Seen: the broker read 32 bytes of the child's `NtCreateFile`, then ended the child (error 40). Now it patches them, and the child runs. `thread1.exe` checks 24 of them | B6 |
| 15 | **Done.** `brave.exe` and `content_shell.exe` weren't in Security Mode's W^X exemptions (`chrome.exe` and `msedge.exe` were) | `security/mode.rs` | B1 |
| 16 | **Done.** `CommandLineToArgvW` wasn't found under the API set Chromium asks (`api-ms-win-downlevel-shell32`), which it takes for an empty command line: `--no-sandbox` and every other switch was dropped without a word. | `page1.exe` | B3 |
| 17 | **Done.** `NtQueryObject` knew only a handle's flags. Chrome's children check that the shared memory they're given is a `Section`, and ended themselves. | `page1.exe` | B3 |
| 18 | **Done.** Section handles had no access of their own, so one duplicated to read could still write. Chromium tests this before it trusts one. | `page1.exe` | B3 |
| 19 | **Done.** A file's access was kept by the open file, not by each handle, so one duplicated only to read said it could write, and could. Chrome ended itself over it when it shared a cache database, on the first real site. Each file and pipe handle goes by its own access now: for reading, writing, cutting short, renaming, deleting, mapping, and being passed on. | `page1.exe` | B3 |
| 20 | **Done.** Views of one file didn't see each other's writes, or a handle's. SQLite and LevelDB count on it. | `view1.exe` | B4 |
| 21 | **Done.** Starting Chrome made about 20,000 disk reads of a sector or two: the relocations of `chrome.dll` were looked up again for each page, and the FAT was walked a sector at a time. Its network process gave up waiting for the browser after 15 seconds, sometimes for ever. The relocation table is kept with the image, and a long file's FAT chain is read ahead. | A page shows 17 to 22 s after Chrome starts in QEMU, and no process gave up in 6 runs | B4 |
| 22 | **Done.** `DefWindowProc` acted on a caption button's release, which a program that draws its own frame also acts on: one click maximized Chrome and restored it. It follows the button from the press now, and the program doesn't see the release. | `win32/tests/w49` (`window1.exe`) | B4 |
| 23 | **Done.** A window that was minimized while maximized came back at its normal size, `GetWindowPlacement` gave a maximized window's own place wrong, and `SW_RESTORE` did nothing to a maximized window. | `window1.exe` | B4 |
| 24 | **Done.** A drag ended short of where the button was let go if the last move and the release came together, and never ended if the window manager was busy at that moment. | The rig's `chrome-window`, under load | B4 |
| 25 | **Done.** `SetCursor`, `SetCursorPos` and `ClipCursor` reported success and did nothing, and `WM_SETCURSOR` was never sent. | `window1.exe`; pointer lock in the rig | B4 |
| 26 | **Done.** A thread waiting for a message looked again at every timer tick, and `MsgWaitForMultipleObjectsEx` (Chrome's main loop) woke every 5 ms: an idle Chrome kept more than a CPU busy, nearly all of it in the kernel. Both sleep now until there's something, and so do waits on timers. | Idle in QEMU: from 1.28 CPUs to 0.38, for all of VEILOS | B4 |
| 27 | **Done.** Looking for free pages side by side (each thread's stack, disk buffers) went through memory a page at a time from the bottom, with every other CPU waiting for it. With much memory in use it took more than one CPU, and Chrome's processes gave up waiting for each other. It goes 64 pages at a time. | The window showed after 17 to 18 s, now 8 to 10 | B4 |
| 28 | **Done.** `connect` on a non-blocking socket returned 0 when the connection was made within the call: always on 127.0.0.1, now and then elsewhere. Winsock never does, and Chrome ended its network process over it. | `wsev1.exe` (`win32/tests/w55`); the rig's `chrome-local` | B5 |
| 29 | **Done.** A socket's network events went by its handle, so a new socket with the handle of a closed one could be told the old one's news, and a refused connection could go unreported. | `wsev1.exe` | B5 |
| 30 | **Done.** Time-critical threads spinning for a lock took turns above the thread that held it, for ever: three CPUs busy and nothing done. Locks give up the CPU, and a thread that has waited a second runs whatever its level (`sched/kthread.rs`). | 14 threads of mixed priority sharing one lock: from 1,270 rounds, then none, to over 34,000 | B5 |
| 31 | **Done.** Messages didn't reach other programs' windows, so a second Chrome opened a second time on the same profile. It hands its page to the one running, and ends (`nt/sent.rs`). | `msg1.exe` (`win32/tests/w56`); the rig's `chrome-daily` | B5 |
| 32 | **Done.** Sound had gaps of 3 to 5 ms: a late mix took more than the program had ready. | `sound1.exe` (`win32/tests/w51`); the rig records what's played | B5 |
| 33 | **Not ours: the crash is QEMU's, and the wrong address Chromium's own (2026-12-25).** With ten busy tabs being opened, a renderer read a page of its JavaScript heap that wasn't there, as the ninth opened, and Chrome ended after it. Four failed runs so far, not alike: that one; one tab that stopped while nine went on; one whose page never finished loading (explained since: on a busy machine Chrome's network process gave up after 15 seconds without an answer, and the page wasn't asked for again; the rig allows 120 now); and one where Chrome's own toolbar page found a constant of its script undefined, which a correct engine can't. So an object that was in use was lost or overwritten, but the cause isn't known. The rig's build now says so (`[CHECK]` in the log) if a freed page is written to, a page of a DLL that programs share changes, or a thread gives up its CPU in another program's memory. The ten runs since, nine of 3 minutes and one of an hour, passed and it said nothing, which doesn't show it's gone: nothing that could have caused it was changed. #34 loses memory in just this way, but in three runs of Chrome since, no fault came that would have set it off, so it may not be the cause. On 2026-12-24 a tab stopped again, and this time it's known where: the rig's server had sent the whole answer to its request, and the page never heard. The two faults of #36 could do that, but neither has been seen to. On 2026-12-25 two crashing machines' whole memory was saved. In both, V8 had moved an object and put its new address in its compiled code, in an instruction that lies on two pages with the address on the second, and the CPU had used the old address. QEMU's emulation (TCG) 8.1 to 8.2.5, 9.0.0 and 9.0.1 doesn't notice a change to the second page of such an instruction (fixed upstream by `3b279f73fa`); a boot sector with no OS shows it. A page that compacts the heap all the time crashed in about one run of three on 8.2.2, and in none of twelve on 11.2.0. Real PCs and KVM don't have it. The rig warns when its QEMU does. The first failure and the undefined constant fit it, but weren't themselves traced to it. Tabs opened by hand that kept their New Tab page, about 1 in 15 on 8.2.2, go with it: Chromium's toolbar is a page of its own, and in five of the six in our logs its renderer or its script failed as the address was typed (the sixth has nothing in its log). On 11.2.0 none did in some 170 tabs. Three there opened another address: `#40` typed, `#4` opened, which had been visited. That's Chromium's: when Enter comes while it's behind with the typing, it may open an address from its history that begins alike. Chromium for Linux does it too, held up as it's typed to (9 of 360; "75" opened "71"). The rig now waits for the address bar to come to rest before Enter. | The rig's `chrome-tabs` | B5 |
| 34 | **Done.** A fault in a program that was copying backwards (`std`, as `memmove` does when the two overlap) left the CPU's direction flag set in the kernel, which then zeroed the new page backwards: the page of memory before it was wiped, whoever's it was, and the new one wasn't zeros. The flag is cleared on the way in now (`nt/exception.rs`), and for a program's own exception handlers. | `mem1.exe`: 255 of 256 pages were wiped, now none. Found by OpenGL's `gl5.exe`, which crashed each time | B5 |
| 35 | **Done.** A locked pointer lost movement: a move told where the pointer was at the desktop's last poll; what came between that and the program's `SetCursorPos` was dropped; a pointer put back and moved as far again was where the desktop last saw it, so no move was sent; Chrome asks where the pointer is after most moves, and what came between the move and that was dropped when it put the pointer back; the last report could wait for the next one; and in the outer 7 pixels of a window that the pointer is kept in, the desktop's resize border took the moves. | The rig's `lock1` (`win32/tests/w49`), and `chrome-window`, which failed 8 times of 12 | B5 |
| 36 | **Done.** `WSAEnumNetworkEvents` could wipe out the news of data that came as it was called, and `RegisterWaitForSingleObject` said it had worked when its thread couldn't be made. Chrome waits for the network with both. | Read in the code; `wsev1.exe` goes through the first at speed but never hit it | B5 |
| 37 | **Done.** `CreateRestrictedToken` failed for the tokens Chromium's sandbox makes, and tokens said the same of every program. | The rig's `chrome-sandbox`: "GPU process launch failed: error_code=49"; `token1.exe` (`win32/tests/w68`) | B6 |
| 38 | **Done.** A job couldn't limit what each process commits, or what it does on the screen. | `chrome-sandbox`, error 47; `job1.exe` | B6 |
| 39 | **Done.** A program couldn't list its own handles, and `SetProcessMitigationPolicy` said yes and did nothing. | `chrome-sandbox`: its children ended with 7010, then 7011; `policy1.exe` (`win32/tests/w63`) | B6 |
| 40 | **Done.** `SetDefaultDllDirectories` couldn't leave out the program's own folder, and `LoadLibraryEx`'s flags for where to look were ignored. Both hold now. | `chrome-sandbox`: 7011; `policy1.exe` | B6 |
| 41 | **Done.** No sections of images (`SEC_IMAGE`), which is how Chrome's browser lets its renderers have `chrome.dll` and nothing else that isn't Windows'. `NtQueryObject` didn't give an object's name either. | `chrome-sandbox`: every renderer's start failed, without a word; `policy1.exe`, `page1.exe` | B6 |
| 42 | **Done.** Any program could stop the whole system: an odd address given to a system call, or `WriteFile(h, NULL, 0)`, hit a check of Rust's own in the kernel, which panicked. For a day the kernel was built without those checks. What programs point to is read and written byte-aligned now (`arch/usercopy.rs`), nothing is made of an empty buffer's address, and the checks are on again for the whole kernel. And `OpenProcess` for process 0 gave the kernel's own. | Seen as Chrome's sandbox handed over an odd address; `ptr1.exe`; `old1.exe` (`win32/tests/w69`) asks every query call of `ntdll`'s with odd addresses | B6 |
| 43 | **Done.** `WriteProcessMemory` wrote to a DLL's page that every program shares, so one that patched its own `ntdll` patched everybody's; and it wrote to shared memory that a program was only given to read, a sandboxed one too. The page is copied first now, and memory to read refuses. | The rig's `chrome-daily`: on its second start with a profile Chrome patches `ntdll` in itself, and every Chrome crashed at once. `view1.exe` (`win32/tests/w48`) | B6 |
| 44 | **Done.** Each `LoadLibrary` put back the protection of every DLL's pages, not only the new one's, so what a program had made of its own with `VirtualProtect` was undone. | `chrome-daily`: Chrome's copy of a system call wasn't code any more once `advapi32.dll` had come in. `policy1.exe` | B6 |
| 45 | **Done.** With its sandbox on, Chrome's window took the mouse and keyboard but stayed white: its GPU process, of low integrity by then, was refused every question about a window, since the user's desktop counted as medium. It's for low programs too now, as on Windows; what's typed into other programs' windows is kept from them. | The rig's `chrome-sandbox-window`; `desk1.exe` (`win32/tests/w65`, a target too, as the rig presses the keys) | B6 |
| 46 | **Done.** Making a window that isn't shown took the keyboard away from the one in front. `OpenClipboard` worked for a program that may not have the clipboard, which then filled a copy of its own. | `desk1.exe` | B6 |
| 47 | **Fixed; not yet seen to stop the crash where it happened.** There was no Text Services Framework, so Chrome never let go of a text field that was gone (`InputMethodWinTSF::DetachTextInputClient` does nothing without it), and a key typed in a new tab could go through freed memory: the browser process crashed at `chrome.dll+0xf2f3b7c`, twice in logs, while tabs were being opened. `msctf.dll` is there now (`win32/msctf`), as on a PC with only keyboard layouts; there are no input methods yet. | `tsf1.exe` (`win32/tests/w61`, the rig's `tsf1`); Chrome sets it up and asks for nothing it lacks | B5 |
| 48 | **Done.** No AppContainers: making a token for one failed, so Chrome ran its network process with no sandbox. | The rig's `chrome-sandbox`: "Network service crashed"; `box1.exe` (`win32/tests/w66`) | B6 |
| 49 | **Done.** An access list couldn't be set on a file, and `NtSetSecurityObject` said it had been. | `chrome-sandbox`: "Failed to grant sandbox access"; `acl1.exe` (`win32/tests/w67`) | B6 |
| 50 | **Done.** A token had no access list of its own: a process could always open its own token, and Chrome, which adds the container to the list, gave up. | `chrome-sandbox`: the network process was never started; `token1.exe` | B6 |
| 51 | **Done.** Any program outside a sandbox could read and write the kernel's memory: the system calls from before the real DLLs were still there by number, and one was `memcpy` with no look at its addresses. Others took memory that never came back, or stopped the kernel with a large number. They're gone (row 54). | Found while doing 42; `old1.exe` read the kernel's interrupt table with calls 0x9302, 0x9303, 0x1167 and 0x1165 | B6 |
| 52 | **Fixed.** A key's character was queued with its key-down, so a program that asks for characters alone could take those of keys whose key-downs it hadn't reached; on Windows a character is made as its key-down is translated. With eight keys waiting, the first got all eight characters and the rest none. Now a character isn't found while a key-down before it waits. | `keys1.exe` (`win32/tests/w70`, the rig's `keys1`) | B5 |
| 53 | **Done.** Any program, a sandboxed one too, could change the code of the DLLs every program shares, by having a system call write its answer there. The CPU's protection against that (CR0.WP) was on for the first CPU alone, and programs run on the others; and the calls only checked that an address was the program's, not that it may write there. It's on for every CPU now, and a call given memory to only read answers `STATUS_ACCESS_VIOLATION`. `GetProcAddress` of a function only the kernel has relied on the hole, and stopped a program on the first CPU for good. | `old1.exe` never ended with `--cpus 1`; `only1.exe` (`win32/tests/w71`): 12 calls of 12 wrote over `ntdll`, and the next program had the changed one | B6 |
| 54 | **Done.** The kernel stood in for 26 functions no DLL exported, and most said they had worked and did nothing. Those Windows has are real now: temporary file names, pools with a limit on their threads, a file's I/O called back on a pool, key names, where the pointer is kept, touch windows, `CloseWindow` and `OpenIcon`. `DebugBreakProcess`, `ArrangeIconicWindows` and `UiaLookupId` say they can't. Ten names weren't Windows' own (`gdi32!GetDC`) and are gone, as are the kernel's stand-ins, their system calls, its first window manager, and the anti-cheat module, whose only way in was one of those calls. | `left1.exe` (`win32/tests/w72`), `old1.exe` | B6 |
| 55 | **Done.** A container with the capability for what's near reached every program's port on this machine, and a server in a container was there for programs outside it. Now sockets on this machine meet only if the programs that made them are in no container, or in the same one, as on Windows; nor does a container reach this machine by its address on the network. Chrome's network process gets its sockets for `localhost` from the browser process, so `WSADuplicateSocket` is real; it wasn't, and Chrome went on with a socket of its own. A sandboxed program could also start a native app, whose network calls go by its manifest alone: it can't now. | Written down as a gap since 48; `box1.exe`, `chrome-sandbox-local` | B6 |
| 56 | **Done; Chromium's fault, which VEILOS made likely.** A program's new thread waited like any other that's outranked, so on a busy machine it first ran 300 ms later, after its creator's next turn. The second of two Chromes once called address 0 for it: builds without Google's name on them replace their import of `DuplicateHandle` (`InitBrokerServices`), and only then store the address of the real one (`chrome.dll+0x14ecbbb0`), which a thread that gets there in between calls. The first thread `chrome.dll` starts makes that call, a few milliseconds of work before the main thread does this. Held back on Windows until then, it crashes there with the same stack. Now a new thread that has waited a slice goes ahead of ordinary threads, until it has run for 30 ms (`STARTING_LEVEL`, `sched/kthread.rs`). Before this, `chrome-daily` crashed that way in one of four runs that logged it (2026-12-28), and the thread hadn't run when the import was replaced in 16 of 52 starts of a second Chrome or a later one; now in 1 of 38, so Chromium can still lose this race, but rarely. | `chrome-daily`, once; `begin1.exe` (`win32/tests/w77`) | B5 |
| 57 | **Done.** Sound broke off for about 90 ms while a program made a file longer: a FAT file's new part is written with zeros, all in one system call, and a thread in one keeps its CPU. Chrome does that soon after it starts (`NtCreateSection` of a file, about 94 ms), so a page's sound had a gap if it was playing then, for longer on a busy machine. Files now grow in steps of 128 KiB, with a turn for others in between (`SharedFile::set_len`), and the zeros go 64 KiB at a time. Beside it, Chrome's network process took about a tenth of the CPU looking at its sockets, moving the whole network stack for each one every millisecond: that is once a millisecond now (`poll_to_look`). | `chrome-daily` ("quarter seconds of 440 and 1000 Hz: [0, 3]"): 2 of 8 plays had a gap, now 0 of 8; `turns1.exe` (`win32/tests/w78`): a time-critical thread had no turn for 2.2 s, now 9 ms | B5 |
| 58 | **Done.** File dialogs opened slowly, up to 6 to 7.5 s on a busy machine. Chromium starts a process for each, and there threads that wait for a lock (the loader's, say) spun with `NtYieldExecution`. Two of them above the lock's holder passed the CPU round between themselves thousands of times a second, and the holder waited behind both until it counted as starved. A thread that yields now comes after every other for 1 ms (`give_way`). Condition variables were looked at every millisecond by each thread that waited; now they sleep until they're woken. The rest is Chromium's own start, so the rig waits for the dialog's window, not for 5 s. | `chrome-daily` stuck after `sound`; dialogs took 1.3 to 5.9 s, now 1.0 to 2.2 s; `turns1.exe`: a lock's holder took 33 times as long as alone, now 1.2 | B5 |
| 59 | **Done; more of 56.** Chrome could still lose that race often: with a second Chrome beside a running one, its first thread hadn't run when the import was replaced in 9 of 15 starts, on the kernel with 56's change too, and one `chrome-daily` crashed. The main thread gets there 9 to 15 ms after it makes the thread, but the thread had to wait a slice (10 ms) to be favoured, and before that to be made: it went into a queue that a CPU's own loop empties, and on a busy CPU that loop waits for its turn, up to 30 ms. Now a new thread is on its CPU's list at once (`start_thread`, `nt/process.rs`) and is favoured from the next tick (`STARTING_WAIT_MS`). It makes its call at least 12 ms before the import is replaced: 0 of 30 starts lost. | `chrome-daily`, once (null call, `chrome.dll+0x9eec532`); 14 starts beside a running one, counted in the kernel | B5 |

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
| **B4: a window ✅** | #11, #20 to #25, shared image pages. `UpdateLayeredWindow`, regions, frames that programs draw themselves, and which window takes the mouse. Drawing in another process's window. Pointer shapes, pointer lock, raw input, `ToUnicodeEx`. None of the COM classes Chrome asks for turned out to be needed. | `content_shell`, then Chrome, shows a page; mouse, keyboard and scrolling work | 1-2 weeks |
| **B5: daily use** (**done, 2026-12-25**, in the test rig: all three browsers do the "working" list, and had an hour with ten tabs) | File locks, `ReplaceFileW`, sharing modes, folder watching, job objects, WASAPI sound, file dialogs, #28 to #32. Then Edge and Brave. | The "working" list above, in all three; ten tabs for an hour | 2-3 weeks |
| **B6: sandbox** | #14, restricted and AppContainer tokens, integrity levels, separate desktops, thread contexts, mitigation policies | Chrome runs without `--no-sandbox`, and a renderer can't open the user's files | 2-4 weeks |
| **B7: after** | An Electron app; compositing on the GPU; installers (`setup.exe`); Firefox | Each on its own | not sized |

**Dates.** B0 to B4, the first browser window, add up to about 4 to 7 weeks at November's pace: **mid-January to early February 2027**. Through B6 it's about 8 to 14 weeks. A browser by Christmas Eve 2026 isn't realistic. **B0, plus a start on B1, is.**

**Electron** apps can be tried from B4, and don't need B5's Edge and Brave work. They add Node's side, which B2 covers.

## Edge and Brave

- **`chrome_elf.dll` is in a folder named after the version.** Only the program's manifest says so (a private side-by-side assembly), and `exec/sxs.rs` finds it. Chrome as its installer leaves it is the same.
- **What they ask for beyond Chromium** is mostly refused by name. What was needed: `rpcrt4.dll`'s UUIDs, `WindowFromDC`, and strings of the Windows Runtime laid out as Windows does, since C++/WinRT builds and reads them itself (`win32/tests/w60`, `edge1.exe`).
- **Neither draws with the GPU.** Their GPU process gives up (ANGLE wants DXGI 1.2 to present to another process's window) and they draw in software, as Google's build does ("Google's own build", below). The rig used to tell them not to try software 3D, which hid the loop described there; it doesn't any more.

## Google's own build

Chrome for Testing 154.0.8037.57, unpacked into `C:\Program Files\Chrome`, runs with its sandbox on and the graphics it picks for itself (2026-12-26). The rig's `google-window` does all of `chrome-window` in it, on a page over HTTPS; https://example.com was loaded by hand, its certificate checked as usual.

- **What stopped it:** `dxil.dll`, which the snapshots don't have, is loaded by the graphics process, and wanted `CoGetMalloc`, `_invoke_watson` and `_wsopen_dispatch`. Each graphics process ended with 0xC0000139, until Chrome said "GPU process isn't usable. Goodbye." `dxcompiler.dll` beside it wants `VarBstrCat`. `win32/tests/w74` (`chrome1.exe`) tests them.
- **The graphics process was started again and again** (20 to 30 times on two CPUs, up to 74), with the window blank meanwhile, and `google-window` gave up in two of three runs in review. That was VEILOS's fault:
  - Why it ends: ANGLE wants DXGI 1.2 (`IDXGIDevice2`) to draw in another process's window, and `d3d11.dll` hasn't got it. So it can't start, tells the browser (`DidFailInitialize`) and ends with exit code 0.
  - What makes Chrome go on to the next way of drawing (the GPU, then software 3D, then plain software) is that message alone. Code 0 isn't a crash, so nothing counts it. If the browser's main thread hears of the end first, it drops the message and starts the same thing again.
  - Why it heard of the end first: as a process it started connects, Chromium's main thread calls `UnregisterWaitEx`. Ours waited until the wait's own thread had ended, 100 to 850 ms on a busy machine, and by then the graphics process was gone. Windows waits for a running callback at most, and so do we now (`kernel32/src/wait.rs`; `wait1.exe`, `win32/tests/w76`, which says the same on Windows).
  - Now graphics processes start 4 or 5 times: one that only looks at what there is, one for each of the three ways, and now and then one more, since Chromium can still lose the message by itself. The rest of the 12 to 14 processes that end with 0 in a run of `google-window` are renderers and services, most of them as it's closed.
- **`LoadLibrary(...\\chrome.dll) failed: 0xc0000428` in the log is no fault either.** A renderer may load only the system's DLLs by itself. `kernel32` then makes an image section of the file, which Chrome's sandbox has the browser process do for it, and loads from that: `LoadLibrary chrome.dll: 7 module(s) loaded` follows.
- Its headless `--screenshot` never finishes, on Windows either.

## The sandbox

What stands (B6, begun 2026-12-24), each part tested by trying to get past it from inside:

| Part | What it does | Where |
|---|---|---|
| **Tokens** | Restricted tokens (SIDs that only deny, restricting SIDs), integrity levels, impersonation, and `AccessCheck`, decided as Windows does. A process with a reduced token is *confined*: files, the registry, named objects, processes, threads, pipes, sockets, the screen and the clipboard are checked against an access list, and only system calls that have been gone through are open to it. The rest are refused, VEILOS's older and native ones included | `security/token.rs`; `token1.exe` |
| **AppContainers** | A program in one reaches what an access list opens to its container, to one of its capabilities or to every container, *and* to the user: Windows' own folders, and what it was given. Its named objects are apart from the user's, and it has the network only by capability (the internet, what's near, or none). A "less privileged" one isn't counted among every container | `security/token.rs`, `kernel32/src/container.rs`; `box1.exe` |
| **Access lists on files** | A list or integrity label set on a file or folder is kept (`/etc/access.vdb`, twice, with a checksum), comes down to what's in it, moves with it, and holds every Windows program | `security/file_acl.rs`; `acl1.exe` |
| **Access lists on tokens** | Who may open a token goes by its own list, for a process's own too | `security/token.rs`; `token1.exe` |
| **Handles** | What a process's or thread's handle allows is what it was opened or duplicated for, for every program | `token::handle_rights` |
| **The user's desktop** | A program of low integrity has windows there and sees where others are. It can't change or close them, send them anything, draw in them (but in those of a program that started it), have the clipboard, or read the keys unless its own window is in front. An untrusted one has nothing of it | `nt/winsta.rs`, `nt/user.rs`; `desk1.exe` |
| **Jobs** | Memory for each process; other programs' windows, the clipboard, desktops | `nt/job.rs`; `job1.exe` |
| **Mitigation policies** | What a program gives up for good, or is started without: making code, closing handles that aren't there, windows and the screen, DLLs that aren't the system's, starting programs, DLLs that can't move, fonts of its own, going on with a damaged heap. A policy that isn't kept (control flow guard, shadow stacks, signatures from the Store and others) is refused | `security/mitigation.rs`; `policy1.exe` |
| **DLL folders** | Which folders DLLs come from, for the program or one call | `exec/modules.rs`; `policy1.exe` |
| **Stopped threads** | `SuspendThread`, `GetThreadContext`, `SetThreadContext`, `NtSuspendProcess` | `nt/suspend.rs`; `thread1.exe` |

Stricter than Windows, on purpose: a program of lower integrity can't end one of higher (there, `PROCESS_TERMINATE` counts as executing). An object with no access list at all, and the user's desktop, are closed to AppContainers.

What doesn't hold yet, or isn't there:

- Lists on files are for Windows programs. VEILOS's own (the terminal, the file manager, native apps) go by the account and `GRANT` as before. Neither shows the other's. A file's owner can't be set through Windows' calls, nor auditing; both say so.
- If both copies of the lists are damaged, they're set aside and the user is told; files then go by whose they are.
- Access lists given to named events, mutexes, semaphores and pipes as they're made are kept, but only confined processes are held to them. A job's and an existing object's aren't.
- A registry key's handle doesn't say what it's for, so a confined process is checked at each use, more strictly than on Windows.
- A container that connects to a port on this machine that isn't its own is refused at once (`WSAEACCES`); on Windows the attempt runs out of time. There's no exemption to ask for (`CheckNetIsolation LoopbackExempt`).
- Chrome's network process has its container only if containers may read Chrome's folder. An installer sees to that, and so does the rig (`ACCESS` in `test_rig.py`), as `icacls /grant "*S-1-15-2-2:(OI)(CI)(RX)"` would; `C:\Program Files` begins that way. Where Chrome is unpacked anywhere else, it logs "Sandbox cannot access executable", then "Network service crashed", and runs that process with no sandbox, as it does on Windows.
- What a program loads as it starts (its EXE's own imports) is its parent's choice: the signature policy counts from then on.
- A section of an image can be made, handed over and loaded from, but not mapped as a view.
- AVX's upper halves aren't in a thread's context (asking fails), nor hardware breakpoints.

**Where Chrome is without `--no-sandbox`** (the rig's `chrome-sandbox`, 2026-12-25): it loads a page, runs its script and prints it, and in its own window (`chrome-sandbox-window`) everything `chrome-window` checks works. Its renderers and its storage process run with reduced tokens, on a desktop of their own, in jobs, with their system calls patched and their policies on. `chrome-renderer` starts a program with a renderer's own token, and it can't read, change, look at or delete the user's files, list their folder, read Chrome's profile or the page's file, open the browser or another program, run one, write to the registry or open a socket. (It has the token and the limits on system calls, not the renderer's mitigation policies: `policy1.exe` tests those.) Its network process runs in an AppContainer with 9 capabilities, and gets a page over HTTPS from there (`chrome-sandbox-https`); all three targets fail if it isn't in one, or ends.

## Risks

- **DirectWrite is as much as Chromium uses.** Text layout (`IDWriteTextLayout`) and the rest log their names and fail.
- **A browser profile is many small databases written all the time.** The volume's journal (since 2026-12-23) keeps the filesystem whole through a power cut; whether Chrome's databases also come through one with a Chrome running hasn't been tried.
- **Memory.** Up to 512 MB of kernel heap, 256 KiB of it per thread. A browser with ten tabs may have hundreds of threads. Measured in B4: with one page open (12 processes), the whole system uses 970 MB of 4 GB, and each further tab with a small page adds about 20 MB. Ten tabs of real sites are B5's test.
- **Chromium changes every few weeks.** Pin one build per stage and move forward between stages.
- **Emulation is slow** and trips Chromium's own timers: a process that isn't answered in 15 seconds ends itself and is started again. That was common under QEMU without KVM until #21 and #27; it hasn't been seen since, with 2 CPUs and another machine running beside it. Check on the test PC too.

## Measuring again

How far each target gets, and what stops it (`--list` names them, `--help` says the rest):

```bash
python3 tools/test_rig.py
```

It downloads the pinned builds the first time, about 1.3 GB. On 2026-12-22:

| Target | Result |
|---|---|
| `ptr1` | Passes, and so do B1's to B3's tests: `--run /tests/start1.exe`, `mem1.exe`, `ipc1.exe`, and B4's, `view1.exe` and `window1.exe`; `page1` is a target |
| `node` | All 9 checks: `console.log`, JIT, wasm, files, timers, workers, 127.0.0.1, named pipes and `fork` |
| `content_shell` | Loads a page from a file and runs its script, in one process |
| `content_shell-window` | The same in its window. The rig uses a mouse and keyboard as a person would, and the page says what reached it: typing, Enter, hovering, a click at the exact pixel, a link, the wheel, Page Down and Home, the pointer's shapes, and pointer lock, plain and with raw input. Closed by its button |
| `lock1`, `tsf1` | A locked pointer that loses no movement (#35), and the text framework with keys typed through it (#47) |
| `keys1` | Each key's character comes with it, though the program looks late (#52) |
| `chrome-window` | All of that in Chrome's own window, then a context menu, sizing by the corner, moving by the tab strip, maximizing and restoring, minimizing and back from the taskbar, and closing, each checked to the pixel |
| `chrome-daily` | (2026-12-23) Plays a tone and a sound file, which are checked in what the sound card got; opens and saves a file through the dialogs; downloads one; a second Chrome hands over its page; a second tab; closed and started again, with its cookie, local storage and database intact. (2026-12-28) 10 times of 10 in two VMs side by side, since 57 to 59 |
| `chrome-tabs` | (2026-12-23) Ten tabs that draw, download, check and store, for `--minutes`. On QEMU 8.1 to 8.2.5, 9.0.0 and 9.0.1 it fails now and then, by their fault: see #33. On 11.2.0, `chrome-tabs`, `edge-tabs` and `brave-tabs` passed together, with the other browser targets (2026-12-25). An hour passed too: 3,285 rounds of work, at least 325 in each tab (2026-12-24) |
| `chrome-sandbox` | (2026-12-25) `chrome` without `--no-sandbox`: the same, from sandboxed renderers. See "The sandbox" for what isn't yet |
| `chrome-sandbox-window` | (2026-12-25) `chrome-window` with the sandbox: all of it |
| `desk1` | (2026-12-25) What a low program may do on the user's desktop: passes |
| `chrome-sandbox-https` | (2026-12-25) `chrome-https` with the sandbox: the network process fetches the page from its AppContainer |
| `google-window` | (2026-12-26) `chrome-sandbox-window` in Google's own build, over HTTPS and without `--disable-gpu`: all of it. It isn't downloaded: `--from google=DIR` |
| `wait1` | (2026-12-26) `UnregisterWaitEx` waits for a running callback and never for its thread (`win32/tests/w76`): passes, on Windows too |
| `begin1` | (2026-12-26) A new thread first runs within 150 ms while threads above it keep every CPU busy, and is outranked like any other after that (`win32/tests/w77`): passes |
| `turns1` | (2026-12-28) A lock's holder has its turns though those that wait for it are more urgent, condition variables lose no wake, and a time-critical thread goes on while a file grows (`win32/tests/w78`): passes |
| `chrome-sandbox-local` | (2026-12-26) `chrome-local` with the sandbox: the network process gets the page by a socket the browser process made for it |
| `chrome-renderer` | (2026-12-25) What a renderer's token can reach of the user's: nothing. See "The sandbox" |
| `chrome-local` | (2026-12-23) `--headless` load of a page from 127.0.0.1 |
| `edge`, `edge-https`, `edge-window`, `edge-daily`, `edge-tabs` | (2026-12-24, Edge 159.0.4402.78) The same checks in Edge, all passed, and `edge-local` since; ten tabs for 3 minutes, and on 2026-12-25 for an hour: 3,328 rounds of work, at least 330 in each tab. Its installer is taken apart by `tools/rig_unpack.py` |
| `brave`, `brave-https`, `brave-window`, `brave-daily`, `brave-tabs` | (2026-12-24, Brave 1.101.68) The same in Brave, all passed; ten tabs for 3 minutes, and on 2026-12-25 for an hour: 3,302 rounds of work, at least 326 in each tab, never more than about 15 seconds between two of a tab's. Brave never carries out `--dump-dom` or `--screenshot` (nor on Linux), has no `showSaveFilePicker`, asks where each download goes, and asks before it closes several tabs: the rig allows for each |
| `chrome` | `--headless --dump-dom` of a file: prints the page as its script left it, and exits with 0 |
| `chrome-https` | `--headless --screenshot` of a page over HTTPS, from a server the rig starts. The picture is checked: a box, ink where each line is, and where the sans, serif and monospaced lines end. (Run once by hand against a real site, https://pypi.org: drawn correctly. The build machine's gateway re-signs traffic, so its certificate was allowed by key) |

The Chrome targets take 1 to 4 minutes each; `--cpus 4` helps. Each logs what it goes without, among them: sound devices (B5), changes to the network and to the hosts file, the system proxy settings, and USB and touch devices.

What a program's window still can't do, each failing and saying so: hot keys for the whole system (`RegisterHotKey`), input made up by a program (`SendInput`, which could press VEILOS's own buttons), touch and pens, a glass frame part of the way into a window, `RIDEV_NOLEGACY`, and hiding a window from screenshots. Only the program in front may move or hold the pointer.

The imports:

```bash
python3 tools/import_census.py chrome-win/chrome.dll
```

Builds are at `storage.googleapis.com/chromium-browser-snapshots/Win_x64/<revision>/` (`chrome-win.zip`, `content-shell.zip`). The census counts an export that only fails as provided and adds load-time and first-use imports together; the table above separates them.
