//! The commands that are part of cmd.exe, but for those that change where a
//! batch file goes on (main.rs).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::lang::{fits, sum, unquote, words};
use crate::{sys, Shell};

pub const NAME: &str = "VEILOS Terminal";

const NO_FILE: &str = "The system cannot find the file specified.";
const NO_PATH: &str = "The system cannot find the path specified.";
const SYNTAX: &str = "The syntax of the command is incorrect.";

/// Run the command `name` (small letters): its errorlevel; None if there is
/// no such command.
pub fn run(sh: &mut Shell, name: &str, rest: &str) -> Option<i32> {
    // "/x" are switches, the others names.
    let all = words(rest);
    // (But VEILOS's own have none, and take /home/me.)
    let own = matches!(name, "ls" | "cat" | "head" | "cp" | "rm" | "md" | "mkdir");
    let (switches, names): (Vec<&String>, Vec<&String>) = all.iter().partition(|w| !own && w.starts_with('/'));
    let on = |s: &str| switches.iter().any(|w| w.to_ascii_lowercase().split('/').any(|p| p == s || (p.len() > 1 && p.starts_with(s) && s.len() == 1 && p[1..].starts_with(':'))));
    let names: Vec<String> = names.iter().map(|n| unquote(n)).collect();
    let arg = rest.trim();
    Some(match name {
        "cd" | "chdir" => {
            // CD /D folder; and /home/me is one.
            let to = arg.get(..2).filter(|s| s.eq_ignore_ascii_case("/d") && !arg[2..].starts_with(|c: char| c != ' ' && c != '\t' && c != '"')).map_or(arg, |_| arg[2..].trim_start());
            let to = unquote(to);
            if to.is_empty() {
                sh.line(&sys::folder());
                0
            } else if sys::set_folder(&to) {
                0
            } else {
                sh.wrong(NO_PATH)
            }
        }
        "dir" => dir(sh, &names, &on),
        "cls" | "clear" => {
            sh.out("\x1b[2J\x1b[H");
            0
        }
        "type" | "cat" => {
            if names.is_empty() {
                return Some(sh.wrong(SYNTAX));
            }
            let mut level = 0;
            for f in names.iter().flat_map(|n| files(n)) {
                match sys::read_file(&f) {
                    Some(b) if sys::is_console(sh.std[1]) => sh.out(&text_of(&b)),
                    Some(b) => sys::write_bytes(sh.std[1], &b),
                    None => level = sh.wrong(NO_FILE),
                }
            }
            level
        }
        "md" | "mkdir" => each(sh, &names, |sh, n| {
            let mut at = 0;
            // The folders above it too.
            while let Some(i) = n[at..].find(['\\', '/']) {
                at += i + 1;
                let up = &n[..at - 1];
                if !up.is_empty() && !up.ends_with(':') && sys::attributes(up).is_none() {
                    sys::make_folder(up);
                }
            }
            let n = n.trim_end_matches(['\\', '/']);
            if sys::attributes(n).is_some() {
                sh.wrong(&format!("A subdirectory or file {n} already exists."))
            } else {
                done(sh, sys::make_folder(n))
            }
        }),
        "rd" | "rmdir" => each(sh, &names, |sh, n| {
            if !sys::is_folder(n) {
                return sh.wrong(NO_FILE);
            }
            if !on("s") {
                return done(sh, sys::remove_folder(n));
            }
            if !on("q") && !sure(sh, &format!("{n}, Are you sure (Y/N)? ")) {
                return 0;
            }
            remove_tree(sh, n)
        }),
        "del" | "erase" => each(sh, &names, |sh, n| {
            let whole = sys::is_folder(n);
            let pattern = if whole { sys::join(n, "*") } else { String::from(n) };
            let everything = pattern.rsplit(['\\', '/']).next().is_some_and(|p| p == "*" || p == "*.*");
            if everything && !on("q") && !sure(sh, &format!("{}, Are you sure (Y/N)? ", sys::full(&pattern))) {
                return 0;
            }
            let (folder, name) = split(&pattern);
            let places = if on("s") { folders_under(&sys::full(if folder.is_empty() { "." } else { folder })) } else { alloc::vec![String::from(folder)] };
            let (mut found, mut level) = (false, 0);
            for place in places {
                for f in sys::list(&sys::join(&place, name)).into_iter().filter(|f| !f.is_folder()) {
                    found = true;
                    if !sys::delete(&sys::join(&place, &f.name), on("f")) {
                        level = sh.wrong(&format!("{}: {}", f.name, sys::why(sys::last())));
                    }
                }
            }
            if !found && !everything {
                sh.wrong(&format!("Could Not Find {}", sys::full(&pattern)));
            }
            level
        }),
        "copy" | "move" | "cp" => transfer(sh, name == "move", &names, name == "cp" || on("y")),
        "ren" | "rename" => match names.as_slice() {
            [from, to] if !to.contains(['\\', '/', ':']) => {
                let (folder, pattern) = split(from);
                let list = sys::list(from);
                if list.is_empty() {
                    return Some(sh.wrong(NO_FILE));
                }
                let mut level = 0;
                for f in list.iter().filter(|f| fits(&f.name, pattern)) {
                    if !sys::rename(&sys::join(folder, &f.name), &sys::join(folder, &renamed(&f.name, to)), false) {
                        level = sh.wrong(&sys::why(sys::last()));
                    }
                }
                level
            }
            _ => sh.wrong(SYNTAX),
        },
        "set" => set(sh, arg),
        "path" => {
            if arg.is_empty() {
                let p = sys::get("PATH").map_or(String::from("No Path"), |p| format!("PATH={p}"));
                sh.line(&p);
            } else {
                let p = arg.trim_start_matches('=').trim();
                sys::set("PATH", (p != ";").then_some(p));
            }
            0
        }
        "prompt" => {
            sys::set("PROMPT", (!arg.is_empty()).then_some(arg));
            0
        }
        "title" => {
            sys::title(arg);
            0
        }
        "ver" => {
            sh.line(&format!("\r\n{NAME} [version {}]", env!("CARGO_PKG_VERSION")));
            0
        }
        "pause" => {
            sh.out("Press Enter to continue . . . ");
            sys::read_line(sh.std[0]);
            0
        }
        "date" | "time" => {
            let t = sys::now();
            sh.line(&if name == "date" { sys::date(t) } else { sys::time(t, true) });
            0
        }
        "vol" => {
            sh.line(" Volume in drive C has no label.");
            0
        }
        // Text is UTF-8 here, always.
        "chcp" => {
            if arg.is_empty() || arg == "65001" {
                sh.line("Active code page: 65001");
                0
            } else {
                sh.wrong("Invalid code page")
            }
        }
        "where" => {
            let mut level = 1;
            for n in &names {
                if let Some(p) = sys::find_program(n) {
                    sh.line(&p);
                    level = 0;
                }
            }
            if level != 0 {
                sh.wrong("INFO: Could not find files for the given pattern(s).");
            }
            level
        }
        "start" => start(sh, rest),
        "color" | "verify" | "break" => 0,
        "help" => {
            sh.line(HELP);
            0
        }
        // -----| VEILOS's own, for files (src/task/terminal.rs has the others) |-----
        "pwd" => {
            sh.line(&shown(&sys::folder()));
            0
        }
        "ls" => {
            let here = [String::from(".")];
            let mut level = 0;
            for n in if names.is_empty() { &here[..] } else { &names } {
                let folder = sys::is_folder(n);
                let place = if folder { sys::full(n) } else { sys::full(split(&sys::full(n)).0) };
                let list = sys::list(&if folder { sys::join(n, "*") } else { n.clone() });
                if list.is_empty() && !folder {
                    level = sh.wrong(&format!("Error: can't read '{}'", shown(&sys::full(n))));
                    continue;
                }
                let mut out = format!("  {}\r\n", shown(&place));
                for f in list {
                    out.push_str(&if f.is_folder() { format!("  [DIR]  {}\r\n", f.name) } else { format!("  [FILE] {}  ({} B)\r\n", f.name, f.size) });
                }
                sh.out(&out);
            }
            level
        }
        "head" => {
            // HEAD file [lines]
            let Some(f) = names.first() else { return Some(sh.wrong("Usage: HEAD [file] [lines]")) };
            let n = names.get(1).and_then(|n| n.parse().ok()).unwrap_or(10);
            match sys::read_file(f) {
                Some(b) => {
                    let text = text_of(&b);
                    text.lines().take(n).for_each(|l| sh.line(l));
                    0
                }
                None => sh.wrong(NO_FILE),
            }
        }
        "rm" => each(sh, &names, |sh, n| {
            let list = files(n);
            if list.is_empty() {
                return sh.wrong(NO_FILE);
            }
            list.iter().fold(0, |level, f| level.max(done(sh, if sys::is_folder(f) { sys::remove_folder(f) } else { sys::delete(f, false) })))
        }),
        "kill" => match names.first().and_then(|n| n.parse().ok()) {
            Some(pid) => done(sh, sys::end(pid)),
            None => sh.wrong("Usage: KILL [pid]"),
        },
        _ => return None,
    })
}

