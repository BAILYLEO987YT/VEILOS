//! HTTPS for the kernel's own use (online updates, sys/update, and getting a
//! browser, sys/browser).
//!
//! GET over HTTP/1.1 and TLS 1.3, with the server's certificate checked:
//! rustls does the protocol, rustls-webpki the chain up to one of Mozilla's
//! root certificates (or, for a server the administrator named, a CA they
//! gave), the names, the validity dates and the CA constraints, and
//! revocation.rs asks whether any of the chain was revoked (what no answer
//! means is the caller's `Policy`). A connection that fails any of it carries
//! nothing.
//!
//! This doesn't use net/tls.rs, which verifies no certificate.
//!
//! Everything here waits by giving the CPU away: call it on a kernel thread
//! of its own, holding no lock.

mod crypto;
mod revocation;
pub use veil_revocation::Policy;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use rustls::client::UnbufferedClientConnection;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::unbuffered::{ConnectionState, EncodeError, EncryptError, UnbufferedStatus};
use rustls::{ClientConfig, RootCertStore};
use smoltcp::iface::SocketHandle;
use smoltcp::socket::{dns, tcp};
use smoltcp::wire::{IpAddress, IpEndpoint, Ipv4Address};

use crate::net::network::{self, NetworkStack, NETWORK};
use crate::sched::kthread;

const REDIRECTS: usize = 6;
const CONNECT_MS: u64 = 20_000;
const DNS_MS: u64 = 15_000;
/// Nothing at all from the server for this long: the connection is dead.
const SILENCE_MS: u64 = 30_000;
const RECEIVE_BUFFER: usize = 256 * 1024;
const SEND_BUFFER: usize = 16 * 1024;
const HEADERS_MAX: usize = 32 * 1024;
/// More TLS bytes than this without a whole record: not TLS.
const TLS_MAX: usize = 128 * 1024;

#[derive(Debug, Clone)]
pub enum Error {
    /// No way to the server, or the connection ended early. Worth another try.
    Network(String),
    /// The server isn't who it should be, or TLS failed. Not worth one.
    Tls(String),
    /// What it answered can't be used.
    Http(String),
    /// The caller asked to stop.
    Stopped,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::Network(s) | Error::Tls(s) | Error::Http(s) => f.write_str(s),
            Error::Stopped => f.write_str("stopped"),
        }
    }
}

type Res<T> = Result<T, Error>;

fn net<T>(s: impl Into<String>) -> Res<T> {
    Err(Error::Network(s.into()))
}

fn http<T>(s: impl Into<String>) -> Res<T> {
    Err(Error::Http(s.into()))
}

// -----| the clock |-----

/// UTC from the clock chip: certificates are only good between two dates.
#[derive(Debug)]
struct Clock;

/// The Unix time now.
pub fn unix_now() -> Option<u64> {
    /// The kernel's clock counts from 1601 (as Windows'), Unix time from 1970.
    const SINCE_1601: i64 = 11_644_473_600;
    let local = crate::vsh::shell::wall_clock_cached()?;
    let utc = crate::sys::timezone::local_to_utc(crate::sys::timezone::secs_of(&local));
    u64::try_from(utc - SINCE_1601).ok()
}

impl rustls::time_provider::TimeProvider for Clock {
    fn current_time(&self) -> Option<UnixTime> {
        unix_now().map(|s| UnixTime::since_unix_epoch(core::time::Duration::from_secs(s)))
    }
}

/// Whom to believe.
pub struct Trust(Arc<ClientConfig>);

impl Trust {
    /// Mozilla's root certificates, or only `ca` (DER) if there is one.
    pub fn new(ca: Option<&[u8]>, policy: Policy) -> Res<Trust> {
        let mut roots = RootCertStore::empty();
        match ca {
            Some(der) => roots.add(CertificateDer::from(der.to_vec())).map_err(|e| Error::Tls(format!("the CA certificate can't be used: {:?}", e)))?,
            None => roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned()),
        }
        let config = ClientConfig::builder_with_details(crypto::provider(), Arc::new(Clock))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| Error::Tls(format!("{}", e)))?
            .dangerous()
            .with_custom_certificate_verifier(revocation::Verifier::new(roots, policy).map_err(Error::Tls)?)
            .with_no_client_auth();
        Ok(Trust(Arc::new(config)))
    }
}

