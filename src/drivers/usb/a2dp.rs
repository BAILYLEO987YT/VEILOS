// =============================================================================
// VEILOS: Bluetooth audio (A2DP source) over the adapter of bt.rs
// =============================================================================
//
// Layers, bottom up, all on the adapter's thread:
//   * ACL data: HCI packets on the adapter's bulk endpoints (xhci.rs
//     `acl_send`, and `acl_bytes` from its interrupt), cut to the
//     controller's buffer size, sent only while it has buffers free
//     (Number Of Completed Packets gives them back).
//   * L2CAP: channels over a connection. The signalling channel (CID 1)
//     opens and configures them (MTU only), answers echo and information
//     requests. Channels to SDP (PSM 1) and AVDTP (PSM 0x19) are accepted;
//     others refused.
//   * SDP: one record, an A2DP audio source, for the devices that look.
//   * AVDTP: the first channel to PSM 0x19 on a connection is signalling,
//     the second the media. BT PLAY: discover the headphones' stream end
//     points, take an SBC sink, configure it (48 kHz, stereo or joint, 16
//     blocks, 8 sub-bands, bit pool up to 53), open, start. Commands from
//     the other side are answered too (headphones that connect and set
//     the stream up themselves: VEILOS is end point 1, an SBC source).
//   * Media: RTP packets (sequence, timestamp in samples) of as many SBC
//     frames as the media channel's MTU takes, paced by the clock: the
//     mixer (drivers/audio.rs `pull`) plays into them instead of the
//     sound card while streaming.

use alloc::{format, string::String, vec, vec::Vec};

use crate::drivers::usb::sbc;
use super::{info, Adapter};

const PSM_SDP: u16 = 0x0001;
const PSM_AVDTP: u16 = 0x0019;
/// AVRCP's control channel: accepted (headphones wait for it), every
/// command answered "not implemented".
const PSM_AVCTP: u16 = 0x0017;
/// What VEILOS takes per L2CAP packet.
const OUR_MTU: u16 = 1021;

// AVDTP signals.
const AV_DISCOVER: u8 = 0x01;
const AV_GET_CAPS: u8 = 0x02;
const AV_SET_CONFIG: u8 = 0x03;
const AV_GET_CONFIG: u8 = 0x04;
const AV_OPEN: u8 = 0x06;
const AV_START: u8 = 0x07;
const AV_CLOSE: u8 = 0x08;
const AV_SUSPEND: u8 = 0x09;
const AV_ABORT: u8 = 0x0A;
const AV_GET_ALL_CAPS: u8 = 0x0C;
const AV_DELAY_REPORT: u8 = 0x0D;
/// Our stream end point: an SBC audio source.
const OUR_SEID: u8 = 1;
/// The most a sink is asked for (high quality, 345 kb/s at 48 kHz).
const MAX_BITPOOL: u8 = 53;
/// What BT PLAY aims for unless told (about 234 kb/s): true-wireless
/// earbuds share their air time with the other bud.
pub(super) const DEFAULT_BITPOOL: u8 = 33;
/// SBC frames per media packet: small packets suit 1-slot links.
const FRAMES_PER_PACKET: usize = 4;
/// How far ahead of the clock the media runs.
const LEAD_MS: u64 = 150;

/// An L2CAP channel.
struct Channel {
    handle: u16,
    local: u16,
    remote: u16,
    psm: u16,
    /// Our configuration accepted, theirs answered.
    conf_out: bool,
    conf_in: bool,
    /// What the other side takes per packet.
    mtu: u16,
    failed: Option<String>,
}

/// SBC settings both ends agreed.
#[derive(Clone, Copy)]
struct SbcConfig {
    rate: u8,
    joint: bool,
    snr: bool,
    bitpool: u8,
    /// The four codec bytes as configured.
    bytes: [u8; 4],
}

/// The audio stream (one at a time).
#[derive(Default)]
struct Av {
    handle: u16,
    /// Local CIDs of the signalling and media channels.
    sig: Option<u16>,
    media: Option<u16>,
    /// The other side's end point.
    remote_seid: u8,
    config: Option<SbcConfig>,
    label: u8,
    /// A response to our command: label, accepted, parameters.
    resp: Option<(u8, bool, Vec<u8>)>,
    streaming: bool,
    enc: Option<sbc::Encoder>,
    seq: u16,
    timestamp: u32,
    start_ms: u64,
    sent: u64,
    name: String,
}

pub(super) struct Link {
    /// Controller buffers: largest ACL packet, how many, how many free.
    acl_len: usize,
    acl_total: u16,
    credits: u16,
    /// ACL bytes not yet a whole packet, and L2CAP frames being put back
    /// together (handle, bytes so far).
    stream: Vec<u8>,
    partial: Vec<(u16, Vec<u8>)>,
    /// Whole L2CAP frames to handle: connection handle, frame.
    frames: Vec<(u16, Vec<u8>)>,
    channels: Vec<Channel>,
    /// ACL bytes and L2CAP frames received, packets sent.
    bytes_in: u64,
    frames_in: u64,
    packets_out: u64,
    completed: u64,
    flushed: u64,
    /// The bit pool BT PLAY asked for.
    want_bitpool: u8,
    /// When the link's radio figures were last logged.
    stats_ms: u64,
    /// Connections in sniff mode (low power: sends wait for its windows).
    sniffing: Vec<u16>,
    /// When Exit Sniff Mode was last asked for (once a second at most).
    woken_ms: u64,
    next_cid: u16,
    sig_id: u8,
    av: Av,
}

impl Link {
    pub(super) fn new() -> Self {
        Link {
            acl_len: 0,
            acl_total: 0,
            credits: 0,
            stream: Vec::new(),
            partial: Vec::new(),
            frames: Vec::new(),
            channels: Vec::new(),
            bytes_in: 0,
            frames_in: 0,
            packets_out: 0,
            completed: 0,
            flushed: 0,
            want_bitpool: DEFAULT_BITPOOL,
            stats_ms: 0,
            sniffing: Vec::new(),
            woken_ms: 0,
            next_cid: 0x40,
            sig_id: 1,
            av: Av::default(),
        }
    }

