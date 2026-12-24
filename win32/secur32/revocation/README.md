# veil-revocation

Whether a certificate has been revoked: stapled OCSP responses, OCSP and CRLs.
`no_std`; used by `secur32.dll` (`../src/revoke.rs`), and written so the
kernel's HTTPS client can use it.

`Checker::check` answers `Good`, `Revoked`, `NoSource` (nobody to ask) or
`Offline` (no usable answer). Only a current answer, signed by the
certificate's issuer or a responder it appointed, about that certificate, is
`Good`. `Policy` says what to do with the other two; `check_path` does a chain.

## What counts

- **Signature**: the issuer's key, or a certificate in the response that the
  issuer signed for OCSP signing, in date, with `id-pkix-ocsp-nocheck`
  (without it, its own revocation would be unchecked). webpki's algorithms
  only, so no SHA-1.
- **Certificate**: issuer name hash, issuer key hash and serial number.
- **Dates**: `thisUpdate` at most 5 minutes ahead, `nextUpdate` not past. An
  OCSP answer without `nextUpdate` counts for 24 hours; a CRL without it
  doesn't. An old statement that a certificate *is* revoked still counts,
  except a hold.
- **Nonce**: sent with each request. A different one in the answer rules it
  out; none is accepted, since public responders answer from prepared
  responses.
- **CRL scope**: a delta, indirect, partial-reason or other distribution
  point's CRL doesn't count, nor one with an unknown critical extension.

The order is stapled, cache, OCSP, CRL; the first that counts decides.

## Fetching

Plain `http:` only, also after redirects, so it never leads back into TLS.
15 seconds for an address, 20 for a chain. It blocks the calling thread. The
cache is in memory, per process: 64 answers, 16 MB, each checked again in full
when used. An address that didn't answer isn't tried again for a minute (the
result is still `Offline`).

## Tests

`cargo test`, on a copy outside the repository (its `.cargo/config.toml` is
for the kernel). On VEILOS: `win32/tests/rev1`.

## The kernel's HTTPS client

`kernel-https.patch` adds this to `src/net/https` as pull request #56 has it
(at d47ddd6): `revocation.rs`, an `Env` over smoltcp and `crypto.rs`'s
signatures, and a verifier that `Trust::new` takes with a `Policy`. Callers of
`Trust::new` then have to choose one.