// -----| waiting |-----

fn now() -> u64 {
    crate::arch::time::now_ms()
}

/// Let the network move, and everyone else run.
pub(crate) fn pause() {
    network::poll();
    kthread::prepare_block();
    kthread::block(Some(crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed) + 1));
}

pub(crate) fn with<T>(f: impl FnOnce(&mut NetworkStack) -> T) -> Res<T> {
    match NETWORK.lock().as_mut() {
        Some(n) => Ok(f(n)),
        None => net("VEILOS isn't connected to a network"),
    }
}

pub(crate) fn resolve(host: &str) -> Res<Vec<Ipv4Address>> {
    if let Some(ip) = crate::net::netconfig::parse_ip(host) {
        return Ok(vec![ip]);
    }
    let started = with(|n| {
        let h = n.dns_socket();
        let cx = n.iface.context();
        n.sockets.get_mut::<dns::Socket>(h).start_query(cx, host, smoltcp::wire::DnsQueryType::A).map(|q| (h, q))
    })?;
    let Ok((h, query)) = started else { return net(format!("couldn't ask for the address of {}", host)) };
    let end = now() + DNS_MS;
    loop {
        match with(|n| n.sockets.get_mut::<dns::Socket>(h).get_query_result(query))? {
            Ok(found) => {
                let v4: Vec<Ipv4Address> = found.iter().filter_map(|a| if let IpAddress::Ipv4(v) = a { Some(*v) } else { None }).collect();
                return if v4.is_empty() { net(format!("{} has no IPv4 address", host)) } else { Ok(v4) };
            }
            Err(dns::GetQueryResultError::Pending) if now() < end => pause(),
            Err(dns::GetQueryResultError::Pending) => {
                let _ = with(|n| n.sockets.get_mut::<dns::Socket>(h).cancel_query(query));
                return net(format!("no answer to the address of {}: is the network connected?", host));
            }
            Err(_) => return net(format!("no such server: {}", host)),
        }
    }
}

// -----| TCP |-----

struct Tcp(SocketHandle);

impl Tcp {
    fn connect(ip: Ipv4Address, port: u16) -> Res<Tcp> {
        Tcp::connect_until(ip, port, now() + CONNECT_MS)
    }

    fn connect_until(ip: Ipv4Address, port: u16, end: u64) -> Res<Tcp> {
        use crate::net::network::{program_allowed, Direction, SocketProto};
        if !program_allowed(0, "veilos-update", Direction::Outbound, SocketProto::Tcp, port) {
            return net("the firewall doesn't let VEILOS connect");
        }
        let started = with(|n| {
            let mut s = tcp::Socket::new(tcp::SocketBuffer::new(vec![0; RECEIVE_BUFFER]), tcp::SocketBuffer::new(vec![0; SEND_BUFFER]));
            s.set_timeout(Some(smoltcp::time::Duration::from_millis(SILENCE_MS)));
            let h = n.sockets.add(s);
            let local = crate::net::distributed::next_ephemeral_port();
            let to = IpEndpoint::new(IpAddress::Ipv4(ip), port);
            match n.sockets.get_mut::<tcp::Socket>(h).connect(n.iface.context(), to, local) {
                Ok(()) => Some(h),
                Err(_) => {
                    n.sockets.remove(h);
                    None
                }
            }
        })?;
        let Some(h) = started else { return net(format!("couldn't connect to {}", ip)) };
        let t = Tcp(h);
        loop {
            match with(|n| n.sockets.get_mut::<tcp::Socket>(h).state())? {
                tcp::State::Established | tcp::State::CloseWait => return Ok(t),
                tcp::State::Closed => return net(format!("{} refused the connection", ip)),
                _ if now() >= end => return net(format!("no answer from {}", ip)),
                _ => pause(),
            }
        }
    }