    pub(super) fn streaming(&self) -> bool {
        self.av.streaming
    }

    /// For the log's heartbeat.
    pub(super) fn counters(&self) -> String {
        format!(
            "ACL in {} bytes / {} frames, out {} packets ({} completed, {} flushed), buffers {}/{}, channels {}, AVDTP {:?}/{:?}{}{}",
            self.bytes_in,
            self.frames_in,
            self.packets_out,
            self.completed,
            self.flushed,
            self.credits,
            self.acl_total,
            self.channels.len(),
            self.av.sig,
            self.av.media,
            if self.av.streaming { ", streaming" } else { "" },
            if self.sniffing.is_empty() { "" } else { ", sniff mode" }
        )
    }
}

// -----| ACL bytes from the interrupt |-----

/// ACL bytes from xhci.rs's interrupt: whole HCI ACL packets, in order.
pub(super) fn split_acl(link: &mut Link, bytes: &[u8]) {
    link.bytes_in += bytes.len() as u64;
    link.stream.extend_from_slice(bytes);
    while link.stream.len() >= 4 {
        let len = u16::from_le_bytes([link.stream[2], link.stream[3]]) as usize;
        if link.stream.len() < 4 + len {
            break;
        }
        let pkt: Vec<u8> = link.stream.drain(..4 + len).collect();
        let hf = u16::from_le_bytes([pkt[0], pkt[1]]);
        let (handle, pb) = (hf & 0x0FFF, (hf >> 12) & 3);
        let data = &pkt[4..];
        if pb == 1 {
            // A continuation.
            if let Some(p) = link.partial.iter_mut().find(|p| p.0 == handle) {
                p.1.extend_from_slice(data);
            }
        } else {
            link.partial.retain(|p| p.0 != handle);
            link.partial.push((handle, data.to_vec()));
        }
        // Whole once it has the length its L2CAP header says.
        if let Some(i) = link.partial.iter().position(|p| p.0 == handle) {
            let f = &link.partial[i].1;
            if f.len() >= 4 && f.len() >= 4 + u16::from_le_bytes([f[0], f[1]]) as usize {
                let (h, f) = link.partial.swap_remove(i);
                link.frames_in += 1;
                link.frames.push((h, f));
            }
        }
    }
}

// -----| SDP data elements |-----

fn de_u16(v: u16) -> Vec<u8> {
    vec![0x09, (v >> 8) as u8, v as u8]
}
fn de_u32(v: u32) -> Vec<u8> {
    let mut o = vec![0x0A];
    o.extend_from_slice(&v.to_be_bytes());
    o
}
fn de_uuid(v: u16) -> Vec<u8> {
    vec![0x19, (v >> 8) as u8, v as u8]
}
fn de_seq(items: &[Vec<u8>]) -> Vec<u8> {
    let body: Vec<u8> = items.concat();
    let mut o = if body.len() < 256 { vec![0x35, body.len() as u8] } else { vec![0x36, (body.len() >> 8) as u8, body.len() as u8] };
    o.extend_from_slice(&body);
    o
}

/// One data element at the start of `d`: (type, contents, bytes it took).
fn de_parse(d: &[u8]) -> Option<(u8, &[u8], usize)> {
    let h = *d.first()?;
    let (kind, size) = (h >> 3, h & 7);
    let (len, at) = match size {
        0..=4 if kind == 0 => (0, 1),
        0..=4 => (1usize << size, 1),
        5 => (*d.get(1)? as usize, 2),
        6 => (u16::from_be_bytes([*d.get(1)?, *d.get(2)?]) as usize, 3),
        _ => (u32::from_be_bytes([*d.get(1)?, *d.get(2)?, *d.get(3)?, *d.get(4)?]) as usize, 5),
    };
    Some((kind, d.get(at..at + len)?, at + len))
}

/// The elements of a sequence.
fn de_items(d: &[u8]) -> Vec<(u8, &[u8])> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some((k, v, n)) = de_parse(&d[at..]) {
        out.push((k, v));
        at += n;
    }
    out
}

/// A UUID element as a 16-bit UUID (32- and 128-bit ones on the Bluetooth
/// base), if it is one.
fn uuid16(kind: u8, v: &[u8]) -> Option<u16> {
    const BASE: [u8; 12] = [0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B, 0x34, 0xFB];
    if kind != 3 {
        return None;
    }
    match v.len() {
        2 => Some(u16::from_be_bytes([v[0], v[1]])),
        4 if v[0] == 0 && v[1] == 0 => Some(u16::from_be_bytes([v[2], v[3]])),
        16 if v[0] == 0 && v[1] == 0 && v[4..] == BASE => Some(u16::from_be_bytes([v[2], v[3]])),
        _ => None,
    }
}

const RECORD_HANDLE: u32 = 0x0001_0001;

/// The A2DP source record: (attribute, value).
fn record() -> Vec<(u16, Vec<u8>)> {
    vec![
        (0x0000, de_u32(RECORD_HANDLE)),
        (0x0001, de_seq(&[de_uuid(0x110A)])),
        (0x0004, de_seq(&[de_seq(&[de_uuid(0x0100), de_u16(PSM_AVDTP)]), de_seq(&[de_uuid(0x0019), de_u16(0x0103)])])),
        (0x0005, de_seq(&[de_uuid(0x1002)])),
        (0x0009, de_seq(&[de_seq(&[de_uuid(0x110D), de_u16(0x0103)])])),
        (0x0311, de_u16(0x0001)),
    ]
}
const RECORD_UUIDS: [u16; 5] = [0x110A, 0x0100, 0x0019, 0x1002, 0x110D];

/// The record's attributes an attribute ID list asks for, as a sequence.
fn attributes(ids: &[u8]) -> Vec<u8> {
    let want = de_items(ids);
    let picked: Vec<Vec<u8>> = record()
        .into_iter()
        .filter(|(id, _)| {
            want.iter().any(|(k, v)| match (k, v.len()) {
                (1, 2) => u16::from_be_bytes([v[0], v[1]]) == *id,
                (1, 4) => (u16::from_be_bytes([v[0], v[1]])..=u16::from_be_bytes([v[2], v[3]])).contains(id),
                _ => false,
            })
        })
        .flat_map(|(id, v)| [de_u16(id), v])
        .collect();
    de_seq(&picked)
}

