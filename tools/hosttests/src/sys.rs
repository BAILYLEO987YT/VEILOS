/// "Get a browser": Brave's signatures and what its releases are called.
pub mod browser {
    #[path = "../../../../../src/sys/browser/pgp.rs"]
    pub mod pgp;
    #[path = "../../../../../src/sys/browser/release.rs"]
    pub mod release;
}
#[path = "../../../src/sys/compression.rs"]
pub mod compression;
#[path = "../../../src/security/kept.rs"]
pub mod kept;
#[path = "../../../src/sys/timezone.rs"]
pub mod timezone;
