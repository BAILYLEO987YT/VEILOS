//! rev1 HOST OUT [CASE...]: connects to revsrv.py's servers, one for each case
//! in cases.txt, through Schannel with different SCH_CRED_* flags, then has
//! crypt32 build and judge the same certificate's chain. Writes what each
//! gave to OUT (and prints it); run.py compares.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::ptr::{null, null_mut};
use std::time::Instant;
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Security::Authentication::Identity::*;
use windows_sys::Win32::Security::Credentials::SecHandle;
use windows_sys::Win32::Security::Cryptography::*;

const CASES: &str = include_str!("cases.txt");
const FIRST_PORT: u16 = 47100;
const TLS12: u32 = 0x800;

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

struct Tls {
    cred: SecHandle,
    ctx: SecHandle,
}
impl Drop for Tls {
    fn drop(&mut self) {
        unsafe {
            DeleteSecurityContext(&self.ctx);
            FreeCredentialsHandle(&self.cred);
        }
    }
}

/// A handshake with these SCH_CRED flags: the context, or the error.
fn handshake(host: &str, name: &str, port: u16, flags: u32, protocols: u32) -> Result<Tls, i32> {
    unsafe {
        let mut sc: SCHANNEL_CRED = std::mem::zeroed();
        sc.dwVersion = SCHANNEL_CRED_VERSION;
        sc.dwFlags = flags | SCH_CRED_NO_DEFAULT_CREDS;
        sc.grbitEnabledProtocols = protocols;
        let mut cred: SecHandle = std::mem::zeroed();
        let r = AcquireCredentialsHandleW(null(), w("Microsoft Unified Security Protocol Provider").as_ptr(), SECPKG_CRED_OUTBOUND, null(), &sc as *const _ as *const _, None, null(), &mut cred, null_mut());
        if r != 0 {
            return Err(r);
        }
        let mut t = Tls { cred, ctx: std::mem::zeroed() };
        let mut sock = TcpStream::connect((host, port)).map_err(|e| {
            println!("connect: {e:?}");
            1
        })?;
        let target = w(name);
        let req = ISC_REQ_ALLOCATE_MEMORY | ISC_REQ_STREAM | ISC_REQ_CONFIDENTIALITY;
        let mut data: Vec<u8> = Vec::new();
        let mut first = true;
        loop {
            let mut ins = [SecBuffer { cbBuffer: data.len() as u32, BufferType: SECBUFFER_TOKEN, pvBuffer: data.as_mut_ptr() as _ }, SecBuffer { cbBuffer: 0, BufferType: SECBUFFER_EMPTY, pvBuffer: null_mut() }];
            let inp = SecBufferDesc { ulVersion: 0, cBuffers: 2, pBuffers: ins.as_mut_ptr() };
            let mut outs = [SecBuffer { cbBuffer: 0, BufferType: SECBUFFER_TOKEN, pvBuffer: null_mut() }];
            let mut out = SecBufferDesc { ulVersion: 0, cBuffers: 1, pBuffers: outs.as_mut_ptr() };
            let mut attrs = 0;
            let old = t.ctx;
            let r = InitializeSecurityContextW(&t.cred, if first { null() } else { &old }, target.as_ptr(), req, 0, 0, if first { null() } else { &inp }, 0, &mut t.ctx, &mut out, &mut attrs, null_mut());
            first = false;
            if !outs[0].pvBuffer.is_null() {
                let _ = sock.write_all(std::slice::from_raw_parts(outs[0].pvBuffer as *const u8, outs[0].cbBuffer as usize));
                FreeContextBuffer(outs[0].pvBuffer);
            }
            match r {
                0 => return Ok(t),
                0x90312 => {
                    let extra = if ins[1].BufferType == SECBUFFER_EXTRA { ins[1].cbBuffer as usize } else { 0 };
                    data.drain(..data.len() - extra);
                    if extra > 0 {
                        continue;
                    }
                }
                r if r as u32 == 0x8009_0318 => {}
                r => return Err(r),
            }
            let mut b = [0u8; 8192];
            match sock.read(&mut b) {
                Ok(n) if n > 0 => data.extend_from_slice(&b[..n]),
                _ => return Err(2),
            }
        }
    }
}