    fn send(&self, mut data: &[u8]) -> Res<()> {
        let mut end = now() + SILENCE_MS;
        while !data.is_empty() {
            match with(|n| n.sockets.get_mut::<tcp::Socket>(self.0).send_slice(data))? {
                Ok(0) if now() >= end => return net("the server stopped listening"),
                Ok(0) => pause(),
                Ok(n) => {
                    data = &data[n..];
                    end = now() + SILENCE_MS;
                }
                Err(_) => return net("the connection was closed"),
            }
        }
        network::poll();
        Ok(())
    }

    /// Append what has come to `into`: how much, 0 at the end.
    fn receive(&self, into: &mut Vec<u8>, stop: &dyn Fn() -> bool) -> Res<usize> {
        let end = now() + SILENCE_MS;
        loop {
            if stop() {
                return Err(Error::Stopped);
            }
            network::poll();
            let got = with(|n| {
                let s = n.sockets.get_mut::<tcp::Socket>(self.0);
                match s.recv(|b| (b.len().min(32 * 1024), b[..b.len().min(32 * 1024)].to_vec())) {
                    Ok(v) if v.is_empty() => if s.may_recv() { Some(Vec::new()) } else { None },
                    Ok(v) => Some(v),
                    Err(_) => None,
                }
            })?;
            match got {
                None => return Ok(0),
                Some(v) if !v.is_empty() => {
                    into.extend_from_slice(&v);
                    kthread::yield_if_slice_used(5);
                    return Ok(v.len());
                }
                Some(_) if now() >= end => return net("the server stopped sending"),
                Some(_) => pause(),
            }
        }
    }
}

impl Drop for Tcp {
    fn drop(&mut self) {
        if let Some(n) = NETWORK.lock().as_mut() {
            n.sockets.get_mut::<tcp::Socket>(self.0).abort();
            // The reset goes out with this poll, before the socket does.
            n.poll();
            n.sockets.remove(self.0);
        }
    }
}

// -----| TLS |-----

struct Tls<'s> {
    tcp: Tcp,
    conn: UnbufferedClientConnection,
    incoming: Vec<u8>,
    plain: Vec<u8>,
    ended: bool,
    stop: &'s dyn Fn() -> bool,
}

/// rustls's error, for people: the clock is the usual reason a good
/// certificate isn't valid yet, or any more.
fn tls_error(host: &str, e: rustls::Error) -> Error {
    use rustls::CertificateError as C;
    let why = match &e {
        rustls::Error::InvalidCertificate(c) => match c {
            C::Expired | C::ExpiredContext { .. } | C::NotValidYet | C::NotValidYetContext { .. } =>
                String::from("its certificate isn't valid at this PC's date and time (check the clock)"),
            C::UnknownIssuer => String::from("its certificate isn't from an authority VEILOS trusts"),
            C::NotValidForName | C::NotValidForNameContext { .. } => String::from("its certificate is for another server"),
            C::Revoked => String::from("its certificate has been revoked"),
            C::UnknownRevocationStatus => String::from("whether its certificate was revoked couldn't be found out; try again later"),
            C::ApplicationVerificationFailure => String::from("its certificate doesn't say where to ask whether it was revoked"),
            other => format!("its certificate was refused ({:?})", other),
        },
        other => format!("{}", other),
    };
    Error::Tls(format!("no safe connection to {}: {}", host, why))
}

/// One step rustls asked for.
enum Step {
    Again,
    Read,
    Ready,
    Send(Vec<u8>),
    End,
}

