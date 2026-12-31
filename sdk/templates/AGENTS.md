# For AI models working on this app

This is a **Native app for VEILOS**, a new operating system. You have not seen its
interfaces before. **Do not write calls, properties or syntax from memory of Windows,
POSIX, SDL, Win32, CSS or JavaScript: they don't exist here.** Everything that exists is in
the files below. If it isn't in them, say so instead of inventing it.

## Before writing anything, read

| File | What |
|---|---|
| `{SDK}/docs/ui.md` | VSH, the language of `ui.vsh`: all elements, properties, events, recipes |
| `{SDK}/docs/c-and-cpp.md` or `{SDK}/docs/rust.md` | The program, for this app's language |
| `{SDK}/docs/limits.md` | What is **not** possible, so you don't plan on it |
| `{SDK}/include/veil_app.h` (C, C++) or `{SDK}/veil/src/draw.rs`, `sound.rs` and `lib.rs`, module `ui` (Rust) | The exact functions |
| `{SDK}/docs/games.md` | For a game |

The code already in this folder works. Change it in small steps; don't rewrite it whole.

## After every change, run

```
veilpack build
```

in this folder. It checks `ui.vsh` first, then compiles. **Fix only the first error, then run
it again.** Do not go on to the next feature while it fails. All errors are in
`build/errors.txt`. To see the window: `veilpack ui --png window.png`; it also lists what each
button emits and which variables the program can set.

## The rules most often broken

**The window is in `ui.vsh`, never in the program.** The program cannot create buttons. It
sets the script's variables and reads events:

- program to script: `va_set_int(win, "score", 5)` needs `var score: int = 0;` at the top of
  `ui.vsh`
- script to program: `on_click: { emit("save"); }` arrives as `va_emitted(&ev, "save")`
- a name must be spelled the same on both sides

**VSH is not JavaScript or CSS.**

- `var name: type = value;`. No `let`, `const`, `while`, `range`, `+=`, `++`, `&&`, `||`, `!`,
  `=>`, `? :`. There is `for x in list { }`, `x = x + 1;`, `and`, `or`, `not`, `if(cond, a, b)`
- text with a number in it: `"Score {format(int, score)}"`
- kinds are only `panel row column button label field canvas divider icon menu`
- an element shows only when `on_event start { ... }` `add`s it
- every `flow` needs its axis: `flow: { axis: "vertical", gap: 8, padding: 12 }` in a column
- the middle of the window is `position: (0, 0, 1), anchor: "center"`, not `"50%"`
- in a handler, an argument given to `add` is read as `self[name]`
- `field` and `canvas` need `id: "..."` in `add`

**C and C++:** only `veil_app.h`, `veil.h`, and `stdio.h stdlib.h string.h ctype.h math.h
assert.h stdint.h stddef.h stdbool.h stdarg.h limits.h float.h`. No `windows.h`, `unistd.h`,
`time.h`, `pthread.h`, SDL, `std::string`, `std::vector`, `iostream`. No `main`: write
`static int app_main(void)` and `VEIL_APP_MAIN(app_main)`. No `scanf`.

**Rust:** `#![no_std]`, `#![no_main]`, `veil::main!(main);`, `fn main() -> i32`. Import `String`,
`Vec`, `format` from `alloc`. `veil::println!`, `veil::fs`. No `std`, no `HashMap`.

**Events:** one loop that waits in `va_next(win, &ev, timeout_ms)` or
`win.next_event(Some(ms) | None)`. End it on `CLOSE`. Never spin with a timeout of 0.

**Canvas:** it has no size until the `CANVAS` event: `va_resize` there, then draw, then
`va_show`. Colours in C are `VA_RGB(r, g, b)`, which is 0xAARRGGBB.

**Keys:** `va_key(&ev, "a")` for typing and menus. To move while a key is held, ask
`va_held("left")` in every step; `va_pressed`, `va_released` and `va_shortcut(&ev, "ctrl+s")` for
the rest. In Rust `win.held("left")`, `Event::KeyDown`, `Event::KeyUp`, `got.shortcut("ctrl+s")`.

**Abilities** in `veil.toml`, or the call is refused (`VEIL_DENIED`): `files.read` and
`files.write` for files (paths start at the app's folder) and `va_list_folder` / `fs::list`;
`ui.clipboard` for `va_clipboard_text`, `va_copy_text` / `veil::clipboard`; `sound.play` for
`va_play` / `veil::sound`. These four need `abi = "1.15"`.

**Not possible yet:** deleting or renaming files, starting programs, gamepads, GPU, the Tab key,
mouse wheel or right click, sound files other than WAV.

## Before saying it is done

1. `veilpack build` ends with `Built ...` and no warning.
2. Every `emit("x")` in `ui.vsh` is handled in the program, and every variable the program sets
   is declared in `ui.vsh`.
3. Say plainly what you did not test: only a person running it in VEILOS can see it work.
