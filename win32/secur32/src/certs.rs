//! crypt32's certificate and message functions, for the certificates
//! Schannel hands out and the ones in a signed file (PKCS #7, and the
//! Authenticode signature inside a program or DLL).
//!
//! A store holds certificates from one place: a TLS server's chain, or a
//! signature's certificates (CryptQueryObject). Each certificate has a real
//! CERT_INFO (serial, names, dates, key, extensions). A store lasts while
//! anything refers to it: its own handle and each certificate context handed
//! out, as on Windows (CertEnumCertificatesInStore and
//! CertFindCertificateInStore free the `prev` context passed to them).

use crate::der::{self, Flat, Tlv};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

#[link(name = "kernel32")]
extern "system" {
    fn SetLastError(e: u32);
}

pub fn set_error(e: u32) {
    unsafe { SetLastError(e) }
}

pub const CRYPT_E_NOT_FOUND: u32 = 0x8009_2004;
pub const CRYPT_E_NO_MATCH: u32 = 0x8009_2009;
pub const CRYPT_E_INVALID_INDEX: u32 = 0x8009_1008;
pub const CRYPT_E_INVALID_MSG_TYPE: u32 = 0x8009_1004;
pub const CRYPT_E_SELF_SIGNED: u32 = 0x8009_2007;
pub const CRYPT_E_FILE_ERROR: u32 = 0x8009_2003;
const ERROR_MORE_DATA: u32 = 234;
const E_INVALIDARG: u32 = 0x8007_0057;

const X509_PKCS7: u32 = 0x0001_0001;

// -----| certificates |-----

/// A certificate taken apart.
pub struct Cert<'a> {
    pub tbs: Tlv<'a>,
    pub version: u32,
    pub serial: Tlv<'a>,
    pub sig_alg: Tlv<'a>,
    pub issuer: Tlv<'a>,
    pub not_before: Tlv<'a>,
    pub not_after: Tlv<'a>,
    pub subject: Tlv<'a>,
    pub spki: Tlv<'a>,
    /// The Extension SEQUENCEs.
    pub extensions: Vec<Tlv<'a>>,
    pub outer_alg: Tlv<'a>,
    pub signature: Tlv<'a>,
}

pub fn parse_cert(d: &[u8]) -> Option<Cert<'_>> {
    let (c, _) = der::read(d)?;
    let mut top = c.expect(der::SEQ)?.items();
    let tbs = top.next()?.expect(der::SEQ)?;
    let outer_alg = top.next()?.expect(der::SEQ)?;
    let signature = top.next()?.expect(der::BITS)?;
    let mut it = tbs.items().peekable();
    let mut version = 0;
    if it.peek()?.tag == 0xA0 {
        let v = it.next()?;
        let (n, _) = der::read(v.body)?;
        version = *n.body.last()? as u32;
    }
    let serial = it.next()?.expect(der::INT)?;
    let sig_alg = it.next()?.expect(der::SEQ)?;
    let issuer = it.next()?.expect(der::SEQ)?;
    let validity = it.next()?.expect(der::SEQ)?;
    let subject = it.next()?.expect(der::SEQ)?;
    let spki = it.next()?.expect(der::SEQ)?;
    let mut extensions = Vec::new();
    for t in it {
        if t.tag == 0xA3 {
            let (seq, _) = der::read(t.body)?;
            extensions = seq.items().collect();
        }
    }
    let mut v = validity.items();
    let (not_before, not_after) = (v.next()?, v.next()?);
    Some(Cert { tbs, version, serial, sig_alg, issuer, not_before, not_after, subject, spki, extensions, outer_alg, signature })
}

impl<'a> Cert<'a> {
    /// An extension's value (the OCTET STRING's contents) by OID contents.
    pub fn extension(&self, oid: &[u8]) -> Option<&'a [u8]> {
        self.extensions.iter().find_map(|e| {
            let mut it = e.items();
            if it.next()?.body != oid {
                return None;
            }
            it.find(|t| t.tag == der::OCTETS).map(|t| t.body)
        })
    }
    /// The SubjectPublicKeyInfo's key bits (without the unused-bits byte).
    pub fn key(&self) -> Option<&'a [u8]> {
        let bits = self.spki.items().nth(1)?.expect(der::BITS)?;
        bits.body.get(1..)
    }
    /// Valid at this time (Unix seconds)?
    pub fn valid_at(&self, unix: u64) -> bool {
        let ft = unix.saturating_add(11_644_473_600).saturating_mul(10_000_000);
        matches!((der::filetime(&self.not_before), der::filetime(&self.not_after)), (Some(a), Some(b)) if a <= ft && ft <= b)
    }
}

