//! Protected management frames (802.11w), which WPA3 requires: once the keys
//! are in, only the access point itself can send the PC off its network.
//!
//! What it says to the PC alone is encrypted with the PC's key, by the card.
//! What it says to everyone has a signature (BIP-CMAC-128) made with a key
//! that comes with the group key, checked here. An access point that has
//! started again knows none of the keys, and says so unprotected: then it is
//! asked, protected, if we are still on it ("SA Query"), and only if no
//! answer comes the network is left.

use alloc::vec::Vec;

use super::wpa::cmac;

/// How long an access point has to answer, and between the questions.
const ANSWER_MS: u64 = 1000;
const AGAIN_MS: u64 = 200;

/// The group's management key: its number, the last packet number, the key.
pub type Igtk = (u16, [u8; 6], [u8; 16]);

#[derive(Default)]
pub struct Guard {
    igtk: Option<(u16, [u8; 16])>,
    /// The last one's number, by which a frame played again is known.
    last: u64,
    asking: Option<Question>,
}

struct Question {
    id: u16,
    since: u64,
    asked: u64,
}

/// What `Guard::tick` calls for.
#[derive(Debug, PartialEq, Eq)]
pub enum Do {
    Nothing,
    /// Send this action frame body, protected.
    Send(Vec<u8>),
    /// The access point doesn't know us any more.
    Leave,
}

/// Packet number: the first byte is the lowest.
fn number(b: &[u8]) -> u64 {
    b.iter().take(6).rev().fold(0, |n, &b| n << 8 | b as u64)
}

/// The body of a management frame, without what the encryption put round it.
pub fn body(frame: &[u8], decrypted: bool) -> &[u8] {
    if decrypted { frame.get(32..frame.len().saturating_sub(8)) } else { frame.get(24..) }.unwrap_or(&[])
}

/// A management frame as it is sent protected: `frame` with a header for the
/// encryption after its own, packet number `n`. The card does the rest.
pub fn protect(frame: &[u8], n: u64) -> Vec<u8> {
    let mut f = frame[..24].to_vec();
    f[1] |= 0x40;
    let n = n.to_le_bytes();
    f.extend_from_slice(&[n[0], n[1], 0, 0x20, n[2], n[3], n[4], n[5]]);
    f.extend_from_slice(&frame[24..]);
    f
}

impl Guard {
    /// A key from the 4-way or group key handshake.
    pub fn set(&mut self, (id, last, key): Igtk) {
        // The same one again must not make old frames good again.
        if self.igtk != Some((id, key)) {
            (self.igtk, self.last) = (Some((id, key)), number(&last));
        }
    }

    /// The access point sends us off (deauthentication or disassociation).
    /// `decrypted`: with our key, by the card. Is it to be believed? If not
    /// it is asked, by `tick`.
    pub fn believe(&mut self, frame: &[u8], decrypted: bool, now: u64) -> bool {
        if frame.len() < 26 {
            return false;
        }
        let to_all = frame[4] & 1 != 0;
        if !to_all && decrypted || to_all && self.signed(frame) {
            return true;
        }
        if self.asking.is_none() {
            let id = (now as u16) ^ (now >> 16) as u16;
            self.asking = Some(Question { id, since: now, asked: 0 });
        }
        false
    }

    /// Signed with the group's key, and not one played again.
    fn signed(&mut self, f: &[u8]) -> bool {
        let Some((id, key)) = self.igtk else { return false };
        let Some(at) = f.len().checked_sub(18).filter(|&at| at >= 24) else { return false };
        let e = &f[at..];
        if e[..2] != [76, 16] || u16::from_le_bytes([e[2], e[3]]) != id || number(&e[4..10]) <= self.last {
            return false;
        }
        // Retry, power management and more data may change on the way.
        let mut d = Vec::with_capacity(f.len());
        d.extend_from_slice(&[f[0], f[1] & !0x38]);
        d.extend_from_slice(&f[4..22]);
        d.extend_from_slice(&f[24..f.len() - 8]);
        d.extend_from_slice(&[0; 8]);
        if cmac(&key, &d)[..8] != e[10..18] {
            return false;
        }
        self.last = number(&e[4..10]);
        true
    }

    /// An action frame's body, about SA Query (category 8): the answer to
    /// send, if it asks.
    pub fn action(&mut self, body: &[u8], decrypted: bool) -> Option<Vec<u8>> {
        if !decrypted || body.len() < 4 || body[0] != 8 {
            return None;
        }
        let id = [body[2], body[3]];
        match body[1] {
            0 => Some([8, 1, id[0], id[1]].to_vec()),
            1 => {
                if self.asking.as_ref().is_some_and(|q| q.id.to_le_bytes() == id) {
                    self.asking = None;
                }
                None
            }
            _ => None,
        }
    }

    pub fn tick(&mut self, now: u64) -> Do {
        let Some(q) = &mut self.asking else { return Do::Nothing };
        if now.saturating_sub(q.since) >= ANSWER_MS {
            self.asking = None;
            return Do::Leave;
        }
        if q.asked != 0 && now.saturating_sub(q.asked) < AGAIN_MS {
            return Do::Nothing;
        }
        q.asked = now.max(1);
        let id = q.id.to_le_bytes();
        Do::Send([8, 0, id[0], id[1]].to_vec())
    }
}