const HELP: &str = "\
CALL      Run a batch file, or a part of this one, and come back\r
CD        Show or change the folder\r
CLS       Clear the screen\r
COPY      Copy files\r
DEL       Delete files\r
DIR       List a folder\r
ECHO      Write text, or say whether commands are shown\r
EXIT      Leave\r
FOR       Do something for each file, number or line\r
GOTO      Go on at a label of the batch file\r
IF        Do something only if\r
MD, RD    Make or remove a folder\r
MOVE      Move files\r
PATH      Show or set where programs are looked for\r
PAUSE     Wait for Enter\r
POPD      Go back to the folder PUSHD kept\r
PUSHD     Keep the folder, and change it\r
REN       Rename files\r
SET       Show or set variables\r
SETLOCAL  Keep the variables until ENDLOCAL\r
START     Start a program, or open a file, in a window of its own\r
TITLE     Name the window\r
TYPE      Show a file's text\r
WHERE     Show where a program is\r
\r
VEILOS's own:\r
LS, CAT, HEAD, CP, RM, PWD, CLEAR, KILL\r
PS, WHOAMI, UPTIME, CPU, SLOTS, DISPLAYS, USB, DEVICES, FREE, NET, PEERS,\r
BATTERY, TEMPS, THREADS\r
The others work in the Terminal's own window.";

