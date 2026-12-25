//! input_test: step N9's test of sec.input (NATIVE_ABI_DESIGN.md §10).
//!
//! A sign-in window (`input.vsh`): a `user` field, a `secure` `pass` field
//! and a `private` recovery code. The app gets the fields' text as FIELD
//! events and prints what it got to its console, the password's length
//! only (and whether it is "hunter2", so a test can type that and check
//! that every key arrived). Enter in the password field signs in: the
//! field is emptied (`set_field`). Keys typed outside the fields come as
//! KEY events, which it prints too: while a field has the keyboard, none
//! should come. Closing the window ends the app.
#![no_std]
#![no_main]

use alloc::format;
use veil::ui::{Event, FieldChange, Value, Window};

extern crate alloc;

veil::main!(main);

fn status(win: &Window, text: &str) {
    let _ = win.set("status", Value::Str(text));
}

fn main() -> i32 {
    let win = match Window::open("Input test", 340, 330) {
        Ok(w) => w,
        Err(e) => {
            veil::println!("input_test: the window didn't open: {}", e.0);
            return e.0 as i32;
        }
    };
    let mut failures = 0;
    // The app may set a field's text; a field that isn't there is NOT_FOUND.
    match win.set_field("user", "alice") {
        Ok(()) => veil::println!("input_test: set_field(user) ok"),
        Err(e) => {
            veil::println!("input_test: FAIL set_field(user) = {}", e.0);
            failures += 1;
        }
    }
    match win.set_field("nope", "x") {
        Err(e) if e.0 == veil::abi::status::NOT_FOUND => veil::println!("input_test: set_field(nope) NOT_FOUND ok"),
        other => {
            veil::println!("input_test: FAIL set_field(nope) = {:?}", other.map_err(|e| e.0));
            failures += 1;
        }
    }
    veil::println!("input_test: ready ({} failures)", failures);
    loop {
        let got = match win.next_event(None) {
            Ok(r) => r,
            Err(_) => break,
        };
        match got.event {
            Event::Field { id, change, text } => match (id.as_str(), change) {
                ("user", FieldChange::Changed) => veil::println!("input_test: user = \"{}\"", text),
                ("user", FieldChange::Submitted) => veil::println!("input_test: user submitted \"{}\"", text),
                ("pass", FieldChange::Changed) => veil::println!("input_test: pass changed ({} chars)", text.chars().count()),
                ("pass", FieldChange::Submitted) => {
                    let n = text.chars().count();
                    let right = text == "hunter2";
                    veil::println!("input_test: pass submitted ({} chars, hunter2: {})", n, if right { "yes" } else { "no" });
                    status(&win, if right { "Signed in." } else { "That password isn't right." });
                    if let Err(e) = win.set_field("pass", "") {
                        veil::println!("input_test: FAIL set_field(pass, \"\") = {}", e.0);
                    }
                }
                (other, _) => veil::println!("input_test: FAIL a field that isn't in input.vsh: {}", other),
            },
            Event::Key { ch, name } => match ch {
                Some(c) => veil::println!("input_test: key {:?}", c),
                None => veil::println!("input_test: key {}", name),
            },
            Event::Error(m) => veil::println!("input_test: script: {}", m),
            Event::Close => break,
            other => {
                let _ = format!("{:?}", other);
            }
        }
    }
    veil::println!("input_test: done");
    0
}