impl<'s> Tls<'s> {
    fn connect(host: &str, port: u16, trust: &Trust, stop: &'s dyn Fn() -> bool) -> Res<Tls<'s>> {
        let name = ServerName::try_from(host.to_string()).map_err(|_| Error::Http(format!("{} is no server name", host)))?;
        let mut last = Error::Network(format!("no address for {}", host));
        let mut tcp = None;
        for ip in resolve(host)? {
            match Tcp::connect(ip, port) {
                Ok(t) => {
                    tcp = Some(t);
                    break;
                }
                Err(e) => last = e,
            }
        }
        let Some(tcp) = tcp else { return Err(last) };
        let conn = UnbufferedClientConnection::new(trust.0.clone(), name).map_err(|e| tls_error(host, e))?;
        let mut t = Tls { tcp, conn, incoming: Vec::new(), plain: Vec::new(), ended: false, stop };
        t.run(host, None)?;
        Ok(t)
    }

    /// Go on until the handshake is done and `request` is sent, or (without
    /// one, after the handshake) there is plaintext or the end.
    fn run(&mut self, host: &str, mut request: Option<&[u8]>) -> Res<()> {
        let mut out: Vec<u8> = Vec::new();
        loop {
            let UnbufferedStatus { discard, state } = self.conn.process_tls_records(&mut self.incoming);
            let step = match state.map_err(|e| tls_error(host, e))? {
                ConnectionState::EncodeTlsData(mut e) => {
                    let at = out.len();
                    match e.encode(&mut []) {
                        Err(EncodeError::InsufficientSize(n)) => {
                            out.resize(at + n.required_size, 0);
                            e.encode(&mut out[at..]).map_err(|e| Error::Tls(format!("{}", e)))?;
                        }
                        Err(e) => return Err(Error::Tls(format!("{}", e))),
                        Ok(_) => {}
                    }
                    Step::Again
                }
                ConnectionState::TransmitTlsData(t) => {
                    t.done();
                    Step::Send(core::mem::take(&mut out))
                }
                ConnectionState::ReadTraffic(mut r) => {
                    while let Some(rec) = r.next_record() {
                        self.plain.extend_from_slice(rec.map_err(|e| tls_error(host, e))?.payload);
                    }
                    Step::Again
                }
                ConnectionState::WriteTraffic(mut w) => match request.take() {
                    Some(data) => {
                        let mut buf = Vec::new();
                        if let Err(EncryptError::InsufficientSize(n)) = w.encrypt(data, &mut buf) {
                            buf.resize(n.required_size, 0);
                        }
                        let n = w.encrypt(data, &mut buf).map_err(|e| Error::Tls(format!("{}", e)))?;
                        buf.truncate(n);
                        Step::Send(buf)
                    }
                    None => Step::Ready,
                },
                ConnectionState::BlockedHandshake => Step::Read,
                ConnectionState::PeerClosed | ConnectionState::Closed => Step::End,
                _ => return Err(Error::Tls(String::from("an unexpected step in the TLS connection"))),
            };
            self.incoming.drain(..discard);
            match step {
                Step::Again => {}
                Step::Send(data) => self.tcp.send(&data)?,
                Step::Ready => return Ok(()),
                Step::End => {
                    self.ended = true;
                    return Ok(());
                }
                Step::Read => self.fill()?,
            }
        }
    }

    fn fill(&mut self) -> Res<()> {
        if self.incoming.len() > TLS_MAX {
            return Err(Error::Tls(String::from("the server doesn't speak TLS")));
        }
        // An end without TLS's own close could be anyone cutting the line.
        if self.tcp.receive(&mut self.incoming, self.stop)? == 0 {
            return net("the connection was cut");
        }
        Ok(())
    }

    /// More plaintext into `plain`; false at the end. The server proved
    /// itself in the handshake, so a record that doesn't decrypt now was
    /// damaged on the way: the connection is lost, but what came before it is
    /// good, and another try checks the server again. (QEMU's user network
    /// loses a byte when the other end resets a connection.)
    fn more(&mut self, host: &str) -> Res<bool> {
        let before = self.plain.len();
        while self.plain.len() == before {
            if self.ended {
                return Ok(false);
            }
            self.fill()?;
            self.run(host, None).map_err(|e| match e {
                Error::Tls(_) => Error::Network(String::from("the connection was damaged")),
                e => e,
            })?;
        }
        Ok(true)
    }
}

// -----| HTTP |-----

struct Url {
    host: String,
    port: u16,
    path: String,
}

impl Url {
    /// https only: a redirect to anything else is refused here too.
    fn parse(s: &str) -> Res<Url> {
        let rest = match s.get(..8) {
            Some(p) if p.eq_ignore_ascii_case("https://") => &s[8..],
            _ => return http(format!("not an https address: {}", s)),
        };
        if s.bytes().any(|b| b <= b' ' || b >= 0x7F) {
            return http("a character that can't be in an address");
        }
        let at = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (host, path) = rest.split_at(at);
        let path = path.split('#').next().unwrap_or("");
        let path = if path.starts_with('/') { String::from(path) } else { format!("/{}", path) };
        let (host, port) = match host.rsplit_once(':') {
            Some((h, p)) => (h, p.parse().map_err(|_| Error::Http(format!("bad port in {}", s)))?),
            None => (host, 443),
        };
        if host.is_empty() || host.contains('@') {
            return http(format!("bad server name in {}", s));
        }
        Ok(Url { host: host.to_ascii_lowercase(), port, path })
    }