/// CERT_INFO (0xD0 bytes) for a certificate.
fn cert_info(c: &Cert<'_>) -> Flat {
    let mut f = Flat::new(0xD0);
    f.u32(0, c.version);
    f.blob(0x08, &der::le_integer(c.serial.body));
    f.algorithm(0x18, &c.sig_alg);
    f.blob(0x30, c.issuer.whole);
    f.u64(0x40, der::filetime(&c.not_before).unwrap_or(0));
    f.u64(0x48, der::filetime(&c.not_after).unwrap_or(0));
    f.blob(0x50, c.subject.whole);
    let mut spki = c.spki.items();
    if let Some(alg) = spki.next() {
        f.algorithm(0x60, &alg);
    }
    if let Some(bits) = spki.next() {
        if let Some((&unused, key)) = bits.body.split_first() {
            f.blob(0x78, key);
            f.u32(0x88, unused as u32);
        }
    }
    f.u32(0xC0, c.extensions.len() as u32);
    if !c.extensions.is_empty() {
        let arr = f.reserve(0x20 * c.extensions.len());
        f.ptr(0xC8, arr);
        for (i, e) in c.extensions.iter().enumerate() {
            let at = arr + 0x20 * i;
            let mut it = e.items();
            if let Some(oid) = it.next() {
                let s = f.cstr(&der::oid_string(oid.body));
                f.ptr(at, s);
            }
            for t in it {
                match t.tag {
                    der::BOOL => f.u32(at + 8, (t.body.first() == Some(&0xFF)) as u32),
                    der::OCTETS => f.blob(at + 0x10, t.body),
                    _ => {}
                }
            }
        }
    }
    f
}

/// CERT_CONTEXT, with its CERT_INFO behind it.
#[repr(C)]
pub struct CertContext {
    encoding: u32,
    pub der: *const u8,
    pub der_len: u32,
    info: *const u8,
    pub store: *mut CertStore,
    info_buf: Box<[u64]>,
    /// The OCSP response that came with it (CERT_OCSP_RESPONSE_PROP_ID on
    /// Windows); empty when there was none.
    pub stapled: Vec<u8>,
}

impl CertContext {
    pub fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.der, self.der_len as usize) }
    }
}

pub struct CertStore {
    pub contexts: Vec<*mut CertContext>,
    ders: Vec<Vec<u8>>,
    refs: AtomicUsize,
}

/// Held while a store's list is read or added to: programs share stores
/// between threads.
static LISTS: Mutex<()> = Mutex::new(());

fn list_lock() -> MutexGuard<'static, ()> {
    LISTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// A store holding these certificates, with `refs` references to begin with.
pub fn make_store<D: AsRef<[u8]>>(certs: &[D], refs: usize) -> *mut CertStore {
    let store = Box::into_raw(Box::new(CertStore { contexts: Vec::new(), ders: Vec::new(), refs: AtomicUsize::new(refs) }));
    for c in certs {
        push(store, c.as_ref().to_vec());
    }
    store
}

/// One more certificate at the end of a store.
fn push(store: *mut CertStore, d: Vec<u8>) {
    let info_buf = parse_cert(&d).map(|c| cert_info(&c).boxed()).unwrap_or_else(|| vec![0u64; 0xD0 / 8].into_boxed_slice());
    let ctx = Box::into_raw(Box::new(CertContext { encoding: X509_PKCS7, der: d.as_ptr(), der_len: d.len() as u32, info: info_buf.as_ptr() as *const u8, store, info_buf, stapled: Vec::new() }));
    let s = unsafe { &mut *store };
    // The bytes stay where they are when the list of them grows.
    s.ders.push(d);
    s.contexts.push(ctx);
}

/// The certificates in a store, copied.
pub fn store_certs(store: *const CertStore) -> Vec<Vec<u8>> {
    let _l = list_lock();
    if store.is_null() { Vec::new() } else { unsafe { (*store).ders.clone() } }
}

fn context_of<'a>(ctx: *const CertContext) -> Option<&'a CertContext> {
    (!ctx.is_null()).then(|| unsafe { &*ctx })
}

/// One reference fewer to a store; the last frees it with its certificates.
fn release(store: *mut CertStore) {
    if store.is_null() {
        return;
    }
    if unsafe { (*store).refs.fetch_sub(1, Ordering::AcqRel) } == 1 {
        unsafe {
            for &c in &(*store).contexts {
                drop(Box::from_raw(c));
            }
            drop(Box::from_raw(store));
        }
    }
}

/// Hands out a store's certificate: one more reference.
fn hand_out(store: *mut CertStore, i: usize) -> *const CertContext {
    let s = unsafe { &*store };
    s.refs.fetch_add(1, Ordering::Relaxed);
    s.contexts[i]
}

/// The first certificate after `prev` (from the start when NULL) that
/// `matches`; `prev` is freed.
unsafe fn find_after(store: *mut CertStore, prev: *const CertContext, matches: impl Fn(&CertContext) -> bool) -> *const CertContext {
    if store.is_null() {
        set_error(E_INVALIDARG);
        return std::ptr::null();
    }
    let lock = list_lock();
    let s = unsafe { &*store };
    let start = if prev.is_null() { 0 } else { s.contexts.iter().position(|&c| c as *const _ == prev).map_or(s.contexts.len(), |i| i + 1) };
    let found = (start..s.contexts.len()).find(|&i| matches(unsafe { &*s.contexts[i] }));
    let out = found.map_or(std::ptr::null(), |i| hand_out(store, i));
    drop(lock);
    if let Some(p) = context_of(prev) {
        release(p.store);
    }
    if out.is_null() {
        set_error(CRYPT_E_NOT_FOUND);
    }
    out
}

