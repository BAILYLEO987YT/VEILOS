//! The Terminal's command line: who runs a line, a program named by its path,
//! and HELP laid out for the window. Text only, so tools/hosttests tests it.

use alloc::string::String;
use alloc::vec::Vec;

/// The first word of `line`, and what follows it. In quotes it may hold
/// spaces: `"/home/me/My App.exe" -v`.
pub fn split_first(line: &str) -> (&str, &str) {
    let line = line.trim();
    if let Some(quoted) = line.strip_prefix('"') {
        let (word, rest) = quoted.split_once('"').unwrap_or((quoted, ""));
        return (word, rest.trim());
    }
    match line.split_once(char::is_whitespace) {
        Some((word, rest)) => (word, rest.trim()),
        None => (line, ""),
    }
}

/// Does `word`, where a command is expected, name a file instead? No
/// command has a slash in it.
pub fn is_path(word: &str) -> bool {
    word.contains(['/', '\\'])
}

/// `word` without a Windows drive in front: `C:\a` is VEILOS's `\a`. None
/// for another drive, which VEILOS doesn't have.
pub fn without_drive(word: &str) -> Option<&str> {
    match word.as_bytes() {
        [c, b':', ..] if c.eq_ignore_ascii_case(&b'c') => Some(&word[2..]),
        [c, b':', ..] if c.is_ascii_alphabetic() => None,
        _ => Some(word),
    }
}

/// VEILOS's commands that only say something, and without words after them
/// change nothing: programs may have them run (nt/console.rs, VEIL_TERMINAL).
/// No others: a command acts as whoever is signed in, not as the program.
pub const TOLD: &[&str] = &[
    "PS", "WHOAMI", "UPTIME", "CPU", "SLOTS", "DISPLAYS", "USB", "DEVICES", "FREE", "NET", "PEERS", "BATTERY", "TEMPS",
    "THREADS",
];

/// The commands for files, which /SYSTEM/cmd.exe has too: it takes over
/// where these can't say what's meant (names with spaces, `*`, `>`).
const FILES: &[&str] = &["LS", "CAT", "HEAD", "MKDIR", "CP", "RM"];

/// Which words of a command (1: the first after it) are paths.
const PATHS: &[(&str, &[usize])] = &[
    ("LS", &[1]), ("CAT", &[1]), ("HEAD", &[1]), ("MKDIR", &[1]), ("CP", &[1, 2]), ("RM", &[1]),
    ("OWNER", &[1]), ("CHOWN", &[1]), ("GRANT", &[1]), ("DFSPUT", &[1]), ("DFSGET", &[3]),
];

/// Who runs a line typed in the Terminal.
#[derive(Debug, PartialEq)]
pub enum Runs {
    /// VEILOS, this command: the line with its paths made whole.
    Own(String),
    /// A path: a program or a file to open.
    Path,
    /// Windows' command language: /SYSTEM/cmd.exe.
    Shell,
    /// Nobody: the folder's name has a space, which this command can't take.
    Spaces,
}

/// Who runs `line`, typed in the folder `folder`. `known`: VEILOS's commands.
pub fn who_runs(line: &str, folder: &str, known: &[&str]) -> Runs {
    let line = line.trim();
    let name = line.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
    if name == "CLS" && name.len() == line.len() {
        return Runs::Own(String::from("CLEAR"));
    }
    if !known.contains(&name.as_str()) {
        let (word, _) = split_first(line);
        let low = word.to_ascii_lowercase();
        let batch = low.ends_with(".bat") || low.ends_with(".cmd");
        // (`dir/w` has a slash, and `cd..\\x`: neither names a file.)
        let whole = word.starts_with(['/', '\\', '.']) || line.starts_with('"') || without_drive(word) != Some(word);
        return if is_path(word) && whole && !batch && !joins(line) { Runs::Path } else { Runs::Shell };
    }
    let words: Vec<&str> = line.split_whitespace().collect();
    let shell = match name.as_str() {
        "ECHO" => true,
        n if FILES.contains(&n) => joins(line) || line.contains(['"', '*', '?', '\\', ':']) || folder.contains(char::is_whitespace),
        // (Only these: another's words may be a password.)
        n if TOLD.contains(&n) => joins(line),
        _ => false,
    };
    if shell {
        return Runs::Shell;
    }
    if name == "LS" && words.len() == 1 {
        return Runs::Own(alloc::format!("LS {}", folder));
    }
    let Some((_, which)) = PATHS.iter().find(|(n, _)| *n == name) else { return Runs::Own(String::from(line)) };
    if folder == "/" || !which.iter().any(|i| words.get(*i).is_some_and(|w| !w.starts_with('/'))) {
        return Runs::Own(String::from(line));
    }
    if folder.contains(char::is_whitespace) {
        return Runs::Spaces;
    }
    let all: Vec<String> = words.iter().enumerate().map(|(i, w)| if which.contains(&i) { in_folder(w, folder) } else { String::from(*w) }).collect();
    Runs::Own(all.join(" "))
}