/// "C:\\a\\b" as VEILOS writes it.
fn shown(path: &str) -> String {
    let p = path.strip_prefix("C:").unwrap_or(path).replace('\\', "/");
    if p.len() > 1 { String::from(p.trim_end_matches('/')) } else { p }
}

fn done(sh: &mut Shell, ok: bool) -> i32 {
    if ok { 0 } else { sh.wrong(&sys::why(sys::last())) }
}
fn each(sh: &mut Shell, names: &[String], mut what: impl FnMut(&mut Shell, &str) -> i32) -> i32 {
    if names.is_empty() {
        return sh.wrong(SYNTAX);
    }
    names.iter().fold(0, |level, n| level.max(what(sh, n)))
}
fn sure(sh: &mut Shell, question: &str) -> bool {
    sh.out(question);
    sys::read_line(sh.std[0]).is_some_and(|a| a.trim().to_ascii_lowercase().starts_with('y'))
}
/// A path's folder (with its last "\") and name.
fn split(path: &str) -> (&str, &str) {
    path.split_at(path.rfind(['\\', '/', ':']).map_or(0, |i| i + 1))
}
/// The files a name with "*" stands for; without one, itself.
fn files(name: &str) -> Vec<String> {
    if !name.contains(['*', '?']) {
        return alloc::vec![String::from(name)];
    }
    let folder = split(name).0;
    sys::list(name).into_iter().filter(|f| !f.is_folder()).map(|f| sys::join(folder, &f.name)).collect()
}
/// A file's bytes as text: UTF-16 with its mark, else UTF-8.
fn text_of(b: &[u8]) -> String {
    match b.strip_prefix(b"\xFF\xFE") {
        Some(w) => String::from_utf16_lossy(&w.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()),
        None => String::from_utf8_lossy(b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(b)).into_owned(),
    }
}
/// `folder` and all in it, but not through links.
pub fn folders_under(folder: &str) -> Vec<String> {
    let mut all = alloc::vec![String::from(folder)];
    let mut at = 0;
    while at < all.len() {
        let inside: Vec<String> = sys::list(&sys::join(&all[at], "*")).into_iter().filter(|f| f.is_folder() && !f.is_link()).map(|f| sys::join(&all[at], &f.name)).collect();
        all.splice(at + 1..at + 1, inside);
        at += 1;
    }
    all
}
fn remove_tree(sh: &mut Shell, folder: &str) -> i32 {
    let mut level = 0;
    // (A link goes, and what it leads to stays.)
    if sys::attributes(folder).is_some_and(|a| a & 0x400 == 0) {
        for f in sys::list(&sys::join(folder, "*")) {
            let p = sys::join(folder, &f.name);
            level = level.max(if f.is_folder() { remove_tree(sh, &p) } else if sys::delete(&p, true) { 0 } else { sh.wrong(&format!("{p}: {}", sys::why(sys::last()))) });
        }
    }
    if level == 0 && !sys::remove_folder(folder) {
        level = sh.wrong(&format!("{folder}: {}", sys::why(sys::last())));
    }
    level
}

