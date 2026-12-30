//! What a release says about itself (tools/mkupdate.py writes it), and who
//! signed it.
//!
//! VEILOS-update.txt, beside VEILOS.zip in the release:
//!
//! ```text
//! VEILOS UPDATE 1
//! commit=a5d6812           the commit it was built from
//! built=1766500000         that commit's time (Unix): newer builds have a later one
//! date=2026-12-23
//! file=VEILOS-update-a5d6812.zip
//! size=25000000            bytes to download
//! unpacked=46000000        and unpacked
//! sha256=<hex>             of the file
//! channel=test             only in a test build's, which nobody gets unasked
//! ```
//!
//! VEILOS-update.sig, once the owner has made a release key (off until then:
//! root_key.txt holds no key):
//!
//! ```text
//! VEILOS SIGNATURE 1
//! key=<hex>                the release key, which CI holds
//! until=<unix>             and until when it may sign
//! root=<hex>               the offline root key's signature on those two
//! sig=<hex>                the release key's signature on VEILOS-update.txt
//! ```

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// The public half of the owner's offline root key (64 hex digits on a line
/// of its own), or no such line: releases aren't signed yet.
const ROOT_KEY: &str = include_str!("root_key.txt");

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Manifest {
    pub commit: String,
    pub built: u64,
    pub date: String,
    pub file: String,
    pub size: u64,
    pub unpacked: u64,
    pub sha256: [u8; 32],
    /// A test build, not a release.
    pub test: bool,
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{:02x}", b)).collect()
}

pub fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    let s = s.as_bytes();
    if s.len() != N * 2 {
        return None;
    }
    let mut out = [0; N];
    for (i, o) in out.iter_mut().enumerate() {
        let d = |c: u8| (c as char).to_digit(16);
        *o = (d(s[2 * i])? * 16 + d(s[2 * i + 1])?) as u8;
    }
    Some(out)
}

fn field<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix('=')).map(str::trim)
}

impl Manifest {
    pub fn parse(bytes: &[u8]) -> Result<Manifest, String> {
        const LARGEST: u64 = 1 << 30;
        let text = core::str::from_utf8(bytes).map_err(|_| "the release's description isn't text")?;
        match text.lines().next().map(str::trim) {
            Some("VEILOS UPDATE 1") => {}
            Some(l) if l.starts_with("VEILOS UPDATE ") => return Err("the release needs a newer VEILOS to update to it: install it from a stick (UPDATE <disk>)".into()),
            _ => return Err("the server's file doesn't describe a VEILOS release".into()),
        }
        let get = |n: &str| field(text, n).ok_or_else(|| format!("the release's description has no {}", n));
        let num = |n: &str| get(n)?.parse::<u64>().map_err(|_| format!("the release's {} isn't a number", n));
        let m = Manifest {
            commit: get("commit")?.into(),
            built: num("built")?,
            date: get("date")?.into(),
            file: get("file")?.into(),
            size: num("size")?,
            unpacked: num("unpacked")?,
            sha256: unhex(get("sha256")?).ok_or("the release's sha256 isn't one")?,
            test: match field(text, "channel") {
                None => false,
                Some("test") => true,
                Some(c) => return Err(format!("the release is of a kind this VEILOS doesn't know ({})", c)),
            },
        };
        let plain = |s: &str, extra: &str| !s.is_empty() && s.len() <= 80 && s.chars().all(|c| c.is_ascii_alphanumeric() || extra.contains(c));
        if !plain(&m.commit, "") || m.commit.len() > 20 || !plain(&m.date, "-") || !plain(&m.file, "-._") {
            return Err("the release's description has a name that can't be used".into());
        }
        if m.size == 0 || m.size > LARGEST || m.unpacked > LARGEST {
            return Err("the release's size can't be right".into());
        }
        Ok(m)
    }
}

/// The root key built in, if there is one. VEILOS_TEST_ROOT_KEY, set while
/// building, stands in for root_key.txt's: tools/update_test's throwaway key,
/// or "none", for a VEILOS from before signing.
pub fn root_key() -> Option<[u8; 32]> {
    if let Some(k) = option_env!("VEILOS_TEST_ROOT_KEY") {
        if k == "none" {
            return None;
        }
        // Never fall back: a mistake in a test must not build an unsigned one.
        return Some(unhex(k).expect("VEILOS_TEST_ROOT_KEY isn't 64 hex digits"));
    }
    ROOT_KEY.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).find_map(unhex)
}

/// Is `sig` the release key's signature on `manifest`, and `root`'s on the
/// release key? `now`: Unix time.
pub fn check_signature(root: &[u8; 32], manifest: &[u8], sig: &[u8], now: Option<u64>) -> Result<(), String> {
    use ed25519_dalek::{Signature, VerifyingKey};
    let text = core::str::from_utf8(sig).map_err(|_| "the release's signature isn't text")?;
    if text.lines().next().map(str::trim) != Some("VEILOS SIGNATURE 1") {
        return Err("the release's signature is of a kind this VEILOS doesn't know".into());
    }
    let bad = || String::from("the release's signature is incomplete");
    let key_text = field(text, "key").ok_or_else(bad)?;
    let until_text = field(text, "until").ok_or_else(bad)?;
    let key: [u8; 32] = unhex(key_text).ok_or_else(bad)?;
    let until: u64 = until_text.parse().map_err(|_| bad())?;
    let by_root: [u8; 64] = field(text, "root").and_then(unhex).ok_or_else(bad)?;
    let by_key: [u8; 64] = field(text, "sig").and_then(unhex).ok_or_else(bad)?;

    let verify = |key: &[u8; 32], message: &[u8], sig: &[u8; 64]| {
        VerifyingKey::from_bytes(key).is_ok_and(|k| k.verify_strict(message, &Signature::from_bytes(sig)).is_ok())
    };
    // Each kind of message starts with its own words, so that one can't be
    // passed off as the other.
    let grant = format!("VEILOS release key v1\nkey={}\nuntil={}\n", key_text, until_text);
    if !verify(root, grant.as_bytes(), &by_root) {
        return Err("the release is signed with a key VEILOS's owner didn't approve".into());
    }
    match now {
        Some(t) if t <= until => {}
        Some(_) => return Err("the release is signed with a key that has expired (or this PC's clock is wrong)".into()),
        None => return Err("the clock can't be read, so the release's signature can't be checked".into()),
    }
    let mut message = Vec::from(&b"VEILOS update manifest v1\n"[..]);
    message.extend_from_slice(manifest);
    if !verify(&key, &message, &by_key) {
        return Err("the release's signature is wrong: it was changed after it was signed".into());
    }
    Ok(())
}
