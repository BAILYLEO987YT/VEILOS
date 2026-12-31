# Writing an app in Rust

- [What you have](#what-you-have)
- [The shape of a program](#the-shape-of-a-program)
- [Recipes](#recipes)
- [What is missing without `std`](#what-is-missing-without-std)
- [Threads, the network and the rest](#threads-the-network-and-the-rest)

## What you have

A Native app is `#![no_std]` with `alloc`, plus the SDK's `veil` crate, whose source
is mostly [one file](../veil/src/lib.rs) with [`draw.rs`](../veil/src/draw.rs) and
[`sound.rs`](../veil/src/sound.rs) beside it.

| Module | For |
|---|---|
| `veil::ui` | The window: `Window`, `Event`, `Value` |
| `veil::fs` | `read`, `read_to_string`, `write`, `list`, `stat`, `File` |
| `veil::clipboard` | `text`, `set` |
| `veil::sound` | `Sound`, `Voice`, `Stream` |
| `veil::draw` | Pictures: `Canvas`, `rgb`, `rgba`, `Rng` |
| `veil::sys` | `now_ms`, `clock_ns`, `version`, `has` |
| `veil::thread`, `sync`, `crew`, `net`, `mesh`, `mode`, `hw`, `mem` | [Further down](#threads-the-network-and-the-rest) |
| `veil::print!`, `veil::println!` | Messages |
| `veil::ffi` | Every system call as it is ([list](calls.md)) |

Crates from crates.io work if they are `no_std` (turn off their default features:
`serde_json = { version = "1", default-features = false, features = ["alloc"] }`).
One that needs `std` doesn't build: "can't find crate for `std`".

## The shape of a program

```rust
#![no_std]
#![no_main]

extern crate alloc;

use veil::ui::{Event, Value, Window};

veil::main!(main);

fn main() -> i32 {
    // "": titled with the app's name.
    let win = match Window::open("", 400, 300) {
        Ok(w) => w,
        Err(e) => {
            veil::println!("no window: {}", e);
            return 1;
        }
    };
    let mut clicks = 0;
    // None: sleep until something happens.
    while let Ok(got) = win.next_event(None) {
        match got.event {
            Event::Close => break,
            // emit("pressed") in ui.vsh
            Event::Emit { name, .. } if name == "pressed" => {
                clicks += 1;
                let _ = win.set("clicks", Value::Int(clicks)); // var clicks: int
            }
            Event::Error(e) => veil::println!("ui.vsh: {}", e),
            _ => {}
        }
    }
    0
}
```

That is the whole program for [the window in ui.md](ui.md#a-whole-window). `main` is
named by `veil::main!` and returns the exit code `APPLOG` shows. Dropping the
`Window` closes it.

**Where does `println!` go?** With `console = false` in `veil.toml`, to the kernel log:
`DMESG NATIVE` in VEILOS's Terminal shows it, panics too. With `console = true` the app
has a terminal window and it goes there.

## Recipes

**The project's files:** `Cargo.toml` has `panic = "abort"` in both profiles and
`[workspace]`; `.cargo/config.toml` sets the target. `veilpack new` writes both: start
from it, not from `cargo new`. Build with `veilpack build`: `cargo build` alone
leaves a program VEILOS won't take as Native, because it has no manifest in it.

**`String`, `Vec` and friends** come from `alloc`, and must be named:

```rust
use alloc::{boxed::Box, collections::BTreeMap, format, string::{String, ToString}, vec, vec::Vec};
```

There is no `HashMap` in `alloc`: use `BTreeMap`, or the `hashbrown` crate.

**Read and write a file** (`files.read`, `files.write` in `veil.toml`). Paths without a
`/` in front are in the app's own folder, `/home/<you>/apps/<app id>/`.

```rust
use alloc::string::String;
use veil::fs;

fn load() -> String {
    match fs::read_to_string("notes.txt") {
        Ok(text) => text,
        Err(e) if fs::is_not_found(&e) => String::new(), // the first run
        Err(e) => {
            veil::println!("notes.txt: {}", e); // "VEIL_DENIED (-5)"
            String::new()
        }
    }
}

fn save(text: &str) -> veil::Result<()> {
    fs::write("notes.txt", text)
}
```

**What is in a folder** (`files.read`), by name:

```rust
use veil::fs;

fn show(folder: &str) -> veil::Result<()> { // "": the app's own
    for f in fs::list(folder)? {
        if f.is_folder { veil::println!("{}/", f.name) } else { veil::println!("{}, {} bytes", f.name, f.length) }
    }
    Ok(())
}
```

**Shortcuts, and the clipboard** (`ui.clipboard`):

```rust
use alloc::string::String;
use veil::{clipboard, ui::Received};

fn on_key(got: &Received, text: &mut String) -> veil::Result<()> {
    if got.shortcut("ctrl+c") {
        clipboard::set(text)?;
    } else if got.shortcut("ctrl+v") {
        text.push_str(&clipboard::text()?.unwrap_or_default());
    }
    Ok(())
}
```

A `field` does Ctrl+V by itself. More about keys: [games.md](games.md#keys-and-mouse).

**A text field's text** (`element.field` with `id: "name"`):

```rust
use alloc::string::String;
use veil::ui::{Event, FieldChange, Window};

fn on_field(win: &Window, event: Event, name: &mut String) {
    if let Event::Field { id, change, text } = event {
        if id == "name" {
            *name = text;
            if let FieldChange::Submitted = change {
                let _ = win.set_field("name", ""); // Enter: empty it
            }
        }
    }
}
```

**Do something every second, and still answer at once:**

```rust
use veil::{sys, ui::{Event, Window}};

fn run(win: &Window) {
    let mut next = sys::now_ms() + 1000;
    loop {
        let wait = next.saturating_sub(sys::now_ms());
        match win.next_event(Some(wait)) {
            Ok(got) if matches!(got.event, Event::Close) => return,
            Ok(_) => {}
            Err(e) if e.0 == veil::abi::status::TIMEOUT => {} // nothing came in time
            Err(_) => return,                              // the window is gone
        }
        if sys::now_ms() >= next {
            next += 1000;
            // once a second
        }
    }
}
```

**Draw, react to the mouse, play a sound:** [games.md](games.md).

## What is missing without `std`

| Not there | Instead |
|---|---|
| `println!`, `print!` | `veil::println!`, `veil::print!` |
| `std::fs`, `std::io` | `veil::fs` |
| `std::time::Instant`, `SystemTime` | `veil::sys::now_ms()`; for the time of day, `time("%H:%M")` in `ui.vsh` |
| `std::thread`, `Mutex` | `veil::thread::spawn`, `veil::sync::Mutex` |
| `std::collections::HashMap` | `alloc::collections::BTreeMap` |
| `f32::sin`, `sqrt`, `powf`, `floor` ... | The `libm` crate: `libm = "0.2"`, then `libm::sinf(x)` |
| `rand` | `veil::draw::Rng::new(veil::sys::clock_ns())` for games |
| `Box<dyn std::error::Error>`, `?` from anything | `veil::Error`, or an enum of your own |
| `std::env`, `std::process` | `veil::process::exit`; nothing else yet ([limits.md](limits.md)) |

## Threads, the network and the rest

| | Module | Ability | A working example |
|---|---|---|---|
| Threads | `veil::thread`, `veil::sync` | | [`tests/crew_bench`](../tests/crew_bench) |
| Work spread over all processors | `veil::crew::for_each` | `crew` | [`tests/crew_bench`](../tests/crew_bench) |
| Network: TCP, UDP, names | `veil::net::Socket` | `net.connect`, `net.bind` | [`tests/net_test`](../tests/net_test) |
| Work sent to paired computers | `veil::crew::for_each_mesh` | `mesh` | [`tests/mesh_bench`](../tests/mesh_bench) |
| Choosing processor cores | `veil::hw` | | [`tests/hw_place`](../tests/hw_place) |
| Encrypted files | `veil::fs::vault("name")` | the `sec.vault` grant | [`tests/vault_test`](../tests/vault_test) |

Keep each window to one thread, and hand it results from the others.

`veil::sys::has(veil::abi::call::...)` says whether this VEILOS has a call, so an app can
use a newer one where it exists and still run elsewhere.