/// REN a.txt *.bak: a "*" is what the old name had there.
fn renamed(old: &str, pattern: &str) -> String {
    let part = |old: &str, p: &str| match p.find('*') {
        Some(i) => format!("{}{}", &p[..i], old.chars().skip(p[..i].chars().count()).collect::<String>()),
        None => p.chars().enumerate().filter_map(|(i, c)| if c == '?' { old.chars().nth(i) } else { Some(c) }).collect(),
    };
    let (os, oe) = old.rsplit_once('.').unwrap_or((old, ""));
    match pattern.rsplit_once('.') {
        Some((ps, pe)) => format!("{}.{}", part(os, ps), part(oe, pe)),
        None => part(old, pattern),
    }
}

fn transfer(sh: &mut Shell, moves: bool, names: &[String], yes: bool) -> i32 {
    let (from, to) = match names {
        [a] => (a, "."),
        [a, b] => (a, b.as_str()),
        _ => return sh.wrong(SYNTAX),
    };
    let into = sys::is_folder(to);
    let mut list: Vec<String> = if moves && !from.contains(['*', '?']) { alloc::vec![from.clone()] } else if sys::is_folder(from) { files(&sys::join(from, "*")) } else { files(from) };
    list.retain(|f| sys::attributes(f).is_some());
    if list.is_empty() {
        return sh.wrong(NO_FILE);
    }
    if list.len() > 1 && !into {
        return sh.wrong(if moves { "Cannot move multiple files to a single file." } else { NO_PATH });
    }
    let mut n = 0;
    let mut level = 0;
    for f in &list {
        let target = if into { sys::join(to, split(f.trim_end_matches(['\\', '/'])).1) } else { String::from(to) };
        if sys::full(&target).eq_ignore_ascii_case(&sys::full(f)) {
            level = sh.wrong("The file cannot be copied onto itself.");
            continue;
        }
        if sys::attributes(&target).is_some() && !yes && sys::is_console(sh.std[0]) && !sure(sh, &format!("Overwrite {target}? (Yes/No): ")) {
            continue;
        }
        if if moves { sys::rename(f, &target, true) } else { sys::copy(f, &target) } {
            n += 1;
        } else {
            level = sh.wrong(&format!("{f}: {}", sys::why(sys::last())));
        }
    }
    sh.line(&format!("{n:9} file(s) {}.", if moves { "moved" } else { "copied" }));
    level
}

fn set(sh: &mut Shell, arg: &str) -> i32 {
    let low = arg.to_ascii_lowercase();
    if low.starts_with("/a") {
        let get = |n: &str| sys::get(n).and_then(|v| crate::lang::number(v.trim())).unwrap_or(0);
        let v = sum(&arg[2..], &get, &mut |n, v| {
            sys::set(n, Some(&format!("{v}")));
        });
        return match v {
            Some(v) => {
                if sh.at_prompt() {
                    sh.out(&format!("{v}"));
                }
                0
            }
            None => sh.wrong("Missing operand."),
        };
    }
    let ask = low.starts_with("/p");
    let text = if ask { arg[2..].trim_start() } else { arg };
    // SET "NAME=value": up to the last quote.
    let text = match text.strip_prefix('"') {
        Some(t) => t.rfind('"').map_or(t, |i| &t[..i]),
        None => text,
    };
    if let Some((name, value)) = text.split_once('=').filter(|(n, _)| !n.is_empty()) {
        if ask {
            sh.out(value);
            return match sys::read_line(sh.std[0]) {
                Some(v) if !v.is_empty() => done(sh, sys::set(name, Some(&v))),
                _ => 1,
            };
        }
        sys::set(name, (!value.is_empty()).then_some(value));
        return 0;
    }
    if text.starts_with('=') {
        return sh.wrong(SYNTAX);
    }
    let mut all: Vec<String> = sys::variables().into_iter().filter(|v| !v.starts_with('=') && v.to_lowercase().starts_with(&text.to_lowercase())).collect();
    all.sort_by_key(|v| v.to_lowercase());
    if all.is_empty() {
        return sh.wrong(&format!("Environment variable {text} not defined"));
    }
    sh.out(&all.iter().map(|v| format!("{v}\r\n")).collect::<String>());
    0
}