impl Adapter {
    // -----| ACL |-----

    /// From setup: the controller's ACL buffers.
    pub(super) fn acl_setup(&mut self) {
        if let Ok(r) = self.command(0x1005, &[]) {
            // status, ACL length 2, SCO length 1, ACL count 2, SCO count 2.
            if r.len() >= 6 && r[0] == 0 {
                self.link.acl_len = u16::from_le_bytes([r[1], r[2]]) as usize;
                self.link.acl_total = u16::from_le_bytes([r[4], r[5]]);
                self.link.credits = self.link.acl_total;
                crate::serial_println!("[BT] ACL buffers: {} of {} bytes", self.link.acl_total, self.link.acl_len);
            }
        }
    }

    /// Number Of Completed Packets: buffers back.
    pub(super) fn acl_completed(&mut self, p: &[u8]) {
        let n = *p.first().unwrap_or(&0) as usize;
        for k in 0..n {
            if let Some(c) = p.get(1 + 4 * k..5 + 4 * k) {
                let n = u16::from_le_bytes([c[2], c[3]]);
                self.link.completed += n as u64;
                self.link.credits = (self.link.credits + n).min(self.link.acl_total);
            }
        }
    }

    pub(super) fn link_flushed(&mut self) {
        self.link.flushed += 1;
    }

    /// While streaming, every 5 s: the link's RSSI, quality and failed
    /// contacts, with what was delivered and dropped.
    fn radio_stats(&mut self, handle: u16) {
        let now = crate::arch::time::now_ms();
        if now < self.link.stats_ms + 5000 {
            return;
        }
        self.link.stats_ms = now;
        let h = handle.to_le_bytes();
        let rssi = self.command(0x1405, &h).ok().filter(|r| r.len() >= 4 && r[0] == 0).map(|r| r[3] as i8);
        let quality = self.command(0x1403, &h).ok().filter(|r| r.len() >= 4 && r[0] == 0).map(|r| r[3]);
        let failed = self.command(0x1401, &h).ok().filter(|r| r.len() >= 5 && r[0] == 0).map(|r| u16::from_le_bytes([r[3], r[4]]));
        crate::serial_println!(
            "[BT] audio link: RSSI {:?}, quality {:?}/255, failed contacts {:?}; packets {} sent, {} delivered, {} dropped, {} s of audio",
            rssi,
            quality,
            failed,
            self.link.packets_out,
            self.link.completed,
            self.link.flushed,
            self.link.av.sent / 48_000
        );
    }

    /// Mode Change: note sniff mode, and leave it while streaming.
    pub(super) fn link_mode(&mut self, handle: u16, mode: u8) {
        self.link.sniffing.retain(|&h| h != handle);
        if mode == 2 {
            self.link.sniffing.push(handle);
            if self.link.av.streaming && self.link.av.handle == handle {
                self.wake_link(handle);
            }
        }
    }

    /// Out of sniff mode (Exit Sniff Mode), so data goes at full rate.
    fn wake_link(&mut self, handle: u16) {
        let now = crate::arch::time::now_ms();
        if self.link.sniffing.contains(&handle) && now >= self.link.woken_ms + 1000 {
            self.link.woken_ms = now;
            crate::serial_println!("[BT] handle {:#x}: leaving sniff mode", handle);
            let _ = self.command(0x0804, &handle.to_le_bytes());
        }
    }

    /// Write Automatic Flush Timeout: media the other side hasn't taken
    /// after `slots` x 0.625 ms is dropped (0: never), so a slow sink can't
    /// hold the link and its signalling.
    fn flush_timeout(&mut self, handle: u16, slots: u16) {
        let mut p = Vec::from(handle.to_le_bytes());
        p.extend_from_slice(&slots.to_le_bytes());
        let r = self.command(0x0C28, &p);
        crate::serial_println!("[BT] flush timeout {} slots: {:?}", slots, r.as_ref().map(|r| r.first().copied()));
    }

    /// Link policy (Write Link Policy Settings): role switch always; sniff
    /// only when not streaming.
    fn link_policy(&mut self, handle: u16, sniff: bool) {
        let mut p = Vec::from(handle.to_le_bytes());
        p.extend_from_slice(&(if sniff { 0x0005u16 } else { 0x0001 }).to_le_bytes());
        let _ = self.command(0x080D, &p);
    }

    /// A connection went: its channels and stream with it.
    pub(super) fn link_down(&mut self, handle: u16) {
        self.link.sniffing.retain(|&h| h != handle);
        self.link.channels.retain(|c| c.handle != handle);
        self.link.partial.retain(|p| p.0 != handle);
        if self.link.av.handle == handle && (self.link.av.sig.is_some() || self.link.av.streaming) {
            self.stop_stream();
            crate::serial_println!("[BT] audio: {} disconnected", self.link.av.name);
            self.link.av = Av::default();
        }
        if info(|i| i.connections.is_empty()).unwrap_or(true) {
            self.link.credits = self.link.acl_total;
        }
    }

    /// One L2CAP frame (header included) over a connection, in pieces of
    /// the controller's buffer size.
    /// Media is flushable (the controller drops it after the flush timeout
    /// rather than hold the link); signalling never is.
    fn acl_send(&mut self, handle: u16, frame: &[u8], flushable: bool) -> Result<(), String> {
        let dci = self.acl_out.ok_or("no ACL endpoint")?;
        let max = self.link.acl_len.max(27);
        if self.link.credits == 0 {
            self.wake_link(handle);
        }
        for (n, piece) in frame.chunks(max).enumerate() {
            let end = crate::arch::time::now_ms() + 3000;
            if self.link.credits == 0 {
                self.step("waiting for ACL buffers");
            }
            while self.link.credits == 0 {
                if crate::arch::time::now_ms() > end {
                    return Err(String::from("the adapter's buffers stayed full"));
                }
                if let Some(ev) = self.next_event(5) {
                    self.note(&ev);
                }
            }
            // Packet boundary: first non-flushable 0, first flushable 2,
            // continuing 1.
            let pb: u16 = if n > 0 { 1 } else if flushable { 2 } else { 0 };
            let mut pkt = Vec::with_capacity(4 + piece.len());
            pkt.extend_from_slice(&(handle | pb << 12).to_le_bytes());
            pkt.extend_from_slice(&(piece.len() as u16).to_le_bytes());
            pkt.extend_from_slice(piece);
            self.step("sending ACL data");
            self.ctrl.lock().acl_send(self.slot, dci, &pkt)?;
            self.link.credits -= 1;
            self.link.packets_out += 1;
        }
        Ok(())
    }

