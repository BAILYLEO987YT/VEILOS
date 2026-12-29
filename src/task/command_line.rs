//! The Terminal's command line: a program named by its path, and HELP laid
//! out for the window. Text only, so tools/hosttests tests it.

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
        "TZ [LIST|SET|RTC]",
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
