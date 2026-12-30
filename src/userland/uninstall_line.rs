//! What an installer registered to remove its program (the registry's
//! UninstallString): which program that is and what to pass it. Written many
//! ways: quoted or not, with spaces in the path, by name alone.

use alloc::format;
use alloc::string::String;

/// The program `line` runs, as `find` knows it (None: there's no such
/// program), and its arguments.
pub fn split(line: &str, find: &dyn Fn(&str) -> Option<String>) -> Option<(String, String)> {
    let line = line.trim();
    let (program, rest) = match line.strip_prefix('"') {
        Some(r) => {
            let (name, rest) = r.split_once('"')?;
            (named(name, find)?, rest)
        }
        // Without quotes a path with spaces in it ends where a program does.
        // Only a whole ".exe" counts first, so that "C:\Program Files\..."
        // never starts a C:\Program.exe somebody put there.
        None => {
            let ends = || line.char_indices().filter(|(_, c)| c.is_whitespace()).map(|(i, _)| i).chain([line.len()]);
            let whole = ends().filter(|&i| ends_in_exe(&line[..i])).find_map(|i| Some((named(&line[..i], find)?, &line[i..])));
            match whole {
                Some(w) => w,
                // Without ".exe" either: the arguments have to look like some.
                None => ends().filter(|&i| !ends_in_exe(&line[..i]) && matches!(line[i..].trim_start().chars().next(), None | Some('/' | '-')))
                    .find_map(|i| Some((find(&format!("{}.exe", &line[..i]))?, &line[i..])))?,
            }
        }
    };
    Some((program, for_removal(line, rest.trim())))
}

fn ends_in_exe(s: &str) -> bool {
    s.len() > 4 && s.is_char_boundary(s.len() - 4) && s[s.len() - 4..].eq_ignore_ascii_case(".exe")
}

fn named(name: &str, find: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    find(name).or_else(|| if ends_in_exe(name) { None } else { find(&format!("{}.exe", name)) })
}

/// Many packages register "MsiExec.exe /I{code}", which asks what to change:
/// Settings' Remove means /X, as on Windows.
fn for_removal(line: &str, args: &str) -> String {
    let msi = line.to_ascii_lowercase().contains("msiexec");
    match args.get(..2) {
        Some(i) if msi && i.eq_ignore_ascii_case("/i") && args[2..].trim_start().starts_with('{') => format!("/X{}", args[2..].trim_start()),
        _ => String::from(args),
    }
}

/// Is a program or shortcut of this name for removing something
/// ("Uninstall Foo.lnk", "unins000.exe", "uninst.exe")?
pub fn is_uninstaller(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.contains("uninstall") || name.starts_with("uninst") || name.strip_prefix("unins").is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()))
}
