# Make apps and games for VEILOS

**Native** is VEILOS's own app format. A Native app is a program in C, C++ or
Rust, a window described in a small script (`ui.vsh`), and a short file saying
what the app may do (`veil.toml`). It ships as one signed file, a `.vpk`, that
people install in one step.

This page takes you from nothing to an app running in VEILOS. It works the same
in a Windows terminal (PowerShell) and on Linux.

## 1. Get the tools

1. **The SDK.** Download it for
   [Windows](https://github.com/BAILYLEO987YT/VEILOS/releases/latest/download/VEILOS-SDK-Windows.zip) or
   [Linux](https://github.com/BAILYLEO987YT/VEILOS/releases/latest/download/VEILOS-SDK-Linux.zip),
   and unzip it somewhere it can stay. It holds `veilpack`, the one tool you
   use.
2. **A compiler**, for the language you pick. If you don't mind which, C needs
   the least installing.

   | | Windows | Linux |
   |---|---|---|
   | C, C++ | `winget install LLVM.LLVM` | `sudo apt install clang lld` |
   | Rust | [rustup](https://rustup.rs), and the Visual Studio C++ Build Tools its installer offers | [rustup](https://rustup.rs) |

3. Check: in the SDK's folder, run `./veilpack doctor`. It says what it found
   and what is missing.

The commands below say `veilpack`. Type `./veilpack` in the SDK's folder, or
add that folder to your `PATH` to use it from anywhere.

<details><summary>From a copy of the VEILOS repository instead of the download</summary>

You need Rust. `sh sdk/build_veilpack.sh` (Linux, Git Bash) or
`powershell -ExecutionPolicy Bypass -File sdk\build_veilpack.ps1` (Windows)
builds `tools/veilpack/target/release/veilpack`. Don't run cargo on it inside
the repository: the settings there build for the kernel.
</details>

## 2. Your first app

```
veilpack new c notes org.example.notes "Notes"
veilpack build notes
```

The first line makes a folder, `notes`, with a small working app. The second
checks it, compiles it and leaves `notes/build/notes.vpk`. The first build also
makes your *developer key* and says where: it signs your apps, so
[keep a copy](docs/packaging.md#keys-installing-and-updating).

`veilpack new` can start you from any of these:

| Template | What you get |
|---|---|
| `c` | A window with buttons, and a number kept in a file |
| `rust` | The same in Rust |
| `game-c` | Snake: a game loop, drawing, keys, a best score |
| `game-rust` | The same game in Rust |
| `editor-c` | A text editor with a folder's files, copy and paste and coloured code: a start for an IDE |

`org.example.notes` is the app's ID: yours to make up, lowercase, unique, and
never changed once people have the app. A domain you own, backwards, is the
custom; `io.github.yourname.notes` is fine too.

## 3. See the window without starting VEILOS

```
veilpack ui notes --png window.png
```

runs `ui.vsh` with VEILOS's own code, says what is wrong with it and on which
line, lists what each button does, and draws the window into a picture. Change
`ui.vsh`, run it again, look. `--set count=42` gives a variable a value,
`--size 640x400` sets the size, `--theme light` shows the light theme.

## 4. Run it in VEILOS

**In QEMU:** put the package in the `shared` folder of the
[VEILOS download](https://github.com/BAILYLEO987YT/VEILOS/releases/latest)
*before* starting it (`veilpack build notes --to <that folder>` builds and
copies in one go). Start VEILOS, open the Terminal, and type:

```
PKG INSTALL /mnt/d1p0/notes.vpk
```

**On a PC running VEILOS:** copy the package to a USB stick, plug it in, and
open the `.vpk` in the File Manager. In the Terminal the stick is
`/mnt/usb0p1` or a similar name; `DIR /mnt` lists them.

The app is now in Start and Search. To update it, close it and install the new
package over it: files the app made itself stay.

While you work on the look, edit the installed script,
`/home/<you>/apps/org.example.notes/ui.vsh`, and type `APPUI RELOAD notes`: the
running window changes at once. Copy what you like back into your project.

## 5. How an app is put together

```
notes/
  app.c         the program (or src/main.rs)
  ui.vsh        the window: what is in it and how it looks
  veil.toml     the app's name, ID, version, and what it may do
  assets/       pictures, levels, sounds...: anything here goes in the package
  AGENTS.md     for AI models that help you: point them at it
  build/        made by `veilpack build`
```

The program and the window talk both ways:

```
   app.c                                         ui.vsh
   va_set_int(win, "count", 5)  ───────────▶     var count: int = 0;
                                                 text: "{format(int, count)}"

   va_emitted(&ev, "add")       ◀───────────     on_click: { emit("add", 1); }
```

The program sets the script's variables, and what shows them updates by itself.
The script emits events, and the program's loop gets them. Two things surprise
people who know Windows or Linux programming:

- **There is no Windows API, POSIX, C++ library or Rust `std`.** You have the
  calls in `veil.h`, the short forms in `veil_app.h`, and the usual parts of
  `stdio.h`, `stdlib.h`, `string.h` and `math.h`. In Rust, `core`, `alloc` and
  the `veil` crate.
- **An app may do only what `veil.toml` lists.** Reading a file needs
  `files.read`, even in the app's own folder. A call without its ability
  returns `VEIL_DENIED`.

## 6. The rest of the documentation

| | |
|---|---|
| [docs/ui.md](docs/ui.md) | Windows: the VSH language, every element, every property, with examples |
| [docs/c-and-cpp.md](docs/c-and-cpp.md) | Writing the program in C or C++: what you have in place of the C library, and recipes |
| [docs/rust.md](docs/rust.md) | The same for Rust |
| [docs/games.md](docs/games.md) | Games: the loop, drawing, input, levels and pictures, speed |
| [docs/packaging.md](docs/packaging.md) | `veil.toml`, abilities, Security and Performance Mode, keys, updates |
| [docs/calls.md](docs/calls.md) | Every system call, by subject |
| [docs/limits.md](docs/limits.md) | What Native apps can't do yet, and what to do instead. Read it before you plan something big |
| [docs/troubleshooting.md](docs/troubleshooting.md) | Error messages, what they mean and how to fix them |

**Working with an AI model?** Models have never seen VSH and will guess at
Windows or Linux calls. Start the project with `veilpack new`, then tell the
model: *"Read AGENTS.md in this folder and the files it names before writing
anything. After every change run `veilpack build` and fix the first error."*
A model that can't open files needs [docs/ui.md](docs/ui.md),
[docs/limits.md](docs/limits.md) and [docs/c-and-cpp.md](docs/c-and-cpp.md) or
[docs/rust.md](docs/rust.md) pasted in.

## What is in this folder

`templates` are what `veilpack new` copies; `docs` is above; `include`, `lib`
and `veil` are the C headers, C library and Rust crate; `examples` has the
smallest console apps; [`tests`](tests) has the apps VEILOS itself is tested
with, one for each feature, which is where to find working code for threads,
crews, the network, modes and vaults. `include/veil.h`, `lib/veil.def`,
`lib/veil.lib`, `lib/mono.font` and `docs/calls.md` are generated by `veilpack`;
don't edit them by hand. The design behind it all, with the reasons, is in
[NATIVE_ABI_DESIGN.md](../NATIVE_ABI_DESIGN.md) in the repository.
