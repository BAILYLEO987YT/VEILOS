//! What a time server is asked and answers (NTP version 4, RFC 5905, as a
//! client that only wants the time). Pure: sys/clock_sync.rs does the asking.

pub const PORT: u16 = 123;
/// Seconds from 1601 (Windows' and VEILOS's count) to 1900 (NTP's).
const SINCE_1601: i64 = 9_435_484_800;

/// The question. `nonce` stands where the time it was sent goes: the server
/// gives it back, so an answer can only come from one who saw the question,
/// and nobody learns what this PC's clock says.
pub fn question(nonce: &[u8; 8]) -> [u8; 48] {
    let mut p = [0u8; 48];
    p[0] = 4 << 3 | 3; // version 4, a client
    p[40..].copy_from_slice(nonce);
    p
}

/// One of its times: milliseconds since 1601, UTC. The seconds start again
/// from 0 in 2036: those of the first half are from after that.
fn time(p: &[u8]) -> i64 {
    let n = |i: usize| u32::from_be_bytes([p[i], p[i + 1], p[i + 2], p[i + 3]]) as i64;
    let (secs, part) = (n(0), n(4));
    let secs = if secs < 1 << 31 { secs + (1 << 32) } else { secs };
    (secs + SINCE_1601) * 1000 + (part * 1000 >> 32)
}

/// UTC when the answer came, in milliseconds since 1601. `took`: how long it
/// took to come (ms), of which the server's own part isn't on the way, and
/// half of the rest is the way back. None if it isn't an answer to this
/// question, or the server says its clock isn't right.
pub fn answer(p: &[u8], nonce: &[u8; 8], took: i64) -> Option<i64> {
    let ours = p.len() >= 48 && p[24..32] == nonce[..];
    // From a server; not "my clock isn't set" (leap 3), nor stratum 0 ("don't
    // ask me") or 16 (not set).
    if !ours || p[0] & 7 != 4 || p[0] >> 6 == 3 || !(1..=15).contains(&p[1]) || p[40..48] == [0; 8] {
        return None;
    }
    let (came, left) = (time(&p[32..40]), time(&p[40..48]));
    let way = (took - (left - came).clamp(0, took.max(0))).max(0);
    Some(left + way / 2)
}