/// Does `line` have something only the command language knows: a variable, or
/// outside quotes a pipe, a file to write to, or a second command?
fn joins(line: &str) -> bool {
    let mut quoted = false;
    line.chars().any(|c| {
        quoted ^= c == '"';
        c == '%' || (!quoted && matches!(c, '|' | '<' | '>' | '&' | '^'))
    })
}

/// `path`, from `folder` unless it's whole.
pub fn in_folder(path: &str, folder: &str) -> String {
    if path.starts_with(['/', '\\']) {
        return String::from(path);
    }
    alloc::format!("{}/{}", folder.trim_end_matches('/'), path)
}

/// HELP: what each group of commands is called, and its commands.
pub const HELP: &[(&str, &[&str])] = &[
    ("Files", &[
        "LS [path]",
        "CAT [file]",
        "HEAD [file]",
        "MKDIR [dir]",
        "CP [from] [to]",
        "RM [file]",
        "PWD",
        "CD [folder]",
        "ZIP <archive> <file or folder>...",
        "UNZIP [-L|-T|-O] <archive> [folder]",
    ]),
    ("Disks", &[
        "VOLUME",
        "VOLUME <path> WRITE ON|OFF (exFAT sticks; administrators)",
    ]),
    ("Procs", &[
        "PS",
        "KILL [pid]",
        "CAPS [pid]",
        "RUN [SECURITY|PERFORMANCE] <program> [args]",
    ]),
    ("Programs", &[
        "A program's path starts it: /home/you/setup.exe",
        "In quotes if it has spaces: \"/home/you/My App.exe\"",
    ]),
    ("Windows", &[
        "DIR", "COPY", "MOVE", "DEL", "REN", "TYPE", "SET", "START", "WHERE",
        "FOR", "IF", "CALL", "a.bat",
        "a | b, a > file, a & b, a && b, %NAME%",
        "CMD /C HELP says what each does",
    ]),
    ("HW", &[
        "DEVICES",
        "USB",
        "INSTALL",
        "UPDATE",
        "DISPLAYS",
        "SLOTS",
        "WORKERS",
        "GPUTEST",
        "SOUND [volume|TEST|OUTPUT]",
        "BT [SCAN|PAIR|PLAY|STOP]",
        "CPU",
        "CPU MODE EFFICIENT|BALANCED|PERFORMANCE",
        "CPU WHY",
    ]),
    ("Apps", &[
        "PKG [LIST]",
        "PKG INFO|INSTALL <file.vpk>",
        "PKG REMOVE <app id> [ALL]",
        "PKG FORGET <app id>",
    ]),
    ("Browser", &[
        "BROWSER [CHECK|GET|CANCEL|REMOVE|OPEN] (Brave, from its maker)",
    ]),
    ("Debug", &[
        "TRACE [n]",
        "PROFILE [START|STOP|REPORT]",
        "DBG [ATTACH|BP] [pid/addr]",
    ]),
    ("Policy", &[
        "POLICY",
        "POLICY SET [profile] [pid]",
        "MODE [SECURITY|PERFORMANCE|APP pid SECURITY|PERFORMANCE|FOLLOW|DONE]",
    ]),
    ("Firewall", &[
        "FIREWALL",
        "FIREWALL ALLOW|DENY IN|OUT|BOTH TCP|UDP|ANY port|ANY [program.exe]",
        "FIREWALL REMOVE n",
    ]),
    ("SDK", &[
        "SDK INFO",
        "SDK CALLS",
        "APPLOG [app]",
        "APPUI [RELOAD app]",
        "HW [APPS|SIMULATE cpus|OFF] (native apps' log, windows, CPUs)",
    ]),
    ("Tests", &[
        "FUZZ [KERNEL|SYSCALL]",
        "AUDIT",
        "STRESS DRIVERS",
    ]),
    ("Dist", &[
        "UPDATE [disk|STATUS]",
        "DOCS [LIST|READ path]",
    ]),
    ("Users", &[
        "WHOAMI",
        "USERS",
        "USERADD",
        "USERDEL",
        "USERMOD",
        "PASSWD",
        "UNLOCK",
        "GUEST ON|OFF",
        "ELEVATE",
        "SIGNIN",
        "LOGOUT",
    ]),
    ("Owners", &[
        "OWNER <path>",
        "CHOWN <path> <user|SHARED|SYSTEM>",
        "GRANT <path> <user> <R|RW|NONE>",
    ]),
    ("Keys", &[
        "KEYS STATUS",
        "KEYS RECOVERY ON|OFF",
        "KEYS ADMINSLOT ON|OFF",
        "KEYS RECOVER",
        "KEYS RELINK",
    ]),
    ("Vaults", &[
        "VAULT",
        "VAULT BIND <app id> <exe>",
        "VAULT DELETE <app id> CONFIRM",
    ]),
    ("Util", &[
        "ECHO",
        "DATE [SET]",
        "TZ [LIST|SET|AUTO|RTC]",
        "KEYBOARD [LIST|SET|NEXT|SIGNIN]",
        "UPTIME",
        "CPU",
        "FREE",
        "COUNTERS",
        "NET [STATUS|SET|DNS]",
        "PEERS",
        "DMESG [text]",
    ]),
    ("Wi-Fi", &[
        "WIFI [STATUS|UP|SCAN]",
        "WIFI CONNECT <ssid> [password]",
        "WIFI HIDDEN <ssid> [password] (one that doesn't say its name)",
        "WIFI DISCONNECT",
    ]),
    ("Power", &[
        "REBOOT",
        "REBOOT [ACPI|CF9|KBD|TRIPLE] (one reset method, to check a machine)",
        "SLEEP",
        "SLEEP STATUS",
        "SLEEP INPUT [ON|KEYBOARD|OFF]",
        "SLEEP TEST",
        "BATTERY",
        "TEMPS [SAVE]",
        "BRIGHTNESS [5-100]",
        "RECOVERY",
        "RECOVERY SAFE (restart in safe mode)",
        "RECOVERY DRIVERS",
        "RECOVERY DRIVER <name> ON|OFF",
    ]),
    ("Mesh", &[
        "PING [ip]",
        "EXEC [id/alias] [cmd] [args]",
        "DFSGET [id/alias] [path] [local]",
        "DFSPUT [local] [id/alias] [path] (see PEERS for aliases like peer1)",
        "MESH [STATUS]",
        "MESH PAIR [peerN|ip]",
        "MESH PAIR CONFIRM|CANCEL",
        "MESH PAIRED",
        "MESH UNPAIR [fingerprint]",
        "MESH RESET",
        "MESH SYNC [ON|OFF]",
        "MESH ROLE [role] [node]",
        "MESH LINK [hub|CONTROLLER] [node]",
        "MESH SHARE [ASK|ALL|OFF]",
        "MESH GAIN [ANY|percent]",
        "MESH ALLOW [app id] [ONCE]",
        "MESH DENY <app id>",
    ]),
    ("Offload", &[
        "THREADS",
        "BROKER STATUS",
        "CHECKPOINT LIST",
        "OFFLOAD <peer> <cmd>",
        "CAPSULE TEST",
        "MESH_OFFLOAD_APPROVE <job_hex>",
        "MESH_OFFLOAD_DENY <job_hex>",
    ]),
    ("UI", &[
        "OPEN [TERMINAL|EXPLORER|LAUNCHER]",
        "CLEAR",
        "EXIT",
    ]),
    ("Editing", &[
        "Up/Down earlier commands",
        "Tab completes",
        "Left/Right, Home/End, Ctrl+arrows",
        "Esc clears",
    ]),
];

