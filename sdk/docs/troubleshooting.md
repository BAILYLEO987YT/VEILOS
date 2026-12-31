# When something goes wrong

Fix the **first** error, build again, and look again: one mistake early on often causes
all the others. `veilpack build` shows the first few and keeps the whole list in
`build/errors.txt`.

- [Building](#building)
- [The window's script](#the-windows-script)
- [Installing](#installing)
- [Running](#running)
- [Status codes](#status-codes)

## Building

| Message | Why, and what to do |
|---|---|
| `clang ... MISSING` from `veilpack doctor` | Install LLVM ([the guide](../README.md#1-get-the-tools)) and open a new terminal. If it is somewhere unusual, set `LLVM_BIN` to its `bin` folder |
| `'windows.h' file not found`, `'unistd.h'`, `'SDL2/SDL.h'`, `<vector>` ... | It doesn't exist here. What there is instead: [C and C++](c-and-cpp.md#what-is-missing-from-the-c-library) |
| `undefined symbol: NAME` | Nothing defines it: a spelling mistake, a file that isn't in the project, or a function VEILOS's C library doesn't have |
| `undefined symbol: veil_start` | The program has no `VEIL_APP_MAIN(app_main)` (Rust: `veil::main!(main);`) |
| `duplicate symbol` | A function or variable is defined in two files, or in a header: make it `static`, or define it in one `.c` file |
| `call to undeclared function 'printf'` | The `#include` is missing: `<stdio.h>` |
| Rust: `can't find crate for std` | The app, or a crate it uses, needs `std`. Turn off that crate's default features, or use another ([Rust](rust.md#what-you-have)) |
| Rust: `cannot find macro println` | `veil::println!` |
| Rust: `cannot find type String` / `Vec` / `format!` | `use alloc::string::String;`, `use alloc::vec::Vec;`, `use alloc::format;` |
| Rust: `toolchain ... is not installed`, `rust-src` | Run `rustup show` in the app's folder: it installs what `rust-toolchain.toml` names |
| `unknown key` in `veil.toml` | A spelling mistake. [Every key](packaging.md#the-manifest-veiltoml) |
| `imports ... which isn't veil.dll` | The program was linked with a Windows library. Build with `veilpack build`, not your own link line |

## The window's script

`veilpack ui FOLDER` gives the line, and a hint for the usual slips from other languages:
`while`, `+=`, `let`, `&&`, `=>` are not VSH. Then see [what goes
wrong](ui.md#what-goes-wrong) in windows.

## Installing

| What happens | What to do |
|---|---|
| The `.vpk` isn't in `/mnt/d1p0` | Files in `shared` are read when VEILOS starts: put it there first, then start it |
| `refused: ... is pinned to another developer key` | That app ID was installed with another developer key. If both are yours, remove the app and run `PKG FORGET <id>`; or give this app another ID |
| It won't update: a file is in use | Close the app first |
| Anything else | `PKG INFO <file.vpk>` says what is wrong with a package |

## Running

| What happens | Where to look |
|---|---|
| Nothing appears | `APPLOG <app>`: when it started and ended, its exit code, and what it was refused. Then `DMESG NATIVE`, with what it printed |
| The window is empty | The script: `DMESG APPUI`, and `veilpack ui` on your computer |
| A file won't open or save | `VEIL_DENIED` is a missing ability: `files.read`, `files.write`. `VEIL_NOT_FOUND`: the path starts at the app's folder, `/home/<you>/apps/<app id>` |
| It uses a processor all the time | A loop that never waits: give `va_next` / `next_event` a timeout |
| The window stops answering | The program is busy and isn't reading events: do long work in pieces, or in a thread |
| It ends by itself | `APPLOG` has the code. `DMESG` has the reason: a panic, `abort`, or an access violation with its address |
| It says it needs a newer VEILOS | Lower `abi` in `veil.toml` to what the app really uses, or update VEILOS |

`printf` and `veil::println!` are the debugger for now: print, then `DMESG NATIVE`. In QEMU
the same lines come out of the serial port as they happen.

## Status codes

Calls return 0 or more when they worked, and one of these when they didn't. `va_error(s)`
gives the name; in Rust an `Error` prints as its name and number.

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

