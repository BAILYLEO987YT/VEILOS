# The manifest, abilities, and packages

What an app says about itself, what it may do, and how it reaches people.
Start with [the guide](../README.md) if you haven't built one yet.

## The manifest: `veil.toml`

`veilpack build` checks it and puts it into the program, where the kernel
reads it each time the app starts. Every key:

| Key | Meaning |
|---|---|
| `name` | The app's name, as users see it. Required |
| `id` | Its ID: reverse-domain, `a-z 0-9 . - _` only. Names its folder once installed and the user's window override, and the first install pins your key to it. Required; never change it for a published app |
| `version` | Any text, shown to users and in `PKG LIST` |
| `abi` | The oldest ABI version the app needs, `"major.minor"` (default: the newest veilpack knows). A kernel older than that refuses to start the app; every newer 1.x kernel runs it. 1.0: files, memory, console; 1.1: threads and crews; 1.2: windows and `console = false`; 1.3 mesh; 1.4 hardware placement; 1.5 modes; 1.6–1.13 the grants; 1.14 `veil_mesh_prepare`; 1.15 listing folders, the clipboard, key releases and sound (the list is at the top of `win32/veil_abi/src/lib.rs`) |
| `abilities` | What the app may do in both modes ([below](#abilities)) |
| `[mode.security] grants`, `[mode.performance] grants` | What it may also do in that mode only ([below](#security-and-performance-mode-and-grants)) |
| `placement` | `default`, `performance`, `efficiency` or `balanced`: which kind of CPU core it prefers. The user's `APP_PLACEMENT` setting beats it |
| `ui` | The VSH scripts that define its windows, relative to its folder ([ui.md](ui.md)) |
| `console` | `false` for an app with no terminal window (needs `abi` 1.2). What it writes with `veil_console_write` then goes to the kernel log, which `DMESG` in the terminal shows |
| `dlls` | The app's own DLLs, from its folder |
| `endpoints` | The network endpoints it uses, for `perf.flows` and `sec.endpoints` (needs `abi` 1.10): `"tcp example.com:443"`, `"udp 10.0.0.0/8:any"`, `"any *.example.com:80"`, `"listen tcp 8080"`. A host is an IPv4 address, a network, a name, `*.name` or `*` |

An unknown key is an error, so a typo doesn't pass unnoticed.
`veilpack check app.exe` prints what a packed program's manifest says.

## Abilities

An app may do only what its manifest declares. A call that needs an ability
it didn't declare fails with `VEIL_DENIED` and is written to the activity
log; `APPLOG <app>` in the terminal shows an app's history (`<app>` can be
the end of its ID, as in `APPLOG notes`). The list is fixed when the app
starts: it can give abilities up (`sec.drop`), never gain one.

| Ability | Lets the app |
|---|---|
| `files.read` | Open files to read, `stat` them and list folders: **in its own folder too** |
| `files.write` | Write, create and empty files: in its own folder too |
| `net.connect` | Connect, send and look names up (`127.x.x.x` needs nothing) |
| `net.bind` | Listen for connections |
| `crew` | Pin threads to CPUs and run crews |
| `crew.all_cpus` | Use CPU 0 (the desktop's) too |
| `mesh` | Send mesh kernels to paired machines, and wake those asleep (`veil_mesh_prepare`) |
| `ui.script` | Open windows its `ui` scripts define |
| `ui.user_script` | Let the user restyle those windows with an override |
| `ui.notify` | Show notifications (`notify(title, text)` in its scripts) |
| `ui.clipboard` | Read the clipboard's text and put text on it, while the user is in one of its windows |
| `sound.play` | Play sound |
| `hw.inspect` | List the CPUs behind the logical one, with vendor and model |

`proc.start` and `ui.launch` are reserved: they are accepted in a
manifest but no call uses them yet.

Files: a relative path starts at the app's folder; a path starting with `/`
is anywhere on the disk, as far as the signed-in user's own permissions
allow. A file outside the app's folder is logged each time the app uses
it. A running program's own files (its exe and DLLs) can't be written to,
emptied or deleted while it runs, by anyone (`VEIL_BUSY`), so keep data in
other files.

## Security and Performance Mode, and grants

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
| `sec.self_check` | Ask whether it is still the package it was installed from ([below](#keys-installing-and-updating)) |

`perf.gpu` and `perf.prefetch` are reserved. When the user switches the
mode of a running app, the app is told first: a `VEIL_UI_EVENT_MODE` window
event or `veil_mode_next_event`, then `veil_mode_ready` once it is ready.
[`tests/mode_test`](../tests/mode_test) shows how.
[NATIVE_ABI_DESIGN.md](../../NATIVE_ABI_DESIGN.md) §10 describes each grant in
full.

## Keys, installing and updating

`veilpack build` puts into the package the program, every `.vsh` script in the
project, the DLLs `dlls` names, and the whole `assets` folder if there is one
(the app opens those as `assets/...`). It hashes each file and signs the lot
with your developer key. `veilpack inspect notes.vpk` lists what is in a
package and checks it is intact.

**Your key.** The first install of an app ID on a machine pins the key that
signed it to that ID, for that user. From then on, only a package signed by
the same key installs over it, even after the app is removed (until the
user runs `PKG FORGET <id>`). So:

- keep the key file secret (whoever has it can publish updates of your
  apps) and keep a copy (without it you can't publish updates);
- keep it out of your repository: `veilpack build` uses
  `~/.veilos/developer.key` (on Windows, `%USERPROFILE%\.veilos`), outside
  the project, and makes it the first time; the templates'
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

## The build, step by step

`veilpack build` does these for you; do them yourself for a build system of
your own.

1. Compile and link a PE for `x86_64-pc-windows-msvc` whose entry point is
   `veil_start` and which imports only `veil.dll`. C: `clang
   --target=x86_64-pc-windows-msvc -O2 -ffreestanding -fno-stack-protector
   -fno-builtin -nostdlibinc -Isdk/include -Isdk/include/libc -Isdk/lib -c`,
   for your files and for `sdk/lib/veil_libc.c`, `veil_app.c`,
   `veil_text.c` and `veil_sound.c`, then `lld-link -nologo -Brepro -nodefaultlib
   -entry:veil_start -subsystem:console *.obj sdk/lib/veil.lib`. Rust: `cargo
   build --release` with the template's `.cargo/config.toml`.
2. `veilpack pack PROGRAM.exe --manifest veil.toml -o app/notes.exe` writes the
   manifest into the program and marks it native.
3. `veilpack package --key KEY app/notes.exe -o notes.vpk [--file SRC[=DEST]]...
   [--dir DIR[=DEST]]...` makes the signed package. It takes the `ui` scripts
   and DLLs from the program's folder; anything else you list.

Builds are repeatable: the same sources and tools give the same bytes on any
machine.