fn result(r: Result<Tls, i32>) -> String {
    match r {
        Ok(_) => "ok".into(),
        Err(e) => format!("{:08x}", e),
    }
}

/// The chain for a certificate and what both policies make of it.
unsafe fn chain(cert: *const CERT_CONTEXT, store: HCERTSTORE, flags: u32, name: &str) -> (String, *mut CERT_CHAIN_CONTEXT) {
    let mut para: CERT_CHAIN_PARA = std::mem::zeroed();
    para.cbSize = std::mem::size_of::<CERT_CHAIN_PARA>() as u32;
    let mut oid = szOID_PKIX_KP_SERVER_AUTH as *mut u8;
    para.RequestedUsage.Usage.cUsageIdentifier = 1;
    para.RequestedUsage.Usage.rgpszUsageIdentifier = &mut oid;
    let mut ctx: *mut CERT_CHAIN_CONTEXT = null_mut();
    if CertGetCertificateChain(null_mut(), cert, null(), store, &para, flags, null(), &mut ctx) == 0 {
        return (format!("failed {:08x}", GetLastError()), null_mut());
    }
    let c = &*ctx;
    let simple = &**c.rgpChain;
    let mut s = format!("{:x}", c.TrustStatus.dwErrorStatus);
    for i in 0..simple.cElement as usize {
        let e = &**simple.rgpElement.add(i);
        s += &match e.pRevocationInfo.as_ref() {
            Some(r) => format!(" {:x}/{:x}", e.TrustStatus.dwErrorStatus, r.dwRevocationResult),
            None => format!(" {:x}/-", e.TrustStatus.dwErrorStatus),
        };
    }
    let mut n = w(name);
    let mut https: HTTPSPolicyCallbackData = std::mem::zeroed();
    https.Anonymous.cbStruct = std::mem::size_of_val(&https) as u32;
    https.dwAuthType = AUTHTYPE_SERVER;
    https.pwszServerName = n.as_mut_ptr();
    for (what, policy, extra) in [("base", CERT_CHAIN_POLICY_BASE, null_mut()), ("ssl", CERT_CHAIN_POLICY_SSL, &mut https as *mut _ as *mut _)] {
        let mut pp: CERT_CHAIN_POLICY_PARA = std::mem::zeroed();
        pp.cbSize = std::mem::size_of_val(&pp) as u32;
        pp.pvExtraPolicyPara = extra;
        let mut ps: CERT_CHAIN_POLICY_STATUS = std::mem::zeroed();
        ps.cbSize = std::mem::size_of_val(&ps) as u32;
        if CertVerifyCertificateChainPolicy(policy, ctx, &pp, &mut ps) == 0 {
            s += &format!(" {what} failed");
        } else {
            s += &format!(" {what} {:x}@{}", ps.dwError, ps.lElementIndex);
        }
    }
    (s, ctx)
}

