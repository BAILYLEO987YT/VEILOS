# Writing native VEILOS apps

A native app is a program written for VEILOS itself, in C (or C++) or in
Rust. It is an x86-64 PE file that imports only `veil.dll`, carries a
manifest saying what it may do, and is shipped as a signed package (`.vpk`)
that a user installs for themselves. This guide takes you from nothing to
an installed app. The design behind it all, with the reasons, is in
[NATIVE_ABI_DESIGN.md](../NATIVE_ABI_DESIGN.md).

What is in this folder:

| Path | What it is |
|---|---|
| [`templates/c`](templates/c), [`templates/rust`](templates/rust) | The same small app in each language, ready to copy: a window from a VSH script, a counter kept in a file, a build script that makes the package |
| [`new_app.sh`](new_app.sh) | Copies a template to a new folder with your app's ID and name |
| [`build_veilpack.sh`](build_veilpack.sh) | Builds `veilpack`, the packaging tool, once |
| [`build_env.sh`](build_env.sh) | What the build scripts in `tests` and `examples` share: finding LLVM and veilpack, and Git Bash's path rules |
| [`include/veil.h`](include/veil.h) | The C interface: every call, struct and constant, each documented |
| [`lib/veil.lib`](lib/veil.lib), [`lib/veil.def`](lib/veil.def) | The import library C programs link with |
| [`veil`](veil) | The Rust crate: safe wrappers over every call, a heap, a panic handler, `veil::main!` |
| [`examples`](examples) | The smallest console apps (`hello-c`, `hello-rust`) |
| [`tests`](tests) | The apps VEILOS is tested with, one for each feature: the place to look for working code that uses threads, crews, the network, modes, vaults and the rest |

`veil.h`, `veil.def` and `veil.lib` are generated from `win32/veil_abi` by
`veilpack`; don't edit them by hand.

## 1. Tools