/// The next certificate after `prev` (the first when `prev` is NULL).
#[no_mangle]
pub unsafe extern "system" fn CertEnumCertificatesInStore(store: *mut CertStore, prev: *const CertContext) -> *const CertContext {
    unsafe { find_after(store, prev, |_| true) }
}

#[no_mangle]
pub unsafe extern "system" fn CertDuplicateCertificateContext(ctx: *const CertContext) -> *const CertContext {
    if let Some(c) = context_of(ctx) {
        if !c.store.is_null() {
            unsafe { (*c.store).refs.fetch_add(1, Ordering::Relaxed) };
        }
    }
    ctx
}

#[no_mangle]
pub unsafe extern "system" fn CertFreeCertificateContext(ctx: *const CertContext) -> i32 {
    if let Some(c) = context_of(ctx) {
        release(c.store);
    }
    1
}

#[no_mangle]
pub unsafe extern "system" fn CertCloseStore(store: *mut CertStore, _flags: u32) -> i32 {
    release(store);
    1
}

#[no_mangle]
pub unsafe extern "system" fn CertDuplicateStore(store: *mut CertStore) -> *mut CertStore {
    if !store.is_null() {
        unsafe { (*store).refs.fetch_add(1, Ordering::Relaxed) };
    }
    store
}

const CERT_STORE_PROV_MEMORY: usize = 2;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const CRYPT_E_EXISTS: u32 = 0x8009_2005;
const CRYPT_E_ASN1_BADTAG: u32 = 0x8009_310B;

/// Memory stores only: there are no system certificate stores.
#[no_mangle]
pub unsafe extern "system" fn CertOpenStore(provider: usize, _encoding: u32, _crypt: usize, _flags: u32, _para: *const u8) -> *mut CertStore {
    let memory = provider == CERT_STORE_PROV_MEMORY || (provider > 0xFFFF && unsafe { ansi(provider as *const u8) } == "Memory");
    if !memory {
        set_error(ERROR_FILE_NOT_FOUND);
        return std::ptr::null_mut();
    }
    make_store::<Vec<u8>>(&[], 1)
}

#[no_mangle]
pub unsafe extern "system" fn CertCreateCertificateContext(_encoding: u32, der: *const u8, len: u32) -> *const CertContext {
    let d = if der.is_null() { &[][..] } else { unsafe { std::slice::from_raw_parts(der, len as usize) } };
    if parse_cert(d).is_none() {
        set_error(CRYPT_E_ASN1_BADTAG);
        return std::ptr::null();
    }
    unsafe { (&(*make_store(&[d], 1)).contexts)[0] }
}

/// Adds a copy of a certificate. The dispositions differ in what happens when
/// the store has it already (the same issuer and serial number):
/// CERT_STORE_ADD_NEW (1) fails, USE_EXISTING (2) keeps it, REPLACE_EXISTING
/// (3) isn't offered here once there is one, and ALWAYS (4) adds another.
unsafe fn add(store: *mut CertStore, d: &[u8], disposition: u32, out: *mut *const CertContext) -> i32 {
    if store.is_null() || !(1..=4).contains(&disposition) {
        set_error(E_INVALIDARG);
        return 0;
    }
    let Some(new) = parse_cert(d) else {
        set_error(CRYPT_E_ASN1_BADTAG);
        return 0;
    };
    let _l = list_lock();
    let have = unsafe { &(*store).ders }.iter().position(|e| parse_cert(e).is_some_and(|c| c.issuer.whole == new.issuer.whole && c.serial.body == new.serial.body));
    let i = match (have, disposition) {
        (Some(i), 2) => i,
        (Some(i), 3) if unsafe { (&(*store).ders)[i] == d } => i,
        (Some(_), 1 | 3) => {
            set_error(CRYPT_E_EXISTS);
            return 0;
        }
        _ => {
            push(store, d.to_vec());
            unsafe { (*store).ders.len() - 1 }
        }
    };
    if !out.is_null() {
        unsafe { *out = hand_out(store, i) };
    }
    1
}

#[no_mangle]
pub unsafe extern "system" fn CertAddCertificateContextToStore(store: *mut CertStore, ctx: *const CertContext, disposition: u32, out: *mut *const CertContext) -> i32 {
    let Some(c) = context_of(ctx) else {
        set_error(E_INVALIDARG);
        return 0;
    };
    unsafe { add(store, &c.bytes().to_vec(), disposition, out) }
}

