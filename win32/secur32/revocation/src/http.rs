//! Fetching over plain HTTP. Only http: addresses, also after a redirect: an
//! https: one would need the check being made here for its own connection.
//! What's fetched is signed, so plain HTTP is enough (RFC 5280, section 8).

use crate::{Env, NoAnswer};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

const REDIRECTS: usize = 3;
const HEAD_MAX: usize = 16 << 10;

struct Url {
    host: String,
    port: u16,
    path: String,
}

fn parse(url: &str) -> Option<Url> {
    // These come from certificates and go into a request: nothing that could
    // end a line or a word.
    if url.len() > 2048 || !url.bytes().all(|b| (0x21..0x7F).contains(&b)) {
        return None;
    }
    if !url.get(..7)?.eq_ignore_ascii_case("http://") {
        return None;
    }
    let rest = url[7..].split('#').next()?;
    let at = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(at);
    let (host, port) = match authority.split_once(':') {
        Some((h, "")) => (h, 80),
        Some((h, p)) if p.bytes().all(|b| b.is_ascii_digit()) => (h, p.parse().ok()?),
        Some(_) => return None,
        None => (authority, 80),
    };
    if host.is_empty() || port == 0 || !host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')) {
        return None;
    }
    let path = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
    Some(Url { host: host.to_string(), port, path })
}

struct Head {
    status: u16,
    /// Where the body starts.
    body: usize,
    length: Option<usize>,
    chunked: bool,
    location: Option<String>,
}

fn head(d: &[u8]) -> Option<Head> {
    let end = d.windows(4).take(HEAD_MAX).position(|w| w == b"\r\n\r\n")?;
    let text = core::str::from_utf8(&d[..end]).ok()?;
    let mut lines = text.split("\r\n");
    let mut first = lines.next()?.split(' ');
    if !first.next()?.starts_with("HTTP/1.") {
        return None;
    }
    let mut h = Head { status: first.next()?.parse().ok()?, body: end + 4, length: None, chunked: false, location: None };
    for l in lines {
        let (k, v) = l.split_once(':')?;
        let v = v.trim();
        if k.eq_ignore_ascii_case("content-length") {
            h.length = Some(v.parse().ok()?);
        } else if k.eq_ignore_ascii_case("transfer-encoding") {
            if !v.eq_ignore_ascii_case("chunked") {
                return None;
            }
            h.chunked = true;
        } else if k.eq_ignore_ascii_case("location") {
            h.location = Some(v.to_string());
        }
    }
    Some(h)
}

/// A chunked body put together; None while the last chunk isn't there.
fn unchunk(mut d: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let eol = d.windows(2).position(|w| w == b"\r\n")?;
        let size = core::str::from_utf8(&d[..eol]).ok()?.split(';').next()?.trim();
        let n = usize::from_str_radix(size, 16).ok()?;
        d = &d[eol + 2..];
        if n == 0 {
            return Some(out);
        }
        out.extend_from_slice(d.get(..n)?);
        d = d.get(n..)?.strip_prefix(b"\r\n")?;
    }
}

/// How much a chunked body has so far, without copying it: whether the last
/// chunk has come.
fn chunks_done(mut d: &[u8]) -> bool {
    loop {
        let Some(eol) = d.iter().take(64).position(|&b| b == b'\r') else { return false };
        let size = core::str::from_utf8(&d[..eol]).unwrap_or("").split(';').next().unwrap_or("").trim();
        // Not a size: no use reading on; unchunk will refuse it.
        let Ok(n) = usize::from_str_radix(size, 16) else { return true };
        if n == 0 {
            return true;
        }
        match n.checked_add(eol + 4).and_then(|n| d.get(n..)) {
            Some(rest) => d = rest,
            None => return false,
        }
    }
}

fn enough(d: &[u8]) -> bool {
    match head(d) {
        None => d.len() > HEAD_MAX,
        Some(h) if h.chunked => chunks_done(&d[h.body..]),
        Some(h) => h.length.is_some_and(|n| d.len() - h.body >= n),
    }
}

/// GET `url`, or POST `post` to it (an OCSP request): the body of a 200, at
/// most `limit` bytes, before `deadline` (the environment's milliseconds).
pub fn fetch(url: &str, post: Option<&[u8]>, limit: usize, deadline: u64, env: &dyn Env) -> Result<Vec<u8>, NoAnswer> {
    let mut url = parse(url).ok_or(NoAnswer::Address)?;
    for _ in 0..=REDIRECTS {
        let port = if url.port == 80 { String::new() } else { format!(":{}", url.port) };
        let mut request = format!("{} {} HTTP/1.1\r\nHost: {}{port}\r\nUser-Agent: VEILOS\r\nAccept: */*\r\nConnection: close\r\n", if post.is_some() { "POST" } else { "GET" }, url.path, url.host).into_bytes();
        if let Some(p) = post {
            request.extend(format!("Content-Type: application/ocsp-request\r\nContent-Length: {}\r\n", p.len()).into_bytes());
        }
        request.extend(b"\r\n");
        request.extend(post.unwrap_or_default());

        let left = deadline.saturating_sub(env.millis());
        if left == 0 {
            return Err(NoAnswer::Unreachable);
        }
        let d = env.exchange(&url.host, url.port, &request, &enough, limit + HEAD_MAX, left).map_err(|_| NoAnswer::Unreachable)?;
        let h = head(&d).ok_or(NoAnswer::Http(0))?;
        match h.status {
            200 => {
                let body = &d[h.body..];
                let body = if h.chunked {
                    unchunk(body).ok_or(NoAnswer::Http(200))?
                } else {
                    match h.length {
                        // Cut short.
                        Some(n) => body.get(..n).ok_or(NoAnswer::Http(200))?.to_vec(),
                        None => body.to_vec(),
                    }
                };
                return if body.len() > limit { Err(NoAnswer::Http(200)) } else { Ok(body) };
            }
            301 | 302 | 303 | 307 | 308 => {
                let to = h.location.ok_or(NoAnswer::Http(h.status))?;
                let to = if to.starts_with('/') && !to.starts_with("//") { format!("http://{}{port}{to}", url.host) } else { to };
                url = parse(&to).ok_or(NoAnswer::Address)?;
            }
            s => return Err(NoAnswer::Http(s)),
        }
    }
    Err(NoAnswer::Http(302))
}