    /// The server, as a request names it.
    fn server(&self) -> String {
        if self.port == 443 { self.host.clone() } else { format!("{}:{}", self.host, self.port) }
    }

    /// `to`, as a Location header gives it.
    fn follow(&self, to: &str) -> Res<Url> {
        if to.starts_with("//") {
            Url::parse(&format!("https:{}", to))
        } else if to.starts_with('/') {
            Url::parse(&format!("https://{}:{}{}", self.host, self.port, to))
        } else {
            Url::parse(to)
        }
    }
}

struct Head {
    status: u16,
    fields: Vec<(String, String)>,
}

impl Head {
    fn parse(text: &str) -> Res<Head> {
        let mut lines = text.split("\r\n");
        let first = lines.next().unwrap_or("");
        let status = first.strip_prefix("HTTP/1.").and_then(|r| r.split(' ').nth(1)).and_then(|c| c.parse().ok());
        let Some(status) = status else { return http("the server's answer isn't HTTP") };
        let fields = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_ascii_lowercase(), String::from(v.trim()))).collect();
        Ok(Head { status, fields })
    }
    fn get(&self, name: &str) -> Option<&str> {
        self.fields.iter().find(|f| f.0 == name).map(|f| f.1.as_str())
    }
}

/// Ask `url`'s server for it (`method`; from byte `from` on): its answer, and
/// the connection the body comes on.
fn ask<'s>(method: &str, url: &Url, from: u64, trust: &Trust, stop: &'s dyn Fn() -> bool) -> Res<(Tls<'s>, Head)> {
    let host = url.host.as_str();
    let mut t = Tls::connect(host, url.port, trust, stop)?;
    let range = if from > 0 { format!("Range: bytes={}-\r\n", from) } else { String::new() };
    let request = format!("{} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: VEILOS\r\nAccept: */*\r\n{}Connection: close\r\n\r\n", method, url.path, url.server(), range);
    t.run(host, Some(request.as_bytes()))?;
    let end = loop {
        if let Some(i) = t.plain.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if t.plain.len() > HEADERS_MAX {
            return http("the server's answer isn't HTTP");
        }
        if !t.more(host)? {
            return net("the connection ended before an answer");
        }
    };
    let head = Head::parse(&String::from_utf8_lossy(&t.plain[..end]))?;
    t.plain.drain(..end + 4);
    crate::serial_println!("[HTTPS] {}{} -> {}", host, url.path.split('?').next().unwrap_or(""), head.status);
    Ok((t, head))
}

/// What's wrong when an answer's status isn't one that was hoped for.
fn refused<T>(host: &str, status: u16) -> Res<T> {
    match status {
        404 => http(format!("{} doesn't have the file (404)", host)),
        s if s >= 500 || s == 429 => net(format!("{} can't answer now ({})", host, s)),
        s => http(format!("{} answered {}", host, s)),
    }
}