#[no_mangle]
pub unsafe extern "system" fn CertAddEncodedCertificateToStore(store: *mut CertStore, _encoding: u32, der: *const u8, len: u32, disposition: u32, out: *mut *const CertContext) -> i32 {
    let d = if der.is_null() { &[][..] } else { unsafe { std::slice::from_raw_parts(der, len as usize) } };
    unsafe { add(store, d, disposition, out) }
}

/// An integer blob (least significant byte first) without its high zeros.
fn trim(b: &[u8]) -> &[u8] {
    let mut n = b.len();
    while n > 1 && b[n - 1] == 0 {
        n -= 1;
    }
    &b[..n]
}

unsafe fn blob<'a>(p: *const u8) -> &'a [u8] {
    let (n, d) = unsafe { (*(p as *const u32), *(p.add(8) as *const *const u8)) };
    if n == 0 || d.is_null() {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(d, n as usize) }
    }
}

const CERT_FIND_ANY: u32 = 0;
const CERT_FIND_SHA1_HASH: u32 = 0x1_0000;
const CERT_FIND_SUBJECT_CERT: u32 = 0xB_0000;
const CERT_FIND_SUBJECT_STR_A: u32 = 0x7_0007;
const CERT_FIND_SUBJECT_STR_W: u32 = 0x8_0007;
const CERT_FIND_ISSUER_STR_A: u32 = 0x7_0004;
const CERT_FIND_ISSUER_STR_W: u32 = 0x8_0004;

pub unsafe fn wide(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, n) })
}

pub unsafe fn ansi(p: *const u8) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { std::ffi::CStr::from_ptr(p as *const std::ffi::c_char) }.to_string_lossy().into_owned()
}

#[no_mangle]
pub unsafe extern "system" fn CertFindCertificateInStore(store: *mut CertStore, _encoding: u32, _flags: u32, find: u32, para: *const u8, prev: *const CertContext) -> *const CertContext {
    match find {
        CERT_FIND_ANY => unsafe { find_after(store, prev, |_| true) },
        CERT_FIND_SUBJECT_CERT if !para.is_null() => {
            let (serial, issuer) = unsafe { (trim(blob(para.add(0x08))).to_vec(), blob(para.add(0x30)).to_vec()) };
            unsafe {
                find_after(store, prev, |c| {
                    parse_cert(c.bytes()).is_some_and(|p| p.issuer.whole == issuer.as_slice() && trim(&der::le_integer(p.serial.body)) == serial.as_slice())
                })
            }
        }
        CERT_FIND_SHA1_HASH if !para.is_null() => {
            let want = unsafe { blob(para) }.to_vec();
            unsafe { find_after(store, prev, |c| ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, c.bytes()).as_ref() == want.as_slice()) }
        }
        CERT_FIND_SUBJECT_STR_A | CERT_FIND_SUBJECT_STR_W | CERT_FIND_ISSUER_STR_A | CERT_FIND_ISSUER_STR_W => {
            let s = if find >> 16 == 8 { unsafe { wide(para as *const u16) } } else { unsafe { ansi(para) } }.to_lowercase();
            let issuer = find & 0xFFFF == 4;
            unsafe {
                find_after(store, prev, |c| {
                    parse_cert(c.bytes()).is_some_and(|p| {
                        let name = if issuer { p.issuer } else { p.subject };
                        der::name_attrs(&name).iter().any(|(_, v)| der::text(v).is_some_and(|t| t.to_lowercase().contains(&s)))
                    })
                })
            }
        }
        _ => {
            set_error(E_INVALIDARG);
            std::ptr::null()
        }
    }
}

// -----| names |-----

const OID_CN: &[u8] = &[0x55, 4, 3];
const OID_OU: &[u8] = &[0x55, 4, 11];
const OID_O: &[u8] = &[0x55, 4, 10];
const OID_EMAIL: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 1, 9, 1];
const OID_SAN: &[u8] = &[0x55, 29, 17];

fn short_name(oid: &[u8]) -> Option<&'static str> {
    Some(match oid {
        [0x55, 4, n] => match n {
            3 => "CN",
            4 => "SN",
            5 => "SERIALNUMBER",
            6 => "C",
            7 => "L",
            8 => "S",
            9 => "STREET",
            10 => "O",
            11 => "OU",
            12 => "T",
            42 => "G",
            _ => return None,
        },
        OID_EMAIL => "E",
        [0x09, 0x92, 0x26, 0x89, 0x93, 0xF2, 0x2C, 0x64, 1, 25] => "DC",
        _ => return None,
    })
}

/// The first value of an attribute in a Name.
fn attr(name: &Tlv<'_>, oid: &[u8]) -> Option<String> {
    der::name_attrs(name).iter().find(|(o, _)| *o == oid).and_then(|(_, v)| der::text(v))
}

/// A subjectAltName entry of this kind ([1] email, [2] DNS, [6] URL).
fn alt_name(c: &Cert<'_>, kind: u8) -> Option<String> {
    let (seq, _) = der::read(c.extension(OID_SAN)?)?;
    seq.items().find(|t| t.tag == 0x80 | kind).map(|t| String::from_utf8_lossy(t.body).into_owned())
}