unsafe fn lone(cert: *const CERT_CONTEXT, issuer: *const CERT_CONTEXT) -> String {
    let mut para: CERT_REVOCATION_PARA = std::mem::zeroed();
    para.cbSize = std::mem::size_of_val(&para) as u32;
    para.pIssuerCert = issuer;
    let mut st: CERT_REVOCATION_STATUS = std::mem::zeroed();
    st.cbSize = std::mem::size_of_val(&st) as u32;
    let list = [cert as *const core::ffi::c_void];
    let ok = CertVerifyRevocation(X509_ASN_ENCODING, CERT_CONTEXT_REVOCATION_TYPE, 1, list.as_ptr(), 0, &para, &mut st);
    if ok != 0 {
        return format!("good, dated {}", st.fHasFreshnessTime);
    }
    format!("{:x} reason {} last error {:x}", st.dwError, st.dwReason, GetLastError())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let host = args[1].clone();
    let mut file = std::fs::File::create(&args[2]).expect("the output file");
    let mut say = move |s: String| {
        println!("{s}");
        let _ = writeln!(file, "{s}\r");
        let _ = file.sync_all();
    };
    for (i, line) in CASES.lines().enumerate() {
        let case = line.split_whitespace().next().unwrap();
        if args.len() > 3 && !args[3..].iter().any(|a| a == case) {
            continue;
        }
        let port = FIRST_PORT + i as u16;
        let name = if case == "wrong-name" { "elsewhere.test" } else { "rev.test" };
        let shake = |flags, protocols| result(handshake(&host, name, port, flags, protocols));
        let soft = SCH_CRED_IGNORE_NO_REVOCATION_CHECK | SCH_CRED_IGNORE_REVOCATION_OFFLINE;
        let chain_flag = SCH_CRED_REVOCATION_CHECK_CHAIN;
        let start = Instant::now();
        // The order matters: the cache starts without this certificate.
        say(format!("{case} plain: {}", shake(0, 0)));
        say(format!("{case} cached-only: {}", shake(chain_flag | SCH_CRED_REVOCATION_CHECK_CACHE_ONLY, 0)));
        say(format!("{case} chain: {}", shake(chain_flag, 0)));
        say(format!("{case} chain-1.2: {}", shake(chain_flag, TLS12)));
        say(format!("{case} end: {}", shake(SCH_CRED_REVOCATION_CHECK_END_CERT, 0)));
        say(format!("{case} no-root: {}", shake(SCH_CRED_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT, 0)));
        say(format!("{case} soft: {}", shake(chain_flag | soft, 0)));
        say(format!("{case} ignore-offline: {}", shake(chain_flag | SCH_CRED_IGNORE_REVOCATION_OFFLINE, 0)));
        say(format!("{case} ignore-none: {}", shake(chain_flag | SCH_CRED_IGNORE_NO_REVOCATION_CHECK, 0)));
        say(format!("{case} cached-after: {}", shake(chain_flag | SCH_CRED_REVOCATION_CHECK_CACHE_ONLY, 0)));
        let t = match handshake(&host, name, port, SCH_CRED_MANUAL_CRED_VALIDATION | chain_flag, 0) {
            Ok(t) => t,
            Err(e) => {
                say(format!("{case} manual: {e:08x}"));
                continue;
            }
        };
        say(format!("{case} manual: ok"));
        unsafe {
            let mut cert: *const CERT_CONTEXT = null();
            QueryContextAttributesW(&t.ctx, SECPKG_ATTR_REMOTE_CERT_CONTEXT, &mut cert as *mut _ as *mut _);
            if cert.is_null() {
                say(format!("{case} no certificate"));
                continue;
            }
            let store = (*cert).hCertStore;
            let (s, c) = chain(cert, store, 0, "rev.test");
            say(format!("{case} crypt32 plain: {s}"));
            CertFreeCertificateChain(c);
            let (s, c) = chain(cert, store, CERT_CHAIN_REVOCATION_CHECK_CHAIN, "rev.test");
            say(format!("{case} crypt32 chain: {s}"));
            if !c.is_null() {
                let simple = &**(*c).rgpChain;
                let issuer = if simple.cElement > 1 { (**simple.rgpElement.add(1)).pCertContext } else { null() };
                say(format!("{case} CertVerifyRevocation: {}", lone(cert, issuer)));
                CertFreeCertificateChain(c);
            }
            if i == 0 {
                others(cert, &mut say);
            }
            CertFreeCertificateContext(cert);
        }
        let took = start.elapsed().as_secs();
        say(format!("{case} time: {}", if took <= 60 { "in bounds".into() } else { format!("{took} s") }));
    }
    say("done".into());
}

