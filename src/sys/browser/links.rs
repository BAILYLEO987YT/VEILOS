//! What opens a web link: the browser VEILOS got, as Windows' registry says it.
//!
//! A program that has a link opened (ShellExecute; VS Code to sign in, a "Help"
//! or "Website" in a menu) gets what `HKCR\http` and `HKCR\https` name. A
//! browser's own installer writes them; Brave comes without one, so this does.
//! Another browser's are left as they are.

use alloc::format;
use alloc::vec::Vec;

use crate::nt::registry::{kernel_delete, kernel_get, kernel_key, kernel_set};

const SCHEMES: [(&str, &str); 2] = [("http", "URL:HyperText Transfer Protocol"), ("https", "URL:HyperText Transfer Protocol with Privacy")];
/// The whole rest of the line is the one argument, whatever is in the link:
/// how Chromium's own installer writes it.
const COMMAND: &str = r#""C:\Program Files\Brave\brave.exe" --single-argument %1"#;
const REG_SZ: u32 = 1;

fn text(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(|c| c.to_le_bytes()).collect()
}

/// Web links open in Brave, now that it's there; or no more.
pub fn set(there: bool) {
    for (scheme, what) in SCHEMES {
        let class = format!(r"HKLM\SOFTWARE\Classes\{}", scheme);
        let command = format!(r"{}\shell\open\command", class);
        let now = kernel_get(&command, "").map(|(_, data)| data).filter(|d| d.iter().any(|&b| b != 0));
        let ours = now.as_ref().is_some_and(|d| *d == text(COMMAND));
        if there && now.is_none() {
            kernel_key(&command, true);
            kernel_set(&class, "", REG_SZ, text(what));
            kernel_set(&class, "URL Protocol", REG_SZ, text(""));
            kernel_set(&command, "", REG_SZ, text(COMMAND));
        } else if !there && ours {
            for key in [command, format!(r"{}\shell\open", class), format!(r"{}\shell", class), class] {
                let _: bool = kernel_delete(&key, None);
            }
        }
    }
}