/// A Name as text: "C=x, O=y" (X.500) or just the values (simple), in the
/// Name's order or reversed.
fn name_string(name: &Tlv<'_>, x500: bool, reverse: bool) -> String {
    let mut parts: Vec<String> = der::name_attrs(name)
        .iter()
        .filter_map(|(oid, v)| {
            let mut t = der::text(v)?;
            if t.contains([',', '+', '=', '"', '\n', '<', '>', '#', ';']) || t.starts_with(' ') || t.ends_with(' ') {
                t = format!("\"{}\"", t.replace('"', "\"\""));
            }
            Some(if !x500 {
                t
            } else {
                match short_name(oid) {
                    Some(k) => format!("{k}={t}"),
                    None => format!("OID.{}={t}", der::oid_string(oid)),
                }
            })
        })
        .collect();
    if reverse {
        parts.reverse();
    }
    parts.join(", ")
}

const CERT_NAME_EMAIL_TYPE: u32 = 1;
const CERT_NAME_RDN_TYPE: u32 = 2;
const CERT_NAME_ATTR_TYPE: u32 = 3;
const CERT_NAME_SIMPLE_DISPLAY_TYPE: u32 = 4;
const CERT_NAME_FRIENDLY_DISPLAY_TYPE: u32 = 5;
const CERT_NAME_DNS_TYPE: u32 = 6;
const CERT_NAME_URL_TYPE: u32 = 7;
const CERT_NAME_ISSUER_FLAG: u32 = 1;

unsafe fn get_name(ctx: *const CertContext, kind: u32, flags: u32, para: *const u8) -> String {
    let Some(c) = context_of(ctx) else { return String::new() };
    let Some(cert) = parse_cert(c.bytes()) else { return String::new() };
    let name = if flags & CERT_NAME_ISSUER_FLAG != 0 { cert.issuer } else { cert.subject };
    let issuer = flags & CERT_NAME_ISSUER_FLAG != 0;
    let san = |k| if issuer { None } else { alt_name(&cert, k) };
    let found = match kind {
        CERT_NAME_EMAIL_TYPE => san(1).or_else(|| attr(&name, OID_EMAIL)),
        CERT_NAME_RDN_TYPE => {
            // CERT_SIMPLE_NAME_STR (1, and with no type given) is values
            // only; the rest X.500 keys. In the Name's order unless
            // CERT_NAME_STR_REVERSE_FLAG.
            let str_type = if para.is_null() { 1 } else { unsafe { *(para as *const u32) } };
            Some(name_string(&name, str_type & 0xFF != 1, str_type & 0x0200_0000 != 0))
        }
        CERT_NAME_ATTR_TYPE => {
            let oid = unsafe { ansi(para) };
            der::oid_bytes(&oid).and_then(|o| attr(&name, &o))
        }
        CERT_NAME_SIMPLE_DISPLAY_TYPE | CERT_NAME_FRIENDLY_DISPLAY_TYPE => attr(&name, OID_CN)
            .or_else(|| attr(&name, OID_OU))
            .or_else(|| attr(&name, OID_O))
            .or_else(|| san(1))
            .or_else(|| san(2))
            .or_else(|| attr(&name, OID_EMAIL)),
        CERT_NAME_DNS_TYPE => san(2).or_else(|| attr(&name, OID_CN)),
        CERT_NAME_URL_TYPE => san(6),
        _ => None,
    };
    found.unwrap_or_default()
}

/// The name in `out` (`cch` characters, NUL included), or its length when
/// `out` is NULL. Returns the characters written (or needed) with the NUL.
unsafe fn give_text<T: Copy + Default>(chars: Vec<T>, out: *mut T, cch: u32) -> u32 {
    if out.is_null() || cch == 0 {
        return chars.len() as u32 + 1;
    }
    let n = chars.len().min(cch as usize - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(chars.as_ptr(), out, n);
        *out.add(n) = T::default();
    }
    n as u32 + 1
}

#[no_mangle]
pub unsafe extern "system" fn CertGetNameStringW(ctx: *const CertContext, kind: u32, flags: u32, para: *const u8, out: *mut u16, cch: u32) -> u32 {
    let s = unsafe { get_name(ctx, kind, flags, para) };
    unsafe { give_text(s.encode_utf16().collect(), out, cch) }
}

#[no_mangle]
pub unsafe extern "system" fn CertGetNameStringA(ctx: *const CertContext, kind: u32, flags: u32, para: *const u8, out: *mut u8, cch: u32) -> u32 {
    let s = unsafe { get_name(ctx, kind, flags, para) };
    unsafe { give_text(s.into_bytes(), out, cch) }
}

const CERT_STORE_SIGNATURE_FLAG: u32 = 1;
const CERT_STORE_TIME_VALIDITY_FLAG: u32 = 2;
const CERT_STORE_REVOCATION_FLAG: u32 = 4;
const CERT_STORE_NO_CRL_FLAG: u32 = 0x1_0000;