/// The width HELP is laid out for where the window's isn't known.
pub const HELP_COLS: usize = 56;

/// Where the commands start, right of their group's name.
const INDENT: usize = 11;

/// HELP in lines of at most `cols` characters. A command stays in one piece
/// if a line has room for it; a longer one goes on at a space, or after a
/// `|` between its choices.
pub fn help(cols: usize) -> Vec<String> {
    let cols = cols.max(INDENT + 20);
    let mut out = Vec::new();
    for l in wrap("VEILOS shell commands (type them in any case):", cols) {
        out.push(l);
    }
    for (group, commands) in HELP {
        let mut line = alloc::format!(" {:<w$}", alloc::format!("{}:", group), w = INDENT - 1);
        let mut empty = true;
        for command in *commands {
            for (i, part) in wrap(command, cols - INDENT).into_iter().enumerate() {
                let gap = if empty { 0 } else { 2 };
                if i > 0 || line.len() + gap + part.len() > cols {
                    if !empty {
                        out.push(core::mem::replace(&mut line, " ".repeat(INDENT)));
                    }
                } else {
                    line.push_str(&" ".repeat(gap));
                }
                line.push_str(&part);
                empty = false;
            }
        }
        out.push(line);
    }
    out
}

/// `text` in pieces of at most `width` characters (ASCII).
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while rest.len() > width {
        let at = rest[..width + 1].rfind(' ').filter(|&i| i > 0)
            .or_else(|| rest[..width].rfind('|').map(|i| i + 1))
            .unwrap_or(width);
        out.push(String::from(rest[..at].trim_end()));
        rest = rest[at..].trim_start();
    }
    out.push(String::from(rest));
    out
}