    fn l2cap_send(&mut self, handle: u16, cid: u16, payload: &[u8]) -> Result<(), String> {
        self.l2cap_send_as(handle, cid, payload, false)
    }

    fn l2cap_send_as(&mut self, handle: u16, cid: u16, payload: &[u8], flushable: bool) -> Result<(), String> {
        let mut f = Vec::with_capacity(4 + payload.len());
        f.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        f.extend_from_slice(&cid.to_le_bytes());
        f.extend_from_slice(payload);
        self.acl_send(handle, &f, flushable)
    }

    /// A signalling command or response (code, id, data).
    fn signal(&mut self, handle: u16, code: u8, id: u8, data: &[u8]) {
        crate::serial_println!("[BT] L2CAP out: code {:#04x} id {} {:02x?}", code, id, data);
        let mut p = vec![code, id];
        p.extend_from_slice(&(data.len() as u16).to_le_bytes());
        p.extend_from_slice(data);
        if let Err(why) = self.l2cap_send(handle, 1, &p) {
            crate::serial_println!("[BT] L2CAP signal {:#04x}: {}", code, why);
        }
    }

    fn next_sig_id(&mut self) -> u8 {
        self.link.sig_id = self.link.sig_id.wrapping_add(1).max(1);
        self.link.sig_id
    }

    fn configure(&mut self, handle: u16, remote: u16) {
        let id = self.next_sig_id();
        let mut d = Vec::from(remote.to_le_bytes());
        d.extend_from_slice(&[0, 0, 0x01, 0x02]);
        d.extend_from_slice(&OUR_MTU.to_le_bytes());
        self.signal(handle, 0x04, id, &d);
    }

    /// Handle the L2CAP frames that came in (from the run loop and waits).
    pub(super) fn pump_acl(&mut self) {
        while !self.link.frames.is_empty() {
            self.step("handling L2CAP");
            let (handle, f) = self.link.frames.remove(0);
            let cid = u16::from_le_bytes([f[2], f[3]]);
            let len = u16::from_le_bytes([f[0], f[1]]) as usize;
            let Some(payload) = f.get(4..4 + len) else { continue };
            if cid == 1 {
                self.signalling(handle, payload);
            } else if let Some(c) = self.link.channels.iter().find(|c| c.local == cid && c.handle == handle) {
                let (psm, remote, local) = (c.psm, c.remote, c.local);
                match psm {
                    PSM_SDP => self.sdp(handle, remote, payload),
                    PSM_AVCTP => self.avctp(handle, remote, payload),
                    PSM_AVDTP if self.link.av.sig == Some(local) => self.avdtp_in(handle, remote, payload),
                    _ => {}
                }
            }
        }
    }