/// The certificate in `store` that issued `subject` (after `prev`). The
/// checks asked for in `flags` that pass are cleared from it.
#[no_mangle]
pub unsafe extern "system" fn CertGetIssuerCertificateFromStore(store: *mut CertStore, subject: *const CertContext, prev: *const CertContext, flags: *mut u32) -> *const CertContext {
    let Some(sub) = context_of(subject).and_then(|c| parse_cert(c.bytes())) else {
        set_error(E_INVALIDARG);
        return std::ptr::null();
    };
    let issuer = sub.issuer.whole.to_vec();
    let out = unsafe { find_after(store, prev, |c| parse_cert(c.bytes()).is_some_and(|p| p.subject.whole == issuer.as_slice())) };
    if out.is_null() {
        if sub.issuer.whole == sub.subject.whole {
            set_error(CRYPT_E_SELF_SIGNED);
        }
        return out;
    }
    if !flags.is_null() {
        let found = parse_cert(unsafe { (*out).bytes() });
        let mut f = unsafe { *flags };
        if let Some(iss) = &found {
            if f & CERT_STORE_SIGNATURE_FLAG != 0 && crate::trust::cert_signed_by(&sub, iss) {
                f &= !CERT_STORE_SIGNATURE_FLAG;
            }
            if f & CERT_STORE_TIME_VALIDITY_FLAG != 0 && iss.valid_at(crate::trust::now()) {
                f &= !CERT_STORE_TIME_VALIDITY_FLAG;
            }
        }
        if f & CERT_STORE_REVOCATION_FLAG != 0 {
            f |= CERT_STORE_NO_CRL_FLAG;
        }
        unsafe { *flags = f };
    }
    out
}

// -----| signed messages (PKCS #7) |-----

pub struct Signer<'a> {
    pub version: u32,
    pub issuer: Tlv<'a>,
    pub serial: Tlv<'a>,
    pub digest_alg: Tlv<'a>,
    pub auth: Option<Tlv<'a>>,
    pub enc_alg: Tlv<'a>,
    pub enc_digest: Tlv<'a>,
    pub unauth: Option<Tlv<'a>>,
}

pub struct Signed<'a> {
    pub content_type: Tlv<'a>,
    /// The content inside [0] EXPLICIT.
    pub content: Option<Tlv<'a>>,
    pub certs: Vec<Tlv<'a>>,
    pub signers: Vec<Signer<'a>>,
}

const OID_SIGNED_DATA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 1, 7, 2];

fn parse_signer(s: Tlv<'_>) -> Option<Signer<'_>> {
    let mut it = s.expect(der::SEQ)?.items().peekable();
    let version = *it.next()?.expect(der::INT)?.body.last()? as u32;
    let sid = it.next()?.expect(der::SEQ)?;
    let mut sid_it = sid.items();
    let (issuer, serial) = (sid_it.next()?, sid_it.next()?.expect(der::INT)?);
    let digest_alg = it.next()?;
    let auth = if it.peek()?.tag == 0xA0 { it.next() } else { None };
    let enc_alg = it.next()?;
    let enc_digest = it.next()?.expect(der::OCTETS)?;
    let unauth = it.next().filter(|t| t.tag == 0xA1);
    Some(Signer { version, issuer, serial, digest_alg, auth, enc_alg, enc_digest, unauth })
}

pub fn parse_signed(d: &[u8]) -> Option<Signed<'_>> {
    let (ci, _) = der::read(d)?;
    let mut top = ci.expect(der::SEQ)?.items();
    if top.next()?.expect(der::OID)?.body != OID_SIGNED_DATA {
        return None;
    }
    let (sd, _) = der::read(top.next()?.expect(0xA0)?.body)?;
    let mut it = sd.expect(der::SEQ)?.items().peekable();
    it.next()?.expect(der::INT)?;
    it.next()?.expect(der::SET)?;
    let encap = it.next()?.expect(der::SEQ)?;
    let mut e = encap.items();
    let content_type = e.next()?.expect(der::OID)?;
    let content = match e.next() {
        Some(t) if t.tag == 0xA0 => Some(der::read(t.body)?.0),
        _ => None,
    };
    let mut certs = Vec::new();
    if it.peek()?.tag == 0xA0 {
        certs = it.next()?.items().filter(|t| t.tag == der::SEQ).collect();
    }
    if it.peek()?.tag == 0xA1 {
        it.next();
    }
    let signers = it.next()?.expect(der::SET)?.items().map(parse_signer).collect::<Option<Vec<_>>>()?;
    Some(Signed { content_type, content, certs, signers })
}