fn dir(sh: &mut Shell, names: &[String], on: &dyn Fn(&str) -> bool) -> i32 {
    let bare = on("b");
    let hidden = on("a") || on("ah");
    let (only_folders, only_files) = (on("ad") || on("a:d"), on("a-d") || on("a:-d"));
    let here = [String::from(".")];
    let mut found = false;
    for n in if names.is_empty() { &here[..] } else { names } {
        let whole = sys::full(n);
        let (folder, pattern) = if sys::is_folder(n) { (whole, String::from("*")) } else { let (f, p) = split(&whole); (String::from(f), String::from(p)) };
        let shown = if folder.len() > 3 { folder.trim_end_matches('\\') } else { &folder };
        for place in if on("s") { folders_under(shown) } else { alloc::vec![String::from(shown)] } {
            let list: Vec<sys::File> = sys::list(&sys::join(&place, &pattern))
                .into_iter()
                .filter(|f| (hidden || f.attributes & 6 == 0) && !(only_folders && !f.is_folder()) && !(only_files && f.is_folder()))
                .collect();
            if list.is_empty() && (on("s") || pattern != "*") {
                continue;
            }
            found = true;
            let mut out = String::new();
            if !bare {
                out.push_str(&format!(" Directory of {place}\r\n\r\n"));
            }
            for f in &list {
                if bare {
                    out.push_str(&if on("s") { sys::join(&place, &f.name) } else { f.name.clone() });
                    out.push_str("\r\n");
                    continue;
                }
                let size = if f.is_folder() { format!("{:<14}", "   <DIR>") } else { format!("{:>14}", grouped(f.size)) };
                out.push_str(&format!("{}  {}  {size} {}\r\n", sys::date(f.time), sys::time(f.time, false), f.name));
            }
            if !bare {
                let folders = list.iter().filter(|f| f.is_folder()).count();
                let bytes: u64 = list.iter().filter(|f| !f.is_folder()).map(|f| f.size).sum();
                out.push_str(&format!("{:16} File(s) {:>14} bytes\r\n{folders:16} Dir(s)  {:>14} bytes free\r\n", list.len() - folders, grouped(bytes), grouped(sys::free_space(&place))));
            }
            sh.out(&out);
        }
    }
    if found { 0 } else { sh.wrong("File Not Found") }
}
/// 1234567 as "1,234,567".
fn grouped(n: u64) -> String {
    let d = format!("{n}");
    let mut out = String::new();
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn start(sh: &mut Shell, rest: &str) -> i32 {
    // START ["title"] [/D folder] [/WAIT] [/B] ... what
    let mut rest = rest.trim_start();
    let (mut wait, mut same) = (false, false);
    if rest.starts_with('"') {
        // The first in quotes is a title, always.
        rest = rest[1..].split_once('"').map_or("", |r| r.1).trim_start();
    }
    let was = sys::folder();
    while rest.starts_with('/') {
        let end = rest.find([' ', '\t']).unwrap_or(rest.len());
        let word = rest[..end].to_ascii_lowercase();
        rest = rest[end..].trim_start();
        match word.as_str() {
            "/wait" | "/w" => wait = true,
            "/b" => same = true,
            "/d" => {
                let folder = words(rest).into_iter().next().unwrap_or_default();
                rest = rest[folder.len().min(rest.len())..].trim_start();
                if !sys::set_folder(&unquote(&folder)) {
                    return sh.wrong(NO_PATH);
                }
            }
            _ => {}
        }
    }
    let (name, args) = crate::lang::split_command(rest);
    let std = sh.std;
    let level = if name.is_empty() {
        let me = sys::own_path();
        done(sh, sys::start(&me, &format!("\"{me}\""), std, true).map(|p| sys::close(p.0)).is_some())
    } else {
        match sys::find_program(&name) {
            Some(p) => {
                let low = p.to_ascii_lowercase();
                let batch = low.ends_with(".bat") || low.ends_with(".cmd");
                let me = sys::own_path();
                let (path, line) = if batch { (me.clone(), format!("\"{me}\" /c \"\"{p}\"{args}\"")) } else { (p.clone(), format!("\"{p}\"{args}")) };
                match sys::start(&path, &line, std, !same && !sys::has_windows(&path)) {
                    Some((p, _)) if wait => sys::wait(p),
                    Some((p, _)) => {
                        sys::close(p);
                        0
                    }
                    None => sh.wrong(&sys::why(sys::last())),
                }
            }
            None => done(sh, sys::open_document(&name)),
        }
    };
    sys::set_folder(&was);
    level
}