    fn signalling(&mut self, handle: u16, mut p: &[u8]) {
        while p.len() >= 4 {
            let (code, id) = (p[0], p[1]);
            let len = u16::from_le_bytes([p[2], p[3]]) as usize;
            let Some(d) = p.get(4..4 + len) else { return };
            crate::serial_println!("[BT] L2CAP in: code {:#04x} id {} {:02x?}", code, id, d);
            let u = |i: usize| d.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]])).unwrap_or(0);
            match code {
                0x01 => crate::serial_println!("[BT] L2CAP command rejected: reason {}", u(0)),
                // Connection Request: PSM, their CID.
                0x02 => {
                    let (psm, scid) = (u(0), u(2));
                    if matches!(psm, PSM_SDP | PSM_AVDTP | PSM_AVCTP) {
                        let local = self.new_channel(handle, psm);
                        if let Some(c) = self.link.channels.iter_mut().find(|c| c.local == local) {
                            c.remote = scid;
                        }
                        let mut r = Vec::from(local.to_le_bytes());
                        r.extend_from_slice(&scid.to_le_bytes());
                        r.extend_from_slice(&[0, 0, 0, 0]);
                        self.signal(handle, 0x03, id, &r);
                        self.configure(handle, scid);
                        self.channel_for_av(handle, psm, local);
                    } else {
                        // PSM not supported.
                        let mut r = vec![0, 0];
                        r.extend_from_slice(&scid.to_le_bytes());
                        r.extend_from_slice(&[2, 0, 0, 0]);
                        self.signal(handle, 0x03, id, &r);
                        crate::serial_println!("[BT] L2CAP: PSM {:#06x} refused", psm);
                    }
                }
                // Connection Response: their CID, ours, result, status.
                0x03 => {
                    let (dcid, scid, result) = (u(0), u(2), u(4));
                    let mut ok = false;
                    if let Some(c) = self.link.channels.iter_mut().find(|c| c.local == scid && c.handle == handle) {
                        match result {
                            0 => {
                                c.remote = dcid;
                                ok = true;
                            }
                            1 => {} // pending
                            r => c.failed = Some(format!("refused (result {})", r)),
                        }
                    }
                    if ok {
                        self.configure(handle, dcid);
                    }
                }
                // Configuration Request: our CID, flags, options.
                0x04 => {
                    let dcid = u(0);
                    let mut mtu = 672;
                    let mut at = 4;
                    while at + 2 <= d.len() {
                        let (t, l) = (d[at] & 0x7F, d[at + 1] as usize);
                        if t == 1 && l == 2 && at + 4 <= d.len() {
                            mtu = u16::from_le_bytes([d[at + 2], d[at + 3]]);
                        }
                        at += 2 + l;
                    }
                    let remote = match self.link.channels.iter_mut().find(|c| c.local == dcid && c.handle == handle) {
                        Some(c) => {
                            c.mtu = mtu;
                            c.conf_in = true;
                            c.remote
                        }
                        None => 0,
                    };
                    let mut r = Vec::from(remote.to_le_bytes());
                    r.extend_from_slice(&[0, 0, 0, 0]); // flags, success
                    self.signal(handle, 0x05, id, &r);
                }
                // Configuration Response: our CID, flags, result.
                0x05 => {
                    let (scid, result) = (u(0), u(4));
                    if let Some(c) = self.link.channels.iter_mut().find(|c| c.local == scid && c.handle == handle) {
                        if result == 0 {
                            c.conf_out = true;
                        } else {
                            c.failed = Some(format!("configuration refused (result {})", result));
                        }
                    }
                }
                // Disconnection Request: our CID, theirs.
                0x06 => {
                    let (dcid, scid) = (u(0), u(2));
                    let mut r = Vec::from(dcid.to_le_bytes());
                    r.extend_from_slice(&scid.to_le_bytes());
                    self.signal(handle, 0x07, id, &r);
                    self.channel_gone(handle, dcid);
                }
                0x07 => self.channel_gone(handle, u(2)),
                // Echo Request.
                0x08 => {
                    let d = d.to_vec();
                    self.signal(handle, 0x09, id, &d);
                }
                // Information Request: type.
                0x0A => {
                    let t = u(0);
                    let mut r = Vec::from(t.to_le_bytes());
                    match t {
                        2 => r.extend_from_slice(&[0, 0, 0x80, 0, 0, 0]), // extended features: fixed channels
                        3 => r.extend_from_slice(&[0, 0, 0x02, 0, 0, 0, 0, 0, 0, 0]), // signalling only
                        _ => r.extend_from_slice(&[1, 0]),
                    }
                    self.signal(handle, 0x0B, id, &r);
                }
                _ => {}
            }
            p = &p[4 + len..];
        }
    }

    fn new_channel(&mut self, handle: u16, psm: u16) -> u16 {
        let local = self.link.next_cid;
        self.link.next_cid = if local >= 0xFFF0 { 0x40 } else { local + 1 };
        self.link.channels.push(Channel { handle, local, remote: 0, psm, conf_out: false, conf_in: false, mtu: 672, failed: None });
        local
    }

    /// The first AVDTP channel on a connection signals, the second carries
    /// the media.
    fn channel_for_av(&mut self, handle: u16, psm: u16, local: u16) {
        if psm != PSM_AVDTP {
            return;
        }
        if self.link.av.handle != handle {
            self.stop_stream(); // another device's
        }
        let av = &mut self.link.av;
        if av.sig.is_none() || av.handle != handle {
            *av = Av { handle, sig: Some(local), name: av.name.clone(), ..Av::default() };
        } else if av.media.is_none() {
            av.media = Some(local);
        }
    }

    fn channel_gone(&mut self, handle: u16, local: u16) {
        self.link.channels.retain(|c| !(c.handle == handle && c.local == local));
        if self.link.av.handle == handle {
            if self.link.av.media == Some(local) {
                self.stop_stream();
                self.link.av.media = None;
            }
            if self.link.av.sig == Some(local) {
                self.stop_stream();
                self.link.av = Av::default();
            }
        }
    }

    /// Open a channel to `psm` and wait until both sides configured it.
    fn open_channel(&mut self, handle: u16, psm: u16) -> Result<u16, String> {
        let local = self.new_channel(handle, psm);
        self.channel_for_av(handle, psm, local);
        let id = self.next_sig_id();
        let mut d = Vec::from(psm.to_le_bytes());
        d.extend_from_slice(&local.to_le_bytes());
        self.signal(handle, 0x02, id, &d);
        let done = |s: &Self| s.link.channels.iter().find(|c| c.local == local).map_or(true, |c| c.failed.is_some() || (c.conf_in && c.conf_out));
        self.wait_until(10_000, done);
        match self.link.channels.iter().find(|c| c.local == local) {
            Some(c) if c.conf_in && c.conf_out => Ok(local),
            Some(c) => Err(format!("L2CAP channel to PSM {:#06x}: {}", psm, c.failed.clone().unwrap_or_else(|| String::from("no answer")))),
            None => Err(format!("L2CAP channel to PSM {:#06x} closed", psm)),
        }
    }

    // -----| AVRCP (just enough to be polite) |-----

    /// AVCTP: transaction << 4 | packet type << 2 | response << 1 | IPID,
    /// profile ID (2), then an AV/C frame (command type first). Commands get
    /// the frame back as NOT IMPLEMENTED (0x08).
    fn avctp(&mut self, handle: u16, cid: u16, p: &[u8]) {
        if p.len() < 4 || p[0] & 0x02 != 0 || p[0] >> 2 & 3 != 0 {
            return; // a response, or fragmented
        }
        crate::serial_println!("[BT] AVRCP command {:02x?}: not implemented", &p[3..p.len().min(12)]);
        let mut r = p.to_vec();
        r[0] |= 0x02;
        r[3] = 0x08;
        let _ = self.l2cap_send(handle, cid, &r);
    }

    // -----| SDP (the server side) |-----

    fn sdp(&mut self, handle: u16, cid: u16, p: &[u8]) {
        if p.len() < 5 {
            return;
        }
        crate::serial_println!("[BT] SDP request {:#04x} ({} bytes)", p[0], p.len());
        let (pdu, tid) = (p[0], [p[1], p[2]]);
        let params = &p[5..];
        let first = de_parse(params);
        let matches = |pattern: &[u8]| {
            let uuids: Vec<Option<u16>> = de_items(pattern).iter().map(|(k, v)| uuid16(*k, v)).collect();
            !uuids.is_empty() && uuids.iter().all(|u| u.is_some_and(|u| RECORD_UUIDS.contains(&u)))
        };
        let (code, body): (u8, Vec<u8>) = match (pdu, first) {
            // Service Search: pattern, max count, continuation.
            (0x02, Some((6, pattern, _))) => {
                let n: u16 = if matches(pattern) { 1 } else { 0 };
                let mut b = Vec::from(n.to_be_bytes());
                b.extend_from_slice(&n.to_be_bytes());
                if n == 1 {
                    b.extend_from_slice(&RECORD_HANDLE.to_be_bytes());
                }
                (0x03, b)
            }
            // Service Attribute: handle, max bytes, attribute IDs.
            (0x04, _) if params.len() >= 6 => {
                let h = u32::from_be_bytes([params[0], params[1], params[2], params[3]]);
                let list = match de_parse(&params[6..]) {
                    Some((6, ids, _)) if h == RECORD_HANDLE => attributes(ids),
                    _ => de_seq(&[]),
                };
                let mut b = Vec::from((list.len() as u16).to_be_bytes());
                b.extend_from_slice(&list);
                (0x05, b)
            }
            // Service Search Attribute: pattern, max bytes, attribute IDs.
            (0x06, Some((6, pattern, n))) => {
                let ids = params.get(n + 2..).and_then(de_parse);
                let lists = match ids {
                    Some((6, ids, _)) if matches(pattern) => de_seq(&[attributes(ids)]),
                    _ => de_seq(&[]),
                };
                let mut b = Vec::from((lists.len() as u16).to_be_bytes());
                b.extend_from_slice(&lists);
                (0x07, b)
            }
            // Anything else: invalid request syntax.
            _ => (0x01, vec![0x00, 0x03]),
        };
        let mut r = vec![code, tid[0], tid[1]];
        let extra = if code == 0x01 { 0 } else { 1 };
        r.extend_from_slice(&((body.len() + extra) as u16).to_be_bytes());
        r.extend_from_slice(&body);
        if code != 0x01 {
            r.push(0); // no continuation
        }
        let _ = self.l2cap_send(handle, cid, &r);
    }

    // -----| AVDTP |-----

    fn av_send(&mut self, handle: u16, msg: &[u8]) {
        let Some(sig) = self.link.av.sig else { return };
        let Some(remote) = self.link.channels.iter().find(|c| c.local == sig).map(|c| c.remote) else { return };
        crate::serial_println!("[BT] AVDTP out: {:02x?}", msg);
        if let Err(why) = self.l2cap_send(handle, remote, msg) {
            crate::serial_println!("[BT] AVDTP send: {}", why);
        }
    }

    /// Our end point's capabilities: media transport, SBC (48 kHz; stereo
    /// or joint; 16 blocks; 8 sub-bands; either allocation; bit pool
    /// 2..53).
    fn our_caps() -> Vec<u8> {
        vec![0x01, 0x00, 0x07, 0x06, 0x00, 0x00, 0x13, 0x17, 2, MAX_BITPOOL]
    }

    /// AVDTP from the other side: responses to our commands, or its
    /// commands to our end point.
    fn avdtp_in(&mut self, handle: u16, _cid: u16, p: &[u8]) {
        if p.len() < 2 {
            return;
        }
        let (label, kind, msg) = (p[0] >> 4, p[0] & 3, p[0] >> 2 & 3);
        crate::serial_println!("[BT] AVDTP in: {:02x?}", p);
        if msg != 0 {
            return; // fragmented signals: none of ours need them
        }
        let signal = p[1] & 0x3F;
        if kind != 0 {
            self.link.av.resp = Some((label, kind == 2, p[2..].to_vec()));
            return;
        }
        let accept = |params: &[u8]| {
            let mut r = vec![label << 4 | 2, signal];
            r.extend_from_slice(params);
            r
        };
        let r = match signal {
            AV_DISCOVER => accept(&[OUR_SEID << 2 | (self.link.av.config.is_some() as u8) << 1, 0x00]),
            AV_GET_CAPS | AV_GET_ALL_CAPS => accept(&Self::our_caps()),
            AV_SET_CONFIG => match p.get(3).map(|s| s >> 2).zip(Self::sbc_config(p.get(4..).unwrap_or(&[]))) {
                Some((int_seid, cfg)) => {
                    self.link.av.remote_seid = int_seid;
                    self.link.av.config = Some(cfg);
                    crate::serial_println!("[BT] audio: configured by the other side (bit pool {})", cfg.bitpool);
                    accept(&[])
                }
                // Media codec (7): unsupported configuration (0x29).
                None => vec![label << 4 | 3, signal, 0x07, 0x29],
            },
            AV_GET_CONFIG => match self.link.av.config {
                Some(c) => {
                    let mut caps = vec![0x01, 0x00, 0x07, 0x06, 0x00, 0x00];
                    caps.extend_from_slice(&c.bytes);
                    accept(&caps)
                }
                None => vec![label << 4 | 3, signal, 0x12],
            },
            AV_OPEN | AV_DELAY_REPORT => accept(&[]),
            AV_START => {
                let r = accept(&[]);
                self.av_send(handle, &r);
                self.start_stream();
                return;
            }
            AV_SUSPEND => {
                self.stop_stream();
                accept(&[])
            }
            AV_CLOSE | AV_ABORT => {
                self.stop_stream();
                self.link.av.config = None;
                accept(&[])
            }
            // General reject.
            _ => vec![label << 4 | 1, signal],
        };
        self.av_send(handle, &r);
    }

    /// SBC settings from a configuration's capabilities (category, length,
    /// data...), if they are ones the encoder does.
    fn sbc_config(caps: &[u8]) -> Option<SbcConfig> {
        let mut at = 0;
        while at + 2 <= caps.len() {
            let (cat, len) = (caps[at], caps[at + 1] as usize);
            let d = caps.get(at + 2..at + 2 + len)?;
            if cat == 7 && len >= 6 && d[1] == 0 {
                let b = [d[2], d[3], d[4], d[5]];
                if b[0] & 0x10 == 0 || b[1] & 0x10 == 0 || b[1] & 0x04 == 0 || b[0] & 0x03 == 0 {
                    return None; // not 48 kHz, 16 blocks, 8 sub-bands, stereo/joint
                }
                return Some(SbcConfig { rate: 3, joint: b[0] & 0x02 == 0, snr: b[1] & 0x01 == 0, bitpool: b[3].min(MAX_BITPOOL).max(b[2]), bytes: b });
            }
            at += 2 + len;
        }
        None
    }

    /// Send an AVDTP command and wait for its answer: the response's
    /// parameters, or why not.
    fn av_command(&mut self, handle: u16, signal: u8, params: &[u8]) -> Result<Vec<u8>, String> {
        let label = self.link.av.label;
        self.link.av.label = (label + 1) & 0xF;
        self.link.av.resp = None;
        let mut m = vec![label << 4, signal];
        m.extend_from_slice(params);
        self.av_send(handle, &m);
        self.wait_until(5_000, |s| s.link.av.resp.as_ref().is_some_and(|r| r.0 == label) || s.link.av.sig.is_none());
        match self.link.av.resp.take() {
            Some((l, true, p)) if l == label => Ok(p),
            Some((l, false, p)) if l == label => Err(format!("AVDTP signal {:#04x} refused ({:02x?})", signal, p)),
            _ => Err(format!("AVDTP signal {:#04x}: no answer", signal)),
        }
    }

    /// BT PLAY: audio to a paired device.
    pub(super) fn play(&mut self, addr: [u8; 6], bitpool: u8) {
        self.link.want_bitpool = bitpool;
        let name = self.name_of(&addr);
        self.set_audio(&format!("connecting to {}", name));
        let result = self.play_inner(addr, &name);
        match result {
            Ok(()) => {}
            Err(why) => {
                crate::serial_println!("[BT] audio: {}", why);
                self.set_audio(&format!("{}: {}", name, why));
                self.fault.get_or_insert(super::Fault::Sound);
            }
        }
    }

    fn play_inner(&mut self, addr: [u8; 6], name: &str) -> Result<(), String> {
        crate::serial_println!("[BT] audio: BT PLAY {}", name);
        if self.acl_out.is_none() {
            return Err(String::from("this adapter has no data endpoint"));
        }
        self.step("BT PLAY: securing the link");
        let handle = self.secure_link(addr, name)?;
        crate::serial_println!("[BT] audio: link {:#x} secure; AVDTP channel {:?}, configured {}, media {:?}", handle, self.link.av.sig, self.link.av.config.is_some(), self.link.av.media);
        // One stream at a time: other headphones let go now that these have
        // answered, and one already on these starts again.
        let old = self.link.av.handle;
        if self.link.av.sig.is_some() && old != handle {
            self.stop_audio_on(old);
            self.wait_until(2_000, |s| s.link.av.handle != old || s.link.av.sig.is_none());
        } else if self.link.av.streaming {
            self.stop_stream();
            let seid = self.link.av.remote_seid;
            let _ = self.av_command(handle, AV_SUSPEND, &[seid << 2]);
        }
        self.step("BT PLAY: setting up the stream");
        self.link.av.name = String::from(name);
        // The other side may have set the stream up already.
        if self.link.av.sig.is_none() || self.link.av.handle != handle {
            self.open_channel(handle, PSM_AVDTP)?;
        }
        self.link.av.name = String::from(name);
        if self.link.av.config.is_none() || self.link.av.media.is_none() {
            self.set_audio(&format!("setting up the stream to {}", name));
            let found = self.av_command(handle, AV_DISCOVER, &[])?;
            // End points: seid << 2 | in use << 1, media type << 4 | sink << 3.
            let sinks: Vec<u8> = found.chunks(2).filter(|e| e.len() == 2 && e[0] & 2 == 0 && e[1] >> 4 == 0 && e[1] & 0x08 != 0).map(|e| e[0] >> 2).collect();
            let mut chosen = None;
            for seid in sinks {
                let caps = self.av_command(handle, AV_GET_CAPS, &[seid << 2])?;
                if let Some(c) = Self::pick_sbc(&caps) {
                    chosen = Some((seid, c));
                    break;
                }
            }
            let (seid, c) = chosen.ok_or("no SBC sink it can take (48 kHz, stereo)")?;
            let mut set = vec![seid << 2, OUR_SEID << 2, 0x01, 0x00, 0x07, 0x06, 0x00, 0x00];
            set.extend_from_slice(&c.bytes);
            self.av_command(handle, AV_SET_CONFIG, &set)?;
            self.link.av.remote_seid = seid;
            self.link.av.config = Some(c);
            self.av_command(handle, AV_OPEN, &[seid << 2])?;
            if self.link.av.media.is_none() {
                self.open_channel(handle, PSM_AVDTP)?;
            }
        }
        let seid = self.link.av.remote_seid;
        self.av_command(handle, AV_START, &[seid << 2])?;
        self.start_stream();
        Ok(())
    }

    /// Our choice from a sink's SBC capabilities.
    fn pick_sbc(caps: &[u8]) -> Option<SbcConfig> {
        let mut at = 0;
        while at + 2 <= caps.len() {
            let (cat, len) = (caps[at], caps[at + 1] as usize);
            let d = caps.get(at + 2..at + 2 + len)?;
            if cat == 7 && len >= 6 && d[1] == 0 {
                let (a, b, min, max) = (d[2], d[3], d[4], d[5]);
                if a & 0x10 == 0 || b & 0x10 == 0 || b & 0x04 == 0 {
                    return None;
                }
                let mode = if a & 0x02 != 0 { 0x02 } else if a & 0x01 != 0 { 0x01 } else { return None };
                let alloc = if b & 0x01 != 0 { 0x01 } else { 0x02 };
                let top = max.min(MAX_BITPOOL);
                if top < min.max(2) {
                    return None;
                }
                let bytes = [0x10 | mode, 0x10 | 0x04 | alloc, min.max(2), top];
                return Some(SbcConfig { rate: 3, joint: mode == 0x01, snr: alloc == 0x02, bitpool: top, bytes });
            }
            at += 2 + len;
        }
        None
    }

    // -----| the media |-----

    fn set_audio(&self, s: &str) {
        info(|i| i.audio = Some(String::from(s)));
    }

    fn start_stream(&mut self) {
        let Some(c) = self.link.av.config else { return };
        if self.link.av.media.is_none() {
            crate::serial_println!("[BT] audio: start without a media channel");
            return;
        }
        let handle = self.link.av.handle;
        self.link_policy(handle, false);
        self.wake_link(handle);
        self.flush_timeout(handle, 960);
        // Remote features (EDR?) into the log; then the bit pool asked
        // for, within what was configured.
        let _ = self.command(0x041B, &handle.to_le_bytes());
        let bitpool = self.link.want_bitpool.clamp(c.bytes[2].max(2), c.bytes[3].max(2));
        self.link.stats_ms = crate::arch::time::now_ms();
        let av = &mut self.link.av;
        av.enc = Some(sbc::Encoder::new(c.rate, c.joint, c.snr, bitpool));
        av.streaming = true;
        av.start_ms = crate::arch::time::now_ms();
        av.sent = 0;
        crate::drivers::audio::set_bluetooth(true);
        info(|i| i.playing = i.connections.iter().find(|c| c.0 == handle).map(|c| c.1));
        antennas(true);
        let what = format!("playing on {} (SBC 48 kHz {}, bit pool {} of {}..{})", av.name, if c.joint { "joint stereo" } else { "stereo" }, bitpool, c.bytes[2], c.bytes[3]);
        crate::serial_println!("[BT] audio: {}", what);
        self.set_audio(&what);
        super::tell(true, "Bluetooth audio", &format!("Sound now plays on {}", self.link.av.name));
    }

    pub(super) fn stop_stream(&mut self) {
        if self.link.av.streaming {
            self.link.av.streaming = false;
            self.link.av.enc = None;
            let handle = self.link.av.handle;
            self.link_policy(handle, true);
            self.flush_timeout(handle, 0);
            antennas(false);
            crate::drivers::audio::set_bluetooth(false);
            info(|i| i.playing = None);
            crate::serial_println!("[BT] audio: stopped after {} s", self.link.av.sent / 48_000);
            self.set_audio("stopped: sound plays on the PC again");
        }
    }

    /// BT STOP: close the stream, and the connection.
    pub(super) fn stop_audio(&mut self) {
        self.stop_audio_on(self.link.av.handle);
    }

    /// The same for the connection `handle`. False, and nothing is done, if
    /// the stream isn't on it.
    pub(super) fn stop_audio_on(&mut self, handle: u16) -> bool {
        if self.link.av.handle != handle {
            return false;
        }
        let had = self.link.av.sig.is_some();
        self.stop_stream();
        if had {
            let seid = self.link.av.remote_seid;
            let _ = self.av_command(handle, AV_CLOSE, &[seid << 2]);
            let _ = self.command(super::OP_DISCONNECT, &[handle as u8, (handle >> 8) as u8, 0x13]);
        }
        had
    }

    /// From the run loop and waits: send the media that's due.
    pub(super) fn stream_tick(&mut self) {
        if !self.link.av.streaming {
            return;
        }
        let Some(media) = self.link.av.media else { return };
        let Some((remote, mtu)) = self.link.channels.iter().find(|c| c.local == media).map(|c| (c.remote, c.mtu)) else { return };
        let handle = self.link.av.handle;
        let flen = match &self.link.av.enc {
            Some(e) => e.frame_len(),
            None => return,
        };
        self.radio_stats(handle);
        let per = ((mtu as usize).saturating_sub(13) / flen).clamp(1, FRAMES_PER_PACKET);
        let samples = per * sbc::Encoder::SAMPLES;
        let now = crate::arch::time::now_ms();
        let due = (now - self.link.av.start_ms + LEAD_MS) * 48;
        // Far behind (the thread was held up): skip, rather than flood.
        if due > self.link.av.sent + 48 * (LEAD_MS + 450) {
            let skip = due - self.link.av.sent - 48 * LEAD_MS;
            self.link.av.sent += skip;
            self.link.av.timestamp = self.link.av.timestamp.wrapping_add(skip as u32);
        }
        let mut pcm = vec![0i16; samples * 2];
        while self.link.av.sent + samples as u64 <= due {
            // Only with a buffer to spare (one stays for signalling); a
            // packet that can't go now goes later, or is skipped above.
            if self.link.credits < 2 {
                if self.link.sniffing.contains(&handle) {
                    self.wake_link(handle);
                }
                return;
            }
            crate::drivers::audio::pull(&mut pcm);
            let av = &mut self.link.av;
            let mut pkt = Vec::with_capacity(13 + per * flen);
            pkt.extend_from_slice(&[0x80, 0x60]);
            pkt.extend_from_slice(&av.seq.to_be_bytes());
            pkt.extend_from_slice(&av.timestamp.to_be_bytes());
            pkt.extend_from_slice(&1u32.to_be_bytes());
            pkt.push(per as u8);
            let Some(enc) = av.enc.as_mut() else { return };
            for f in pcm.chunks(sbc::Encoder::SAMPLES * 2) {
                enc.encode(f, &mut pkt);
            }
            av.seq = av.seq.wrapping_add(1);
            av.timestamp = av.timestamp.wrapping_add(samples as u32);
            av.sent += samples as u64;
            if let Err(why) = self.l2cap_send_as(handle, remote, &pkt, true) {
                crate::serial_println!("[BT] audio: {}", why);
                self.stop_stream();
                return;
            }
        }
    }
}

/// The 7265's Wi-Fi side holds the antennas it shares with this Bluetooth
/// core unless told otherwise: hand them over while audio plays.
fn antennas(on: bool) {
    for _ in 0..50 {
        if crate::drivers::net::iwlwifi::WIFI.is_locked() {
            super::sleep_ms(4);
            continue;
        }
        if let Some(what) = crate::drivers::net::iwlwifi::bluetooth_audio(on) {
            crate::serial_println!("[BT] {}", what);
        }
        return;
    }
    crate::serial_println!("[BT] antennas: Wi-Fi busy, left as they were");
}