/// CRYPT_ATTRIBUTES at `at` from a [0]/[1] attribute set.
fn put_attrs(f: &mut Flat, at: usize, attrs: Option<&Tlv<'_>>) {
    let Some(attrs) = attrs else { return };
    let list: Vec<Tlv> = attrs.items().collect();
    f.u32(at, list.len() as u32);
    if list.is_empty() {
        return;
    }
    let arr = f.reserve(0x18 * list.len());
    f.ptr(at + 8, arr);
    for (i, a) in list.iter().enumerate() {
        let me = arr + 0x18 * i;
        let mut it = a.items();
        if let Some(oid) = it.next() {
            let s = f.cstr(&der::oid_string(oid.body));
            f.ptr(me, s);
        }
        if let Some(set) = it.next() {
            let values: Vec<Tlv> = set.items().collect();
            f.u32(me + 8, values.len() as u32);
            if !values.is_empty() {
                let blobs = f.reserve(16 * values.len());
                f.ptr(me + 0x10, blobs);
                for (j, v) in values.iter().enumerate() {
                    f.blob(blobs + 16 * j, v.whole);
                }
            }
        }
    }
}

/// CMSG_SIGNER_INFO (0x88 bytes and what it points at).
pub fn signer_info(s: &Signer<'_>) -> Flat {
    let mut f = Flat::new(0x88);
    f.u32(0, s.version);
    f.blob(0x08, s.issuer.whole);
    f.blob(0x18, &der::le_integer(s.serial.body));
    f.algorithm(0x28, &s.digest_alg);
    f.algorithm(0x40, &s.enc_alg);
    f.blob(0x58, s.enc_digest.body);
    put_attrs(&mut f, 0x68, s.auth.as_ref());
    put_attrs(&mut f, 0x78, s.unauth.as_ref());
    f
}

/// HCRYPTMSG: a signed message, kept whole and read as asked.
pub struct Msg {
    pub der: Vec<u8>,
}

/// `f` into the caller's buffer, Windows style: the size when `data` is
/// NULL, ERROR_MORE_DATA when it's too small.
unsafe fn give(f: &Flat, data: *mut u8, size: *mut u32) -> i32 {
    if size.is_null() {
        set_error(E_INVALIDARG);
        return 0;
    }
    let need = f.len() as u32;
    let have = unsafe { *size };
    unsafe { *size = need };
    if data.is_null() {
        return 1;
    }
    if have < need {
        set_error(ERROR_MORE_DATA);
        return 0;
    }
    unsafe { f.write_to(data) };
    1
}

fn flat_of(bytes: &[u8]) -> Flat {
    let mut f = Flat::default();
    f.buf.extend_from_slice(bytes);
    f
}

const CMSG_TYPE_PARAM: u32 = 1;
const CMSG_CONTENT_PARAM: u32 = 2;
const CMSG_INNER_CONTENT_TYPE_PARAM: u32 = 4;
const CMSG_SIGNER_COUNT_PARAM: u32 = 5;
const CMSG_SIGNER_INFO_PARAM: u32 = 6;
const CMSG_SIGNER_CERT_INFO_PARAM: u32 = 7;
const CMSG_SIGNER_AUTH_ATTR_PARAM: u32 = 9;
const CMSG_SIGNER_UNAUTH_ATTR_PARAM: u32 = 10;
const CMSG_CERT_COUNT_PARAM: u32 = 11;
const CMSG_CERT_PARAM: u32 = 12;
const CMSG_CRL_COUNT_PARAM: u32 = 13;

#[no_mangle]
pub unsafe extern "system" fn CryptMsgGetParam(msg: *const Msg, param: u32, index: u32, data: *mut u8, size: *mut u32) -> i32 {
    let Some(m) = (unsafe { msg.as_ref() }) else {
        set_error(E_INVALIDARG);
        return 0;
    };
    let Some(s) = parse_signed(&m.der) else {
        set_error(CRYPT_E_INVALID_MSG_TYPE);
        return 0;
    };
    let signer = || s.signers.get(index as usize);
    let f = match param {
        CMSG_TYPE_PARAM => flat_of(&2u32.to_le_bytes()),
        CMSG_CONTENT_PARAM => flat_of(s.content.map_or(&[][..], |c| c.whole)),
        CMSG_INNER_CONTENT_TYPE_PARAM => {
            let mut f = Flat::default();
            f.cstr(&der::oid_string(s.content_type.body));
            f
        }
        CMSG_SIGNER_COUNT_PARAM => flat_of(&(s.signers.len() as u32).to_le_bytes()),
        CMSG_CERT_COUNT_PARAM => flat_of(&(s.certs.len() as u32).to_le_bytes()),
        CMSG_CRL_COUNT_PARAM => flat_of(&0u32.to_le_bytes()),
        CMSG_CERT_PARAM => match s.certs.get(index as usize) {
            Some(c) => flat_of(c.whole),
            None => {
                set_error(CRYPT_E_INVALID_INDEX);
                return 0;
            }
        },
        CMSG_SIGNER_INFO_PARAM | CMSG_SIGNER_CERT_INFO_PARAM | CMSG_SIGNER_AUTH_ATTR_PARAM | CMSG_SIGNER_UNAUTH_ATTR_PARAM => {
            let Some(sg) = signer() else {
                set_error(CRYPT_E_INVALID_INDEX);
                return 0;
            };
            match param {
                CMSG_SIGNER_INFO_PARAM => signer_info(sg),
                CMSG_SIGNER_CERT_INFO_PARAM => {
                    let mut f = Flat::new(0xD0);
                    f.blob(0x08, &der::le_integer(sg.serial.body));
                    f.blob(0x30, sg.issuer.whole);
                    f
                }
                _ => {
                    let mut f = Flat::new(0x10);
                    put_attrs(&mut f, 0, if param == CMSG_SIGNER_AUTH_ATTR_PARAM { sg.auth.as_ref() } else { sg.unauth.as_ref() });
                    f
                }
            }
        }
        _ => {
            set_error(CRYPT_E_INVALID_MSG_TYPE);
            return 0;
        }
    };
    unsafe { give(&f, data, size) }
}