The build scripts are `sh` scripts. They run on Linux, and on Windows in
**Git Bash** (it comes with [Git for Windows](https://git-scm.com/download/win));
run every command in this guide from a Git Bash window there. You need:

- **For C apps, LLVM**: `clang` and `lld-link`. On Windows,
  `winget install LLVM.LLVM` or the installer from the
  [LLVM releases](https://github.com/llvm/llvm-project/releases). The
  C build script looks for them in the folder the `LLVM_BIN` environment
  variable names, then on your `PATH`, then in `C:\Program Files\LLVM\bin`,
  so the installer's "add to PATH" option is not needed.
- **For Rust apps, and for `veilpack`, Rust with
  [rustup](https://rustup.rs)**. Rust apps build on a nightly toolchain (the
  standard library's `core` and `alloc` are built from source); the Rust
  template's `rust-toolchain.toml` names the one VEILOS is tested with, and
  rustup installs it on first use. Rust apps are linked with `rust-lld`,
  which comes with Rust, so they don't need LLVM. On Windows, rustup's
  installer also asks for the Visual Studio C++ Build Tools: install them,
  since cargo links its build scripts (and `veilpack`) as ordinary Windows
  programs.
- **veilpack**, the VEILOS packaging tool. Build it once, in the VEILOS
  folder:

  ```bash
  sh sdk/build_veilpack.sh
  ```

  It runs cargo from a temporary folder outside the repository. Run inside
  it, cargo would read the repository's `.cargo/config.toml`, which builds
  for the kernel's bare-metal target, and fail with `can't find crate for
  core`. The build scripts find veilpack where this puts it
  (`tools/veilpack/target/release/`), or on your `PATH`, or wherever the
  `VEILPACK` environment variable says.

Builds are repeatable: the same sources and tools give the same bytes,
on any machine. The C scripts link with `-Brepro` (no link time in the
program), and the templates' `.cargo/config.toml` does the same for Rust,
leaves out the PDB (its contents name a temporary folder, so they change
on every build) and trims source paths, so panic messages say
`veil-0.1.0/src/...` rather than a path on your computer.

On Windows, keep the scripts' line endings as they are: a `.sh` file with
Windows (CRLF) line endings stops with errors such as `$'\r': command not
found`. The repository and each template carry a `.gitattributes` that keeps
`.sh` files LF when they are checked out with Git.

## 2. Your first app

```bash
sh sdk/new_app.sh c ~/src/notes org.example.notes "Notes"
sh ~/src/notes/build.sh
```

(`rust` in place of `c` for a Rust app.) The first build makes your
**developer key**, `~/.veilos/developer.key`, and says so; see §8 before you
publish anything. The build leaves:

- `build/app/`: the app's folder as it is installed (`notes.exe` and
  `ui.vsh`);
- `build/notes.vpk`: the signed package.

To get them onto VEILOS, the simplest way, on Windows, macOS or Linux, is
the released VEILOS (`VEILOS.zip` from the repository's releases, with
QEMU installed as its `README.txt` says). Its launch scripts make a folder
called `shared` next to them, which VEILOS sees, read-only, as `/mnt/d1p0`.
Copy the package there *before* starting VEILOS (the folder is read when
QEMU starts; keep it under 500 MB, or QEMU stops with "Directory does not
fit in FAT16"):

```bash
cp ~/src/notes/build/notes.vpk <VEILOS.zip folder>/shared/
```

then start VEILOS (`run-windows.bat`, or `sh run.sh`), sign in, and in the
terminal:

```
PKG INSTALL /mnt/d1p0/notes.vpk   install it for you
```

If you build VEILOS itself from the repository, `sh tools/run.sh` boots
QEMU with the repository's `storage/` folder as VEILOS's own disk, which
is writable, so you can also try a build in place without installing it:

```bash
mkdir -p <VEILOS>/storage/dev
cp -R ~/src/notes/build/app ~/src/notes/build/notes.vpk <VEILOS>/storage/dev/
```

```
RUN /dev/app/notes.exe            try the build in place, without installing
PKG INSTALL /dev/notes.vpk        or install it
```

(`RUN /mnt/d1p0/app/notes.exe` also starts a build in place, but that
disk is read-only, so whatever the app writes to its own folder fails: the
template counts, and says "Not saved" with the status each time.)

Installing puts the app in `/home/<you>/apps/org.example.notes/` and on the
Start menu. The template is a window with a number and three buttons; the
number is kept in `count.txt` in the app's folder, so it is still there the
next time.

## 3. How an app is put together

```
app.c or src/main.rs  ──compile, link──▶  program.exe (imports veil.dll)
veil.toml             ──veilpack pack──▶  program.exe + its manifest: a native app
ui.vsh, other files   ──veilpack package --key──▶  app.vpk (signed)
```

### The program

There is no C runtime and no Rust `std`. The entry point is `veil_start`,
which you don't write yourself:

- **C**: `#include "veil.h"`, write `int app_main(void)`, and put
  `VEIL_APP_MAIN(app_main)` in one source file. Compile for
  `x86_64-pc-windows-msvc` with `-ffreestanding -fno-stack-protector
  -fno-builtin`, and link with `/NODEFAULTLIB /ENTRY:veil_start
  /SUBSYSTEM:CONSOLE` and `veil.lib` (the template's `build.sh` has the
  commands). No `printf`, `malloc` or `string.h`: `veil_console_write`,
  `veil_mem_alloc` and a few helpers of your own instead.
- **Rust**: `#![no_std]`, `#![no_main]`, `extern crate alloc;`,
  `veil::main!(main);` and `fn main() -> i32`. `alloc` works (`String`,
  `Vec`, `Box`, `format!`), `veil::println!` prints, and a panic prints and
  ends the app. The template's `.cargo/config.toml` sets the target,
  `build-std` and the linker; `Cargo.toml` needs `panic = "abort"` and its
  own `[workspace]`.

What `main` returns is the app's exit code. Every call returns a
`VeilStatus`: 0 or more is success, less than 0 an error (§10); in Rust,
a `veil::Result`.

### The manifest: `veil.toml`

`veilpack pack` checks it and puts it into the program, where the kernel
reads it each time the app starts. Every key:

| Key | Meaning |
|---|---|
| `name` | The app's name, as users see it. Required |
| `id` | Its ID: reverse-domain, `a-z 0-9 . - _` only. Names its folder once installed and the user's window override, and the first install pins your key to it. Required; never change it for a published app |
| `version` | Any text, shown to users and in `PKG LIST` |
| `abi` | The oldest ABI version the app needs, `"major.minor"` (default: the newest veilpack knows). A kernel older than that refuses to start the app; every newer 1.x kernel runs it. 1.0: files, memory, console; 1.1: threads and crews; 1.2: windows and `console = false`; 1.3 mesh; 1.4 hardware placement; 1.5 modes; 1.6–1.13 the grants (the list is at the top of `win32/veil_abi/src/lib.rs`) |
| `abilities` | What the app may do in both modes (§4) |
| `[mode.security] grants`, `[mode.performance] grants` | What it may also do in that mode only (§5) |
| `placement` | `default`, `performance`, `efficiency` or `balanced`: which kind of CPU core it prefers. The user's `APP_PLACEMENT` setting beats it |
| `ui` | The VSH scripts that define its windows, relative to its folder (§6) |
| `console` | `false` for an app with no terminal window (needs `abi` 1.2). What it writes with `veil_console_write` then goes to the kernel log, which `DMESG` in the terminal shows |
| `dlls` | The app's own DLLs, from its folder |
| `endpoints` | The network endpoints it uses, for `perf.flows` and `sec.endpoints` (needs `abi` 1.10): `"tcp example.com:443"`, `"udp 10.0.0.0/8:any"`, `"any *.example.com:80"`, `"listen tcp 8080"`. A host is an IPv4 address, a network, a name, `*.name` or `*` |

An unknown key is an error, so a typo doesn't pass unnoticed.
`veilpack check app.exe` prints what a packed program's manifest says.

## 4. Abilities

An app may do only what its manifest declares. A call that needs an ability
it didn't declare fails with `VEIL_DENIED` and is written to the activity
log; `APPLOG <app>` in the terminal shows an app's history (`<app>` can be
the end of its ID, as in `APPLOG notes`). The list is fixed when the app
starts: it can give abilities up (`sec.drop`), never gain one.

| Ability | Lets the app |
|---|---|
| `files.read` | Open files to read, and `stat` them: **in its own folder too** |
| `files.write` | Write, create and empty files: in its own folder too |
| `net.connect` | Connect, send and look names up (`127.x.x.x` needs nothing) |
| `net.bind` | Listen for connections |
| `crew` | Pin threads to CPUs and run crews |
| `crew.all_cpus` | Use CPU 0 (the desktop's) too |
| `mesh` | Send mesh kernels to paired machines, and wake those asleep (`veil_mesh_prepare`) |
| `ui.script` | Open windows its `ui` scripts define |
| `ui.user_script` | Let the user restyle those windows with an override |
| `ui.notify` | Show notifications (`notify(title, text)` in its scripts) |
| `hw.inspect` | List the CPUs behind the logical one, with vendor and model |

`proc.start`, `ui.launch` and `ui.clipboard` are reserved: they are
accepted in a manifest but no call uses them yet.

Files: a relative path starts at the app's folder; a path starting with `/`
is anywhere on the disk, as far as the signed-in user's own permissions
allow. A file outside the app's folder is logged each time the app uses
it. A running program's own files (its exe and DLLs) can't be written to,
emptied or deleted while it runs, by anyone (`VEIL_BUSY`), so keep data in
other files.

## 5. Security and Performance Mode, and grants

Each app runs in Security Mode or Performance Mode: the system's mode when
it starts, unless the user picks one (`Open in Security/Performance Mode`
on its menu, `RUN SECURITY|PERFORMANCE <path>`). A **grant** is an ability
for one mode only; in the other the app doesn't have it, and when the mode
changes it is gone at once. `perf.*` grants exist only in
`[mode.performance]`.

```toml
[mode.security]
grants = ["sec.vault"]

[mode.performance]
grants = ["perf.writeback"]
```

| Grant | What it gives |
|---|---|
| `perf.writeback` | The app's files are written back by the cache instead of through; `veil_file_sync` when it needs a file on the disk |
| `perf.memory` | Memory brought in up front, and 2 MiB pages |
| `perf.cores`, `perf.slice` | CPUs reserved for its crew, and longer time slices there |
| `perf.rings` | Requests through rings shared with the kernel, one system call for many, or none |
| `perf.flows` | Its declared endpoints approved once, then no per-packet firewall checks |
| `sec.drop` | Give abilities up for good (`veil_ability_drop`) |
| `sec.cells` | Run part of itself as a separate process with fewer abilities |
| `sec.secret` | Memory no other program can read, kept out of logs and crash reports |
| `sec.seal` | Pages whose protection can't change again |
| `sec.vault` | An encrypted folder only this app, for this user, opens (`vault:name` paths) |
| `sec.endpoints` | The network reachable only at its declared endpoints |
| `sec.input` | Keys typed in its `secure` fields reach it alone |
| `sec.self_check` | Ask whether it is still the package it was installed from (§8) |

`perf.gpu` and `perf.prefetch` are reserved. When the user switches the
mode of a running app, the app is told first: a `VEIL_UI_EVENT_MODE` window
event or `veil_mode_next_event`, then `veil_mode_ready` once it is ready.
`sdk/tests/mode_test` shows how. NATIVE_ABI_DESIGN.md §10 describes each
grant in full.

## 6. Windows: `ui.vsh`

A native app doesn't draw its controls. Its window's content is a VSH
script, `ui.vsh` in the templates, run by the desktop; the program opens the
window, sets script variables, and reads events.

In the script:

```
var count: int = 0;                                   // the program sets it
var Count: element.label = { text: "{format(int, count)}", ... };
var Add:   element.button = { label: "+1", on_click: { emit("add", 1); } };
on_event start { var root: element_ref = add element.column(Root, position: (0, 0, 0));
                 add element.label(Count, parent: root); ... }
```

In the program (C, then Rust):

| | C | Rust |
|---|---|---|
| Open | `veil_ui_open(&spec, &win)` (`VeilWindowSpec`: size, width, height, title) | `Window::open(title, w, h)` |
| Set a variable | `veil_ui_set(win, "count", 5, &value)` | `win.set("count", Value::Int(n))` |
| Next event | `veil_ui_next_event(win, &ev, VEIL_WAIT_FOREVER)` | `win.next_event(None)` |
| Close | `veil_ui_close(win)` | drop the `Window` |

Events: a script's `emit(name, value)`; the close button (the app decides:
close the window, or not); a key; a script error; a reload; a canvas's size
and the pointer on it; a field's text. A property written like
`"{format(int, count)}"` updates by itself when the program sets `count`.

- The width and height are a request: with the desktop's window tiling on,
  a new window takes the size of the tile it goes in.
- `APPUI RELOAD <app>` in the terminal loads the scripts again while the
  app runs: edit `ui.vsh` in the app's folder and see the change at once.
- With `ui.user_script`, a user can restyle the window with
  `/home/<them>/apps/<app id>.vsh`, loaded after the app's own scripts (a
  `set APP_THEME = {...}` there changes only the keys it names).
- `element.canvas` is an area the program draws into with pixels
  (`veil_ui_canvas_present`); `element.field` is a text field, `secure`
  for passwords. `sdk/tests/ui_demo`, `shape_demo` and `input_test` use
  them. VSH itself is documented by example in the repository's
  `storage/SHELL.VSH` and `config.vsh`.

An app with `console = true` (the default) has a terminal window as well;
leave it out for a command-line tool, set `console = false` for a window
app.

## 7. Threads, crews, the network and the rest

Everything is in `veil.h` (each function has its documentation above it)
and in the crate's modules. In brief:

- **Threads**: `veil_thread_start`/`veil::thread::spawn`; `veil_wait` and
  `veil_wake` to sleep and wake (`veil::sync::Mutex` is built on them).
- **Crews**: one worker per CPU, for data-parallel work:
  `veil_crew_for_each`, `veil::crew::for_each` (needs `crew`).
  `sdk/tests/crew_bench`.
- **Network**: `veil_net_*` / `veil::net::Socket` (needs `net.connect` or
  `net.bind`). `sdk/tests/net_test`.
- **Mesh**: functions of the app sent to paired machines.
  `sdk/tests/mesh_test`.
- **Hardware placement**: `veil_hw_place`. `sdk/tests/hw_place`.
- **Newer calls on older kernels**: `veil_sys_version` gives the kernel's
  ABI, and `veil_sys_has(VEIL_CALL_...)` (`veil::sys::has(veil::abi::call::...)`)
  whether it has a call, so an app can use a newer call where it exists
  and still run where it doesn't.

A Windows program can use the same calls: link it with `veil.lib` too and
`veilpack pack --windows` it with a manifest. `sdk/tests/win_bridge`.

## 8. Packages, keys, installing and updating

```bash
veilpack keygen -o KEY                                   # once
veilpack package --key KEY build/app/notes.exe -o notes.vpk [--file SRC[=DEST]]... [--dir DIR[=DEST]]...
veilpack inspect notes.vpk                               # what's in it, and is it intact
```

`package` takes the program, the `ui` scripts and DLLs its manifest names
(from the program's folder), and any other files you list, hashes each, and
signs the lot with your key.

**Your key.** The first install of an app ID on a machine pins the key that
signed it to that ID, for that user. From then on, only a package signed by
the same key installs over it, even after the app is removed (until the
user runs `PKG FORGET <id>`). So:

- keep the key file secret (whoever has it can publish updates of your
  apps) and keep a copy (without it you can't publish updates);
- keep it out of your repository: the build scripts default to
  `~/.veilos/developer.key`, outside the project, and the templates'
  `.gitignore` leaves out `*.key` too; `VEIL_KEY` points them at another;
- `veilpack keygen` never overwrites a key file.

**Changing keys, or giving an app away.** While you still have the old
key, it can hand the app over to a new one:

```bash
veilpack handover --key OLD.key --to NEW.key --id org.example.notes -o notes-1.vho
veilpack package --key NEW.key --handover notes-1.vho build/app/notes.exe -o notes.vpk
```

Users with the old key pinned take the package, and from then on the new
key is pinned and the old one can't update the app there. The handover is
for that one app; it holds no secret and goes into every package the new key
signs. If you change keys again, give `package` every handover since the
first key (`--handover` more than once), so a user who skipped releases can
follow. To give an app to someone else, they send you their public key
(`veilpack pubkey THEIR.key`) and you pass its hex digits to `--to`. A key
that was stolen can hand your apps over as well as you can, so keep the old
key as secret as the new one until your users have moved.

**Installing** is the user's: `PKG INSTALL <file.vpk>` in the terminal, or
opening the `.vpk` in the file manager, which shows what the app may do
before asking. No app can install another. The package is checked (the
signature, every file's hash, the key's pin, room on the disk) before
anything in the app's folder changes. Then:

| Command | |
|---|---|
| `PKG` / `PKG LIST` | Your apps, and IDs whose key stays pinned |
| `PKG INFO <file.vpk>` | What installing it would do |
| `PKG INSTALL <file.vpk>` | Install, or update to it |
| `PKG REMOVE <id> [ALL]` | Remove the package's files (`ALL`: the whole folder, with what the app made) |
| `PKG FORGET <id>` | Drop a removed app's pinned key |

An **update** is a package with the same ID and key. The app must not be
running. Its files replace the old ones, files the old version had and the
new one doesn't are deleted, and files the app made itself (like
`count.txt`) stay. Give each release a new `version`.

**`sec.self_check`.** An app with this grant can call `veil_self_check`
(`veil::ability::self_check()`): the kernel hashes every file it installed
again and checks the program files running in the process are those files.
`VEIL_SELF_INTACT`, `VEIL_SELF_CHANGED` (something was replaced or edited)
or `VEIL_SELF_NOT_INSTALLED` (it runs from somewhere else). An app that
holds secrets can refuse to handle them unless it is intact.
`sdk/tests/pkg_test`.

## 9. Finding problems

- `APPLOG <app>`: when it started and ended (with its exit code), what it
  was refused, the files it used outside its folder.
- `DMESG <text>`: the kernel log, for example `DMESG NATIVE` for what an
  app without a console printed, or a script error from its window. On a
  VM, the same log comes out of the serial port, with the loader's lines
  (`[LOADER]`) saying why a program didn't start.
- `veilpack check app.exe` before anything else: it tells you if the
  program imports something `veil.dll` doesn't have, or isn't packed.
- `PKG INFO <file.vpk>` says why a package won't install.
- A refusal is `VEIL_DENIED`: the ability is missing from the manifest, or
  is a grant of the other mode, or the user's own permissions don't allow
  the file.

## 10. Status codes

| Code | | Meaning |
|---|---|---|
| `VEIL_OK` | 0 | Success (some calls return a count, 0 or more) |
| `VEIL_INVALID_ARGUMENT` | -1 | An argument is out of range, or a combination isn't allowed |
| `VEIL_BAD_POINTER` | -2 | A pointer doesn't point at memory the app may use |
| `VEIL_NOT_IMPLEMENTED` | -3 | The call is in the ABI but this kernel doesn't do it yet |
| `VEIL_UNKNOWN_CALL` | -4 | No such call number |
| `VEIL_DENIED` | -5 | The ability isn't declared, or the user or the mode doesn't allow it |
| `VEIL_NOT_FOUND` | -6 | No such file, field, or thing |
| `VEIL_NO_MEMORY` | -7 | |
| `VEIL_TOO_SMALL` | -8 | An output buffer is too small |
| `VEIL_IO_ERROR` | -9 | The device or file system failed |
| `VEIL_ALREADY_EXISTS` | -10 | |
| `VEIL_BAD_HANDLE` | -11 | The handle isn't open, or isn't the kind the call takes |
| `VEIL_IS_FOLDER` | -12 | A folder where a file is needed |
| `VEIL_BUSY` | -13 | The file is a running program's, or a deleted file's name is still in use |
| `VEIL_TIMEOUT` | -14 | The wait ran out first |
| `VEIL_RUN_LOCALLY` | -15 | Mesh: no machine can take the work now; run it here |
| `VEIL_GONE`, `VEIL_BROKEN` | -16, -17 | Cells: the other end ended, or wrote nonsense |
| `VEIL_REFUSED` … `VEIL_NOT_CONNECTED` | -18 … -22 | Network: refused, unreachable, port in use, reset, not connected |
| `VEIL_DAMAGED` | -23 | A vault file failed its integrity check |

In Rust, `Error` prints as its name and number (`VEIL_DENIED (-5)`).