/// Stores, engines and a certificate that isn't what it says.
unsafe fn others(cert: *const CERT_CONTEXT, say: &mut dyn FnMut(String)) {
    let c = &*cert;
    let der = std::slice::from_raw_parts(c.pbCertEncoded, c.cbCertEncoded as usize);
    let (_, full) = chain(cert, c.hCertStore, 0, "rev.test");
    let simple = &**(*full).rgpChain;
    let root = (**simple.rgpElement.add(simple.cElement as usize - 1)).pCertContext;

    let store = CertOpenStore(CERT_STORE_PROV_MEMORY, 0, 0, 0, null());
    say(format!("good-ocsp also: stores: empty {}", CertEnumCertificatesInStore(store, null()).is_null()));
    say(format!("good-ocsp also: stores: system refused {}", CertOpenStore(CERT_STORE_PROV_SYSTEM_W, 0, 0, 0x10000, w("ROOT").as_ptr() as _).is_null()));

    // An engine that trusts only what's in the store: nothing yet, then the
    // test root.
    let mut cfg: CERT_CHAIN_ENGINE_CONFIG = std::mem::zeroed();
    cfg.cbSize = std::mem::size_of_val(&cfg) as u32;
    cfg.hExclusiveRoot = store;
    for what in ["none", "the root"] {
        let mut engine: HCERTCHAINENGINE = null_mut();
        let made = CertCreateCertificateChainEngine(&cfg, &mut engine);
        let mut para: CERT_CHAIN_PARA = std::mem::zeroed();
        para.cbSize = std::mem::size_of_val(&para) as u32;
        let mut ctx: *mut CERT_CHAIN_CONTEXT = null_mut();
        CertGetCertificateChain(engine, cert, null(), c.hCertStore, &para, 0, null(), &mut ctx);
        say(format!("good-ocsp also: engine trusting {what}: {made} {:x}", (*ctx).TrustStatus.dwErrorStatus));
        CertFreeCertificateChain(ctx);
        CertFreeCertificateChainEngine(engine);
        let added = CertAddCertificateContextToStore(store, root, CERT_STORE_ADD_NEW, null_mut());
        say(format!("good-ocsp also: stores: root added {added}"));
    }
    say(format!("good-ocsp also: stores: again {:x}", GetLastError()));

    // The outer algorithm changed (the last arc of ecdsa-with-SHA256 or of
    // sha256WithRSAEncryption): the signature must no longer count.
    let mut d = der.to_vec();
    let inner = [0x2A, 0x86, 0x48, 0xCE, 0x3D, 4, 3, 2];
    let at = d.windows(8).rposition(|x| x == inner).expect("ECDSA with SHA-256");
    let first = d.windows(8).position(|x| x == inner).unwrap();
    // The inner one instead: then the outer one alone would verify nothing
    // but what it signs, so change the one that isn't signed.
    d[at + 7] = 3;
    say(format!("good-ocsp also: algorithms: two places {}", first != at));
    let bent = CertCreateCertificateContext(X509_ASN_ENCODING, d.as_ptr(), d.len() as u32);
    let mut para: CERT_CHAIN_PARA = std::mem::zeroed();
    para.cbSize = std::mem::size_of_val(&para) as u32;
    let mut ctx: *mut CERT_CHAIN_CONTEXT = null_mut();
    CertGetCertificateChain(null_mut(), bent, null(), c.hCertStore, &para, 0, null(), &mut ctx);
    say(format!("good-ocsp also: algorithms: chain with a bent one trusted {}", (*ctx).TrustStatus.dwErrorStatus == 0));
    CertFreeCertificateChain(ctx);
    CertFreeCertificateContext(bent);

    // At a time long past, the certificate isn't valid yet.
    let then = windows_sys::Win32::Foundation::FILETIME { dwLowDateTime: 0, dwHighDateTime: 0x01C0_0000 };
    CertGetCertificateChain(null_mut(), cert, &then, c.hCertStore, &para, 0, null(), &mut ctx);
    say(format!("good-ocsp also: in the year 2000: {:x}", (*ctx).TrustStatus.dwErrorStatus));
    CertFreeCertificateChain(ctx);
    CertFreeCertificateChain(full);
    CertCloseStore(store, 0);
}