#[no_mangle]
pub unsafe extern "system" fn CryptMsgClose(msg: *mut Msg) -> i32 {
    if !msg.is_null() {
        drop(unsafe { Box::from_raw(msg) });
    }
    1
}

// -----| CryptQueryObject |-----

const CERT_QUERY_OBJECT_FILE: u32 = 1;
const CERT_QUERY_OBJECT_BLOB: u32 = 2;
const CONTENT_CERT: u32 = 1;
const CONTENT_PKCS7_SIGNED: u32 = 8;
const CONTENT_PKCS7_SIGNED_EMBED: u32 = 10;

/// The file or blob a query names.
pub unsafe fn object_bytes(kind: u32, obj: *const u8) -> Result<Vec<u8>, u32> {
    match kind {
        CERT_QUERY_OBJECT_FILE => std::fs::read(unsafe { wide(obj as *const u16) }).map_err(|_| CRYPT_E_FILE_ERROR),
        CERT_QUERY_OBJECT_BLOB if !obj.is_null() => Ok(unsafe { blob(obj) }.to_vec()),
        _ => Err(E_INVALIDARG),
    }
}

/// What's in a file or blob, for the content types asked for: a program's
/// embedded signature, a PKCS #7 signed message, or a certificate.
#[no_mangle]
pub unsafe extern "system" fn CryptQueryObject(
    kind: u32,
    obj: *const u8,
    content_flags: u32,
    _format_flags: u32,
    _flags: u32,
    encoding: *mut u32,
    content_type: *mut u32,
    format_type: *mut u32,
    store_out: *mut *mut CertStore,
    msg_out: *mut *mut Msg,
    ctx_out: *mut *const CertContext,
) -> i32 {
    let data = match unsafe { object_bytes(kind, obj) } {
        Ok(d) => d,
        Err(e) => {
            set_error(e);
            return 0;
        }
    };
    let wanted = |t: u32| content_flags & (1 << t) != 0;
    let mut found: Option<(u32, Vec<u8>)> = None;
    if wanted(CONTENT_PKCS7_SIGNED_EMBED) {
        if let Ok(pe) = crate::trust::pe_signature(&data) {
            if parse_signed(pe.pkcs7).is_some() {
                found = Some((CONTENT_PKCS7_SIGNED_EMBED, pe.pkcs7.to_vec()));
            }
        }
    }
    if found.is_none() && wanted(CONTENT_PKCS7_SIGNED) && parse_signed(&data).is_some() {
        found = Some((CONTENT_PKCS7_SIGNED, data.clone()));
    }
    if found.is_none() && wanted(CONTENT_CERT) && parse_cert(&data).is_some() {
        let store = make_store(&[&data], 0);
        unsafe {
            for (p, v) in [(encoding, X509_PKCS7), (content_type, CONTENT_CERT), (format_type, 1)] {
                if !p.is_null() {
                    *p = v;
                }
            }
            if !store_out.is_null() {
                (*store).refs.fetch_add(1, Ordering::Relaxed);
                *store_out = store;
            }
            if !ctx_out.is_null() {
                *ctx_out = hand_out(store, 0);
            }
            if (*store).refs.load(Ordering::Relaxed) == 0 {
                (*store).refs.store(1, Ordering::Relaxed);
                release(store);
            }
        }
        return 1;
    }
    let Some((kind, pkcs7)) = found else {
        set_error(CRYPT_E_NO_MATCH);
        return 0;
    };
    unsafe {
        for (p, v) in [(encoding, X509_PKCS7), (content_type, kind), (format_type, 1)] {
            if !p.is_null() {
                *p = v;
            }
        }
        if !store_out.is_null() {
            let certs: Vec<Vec<u8>> = parse_signed(&pkcs7).map(|s| s.certs.iter().map(|c| c.whole.to_vec()).collect()).unwrap_or_default();
            *store_out = make_store(&certs, 1);
        }
        if !msg_out.is_null() {
            *msg_out = Box::into_raw(Box::new(Msg { der: pkcs7 }));
        }
    }
    1
}