/// Where `url` leads: the whole address it redirects to, which isn't asked.
pub fn leads_to(url: &str, trust: &Trust, stop: &dyn Fn() -> bool) -> Res<String> {
    let url = Url::parse(url)?;
    let (_, head) = ask("HEAD", &url, 0, trust, stop)?;
    match head.status {
        301 | 302 | 303 | 307 | 308 => {
            let to = url.follow(head.get("location").unwrap_or(""))?;
            Ok(format!("https://{}{}", to.server(), to.path))
        }
        s => refused(&url.host, s),
    }
}

/// How long the file at `url` is.
pub fn size(url: &str, trust: &Trust, stop: &dyn Fn() -> bool) -> Res<u64> {
    let mut url = Url::parse(url)?;
    for _ in 0..=REDIRECTS {
        let (_, head) = ask("HEAD", &url, 0, trust, stop)?;
        match head.status {
            301 | 302 | 303 | 307 | 308 => url = url.follow(head.get("location").unwrap_or(""))?,
            200 => return match head.get("content-length").and_then(|n| n.parse().ok()) {
                Some(n) => Ok(n),
                None => http("the server doesn't say how long the file is"),
            },
            s => return refused(&url.host, s),
        }
    }
    http("too many redirects")
}

/// Get `url`, from byte `from` on, and give the body to `sink` as it comes
/// with where it belongs in the file (the server may start over from 0, which
/// the first call shows). `stop` is asked between pieces. Ok only if the whole
/// body came. A body of more than `max` bytes is refused.
pub fn get(url: &str, from: u64, max: u64, trust: &Trust, stop: &dyn Fn() -> bool, sink: &mut dyn FnMut(u64, &[u8]) -> Result<(), String>) -> Res<()> {
    let mut url = Url::parse(url)?;
    for _ in 0..=REDIRECTS {
        let host = url.host.clone();
        let (mut t, head) = ask("GET", &url, from, trust, stop)?;
        let mut at = match head.status {
            301 | 302 | 303 | 307 | 308 => {
                let Some(to) = head.get("location") else { return http("a redirect to nowhere") };
                url = url.follow(to)?;
                continue;
            }
            200 => 0,
            206 => {
                // "bytes FIRST-LAST/ALL": where the server really starts.
                let first = head.get("content-range").and_then(|r| r.strip_prefix("bytes ")).and_then(|r| r.split('-').next()).and_then(|n| n.parse::<u64>().ok());
                match first {
                    Some(n) if n == from => n,
                    _ => return http("the server sent another part of the file than asked"),
                }
            }
            s => return refused(&host, s),
        };
        if head.get("transfer-encoding").is_some_and(|v| !v.eq_ignore_ascii_case("identity")) {
            return http("the server sends the file in pieces, which isn't supported");
        }
        let Some(mut left) = head.get("content-length").and_then(|n| n.parse::<u64>().ok()) else {
            return http("the server doesn't say how long the file is");
        };
        if at.saturating_add(left) > max {
            return http("the file is larger than it should be");
        }
        while left > 0 {
            if t.plain.is_empty() && !t.more(&host)? {
                return net("the connection ended early");
            }
            let n = (t.plain.len() as u64).min(left) as usize;
            sink(at, &t.plain[..n]).map_err(Error::Http)?;
            t.plain.clear();
            at += n as u64;
            left -= n as u64;
        }
        return Ok(());
    }
    http("too many redirects")
}

/// A small text file, whole.
pub fn get_small(url: &str, max: usize, trust: &Trust, stop: &dyn Fn() -> bool) -> Res<Vec<u8>> {
    let mut out = Vec::new();
    get(url, 0, max as u64, trust, stop, &mut |_, b| {
        out.extend_from_slice(b);
        Ok(())
    })?;
    Ok(out)
}
