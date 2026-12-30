/// "Get a browser": Brave's signatures and what its releases are called.
#[path = "sys_browser.rs"]
pub mod browser;
#[path = "../../../src/sys/compression.rs"]
pub mod compression;
#[path = "../../../src/security/kept.rs"]
pub mod kept;
#[path = "../../../src/sys/timezone.rs"]
pub mod timezone;
#[path = "../../../src/sys/aml.rs"]
pub mod aml;
/// When an unused PC turns its screen off and sleeps.
#[path = "../../../src/sys/idle/rules.rs"]
pub mod idle;
#[path = "../../../src/sys/heat.rs"]
pub mod heat;
#[path = "../../../src/sys/zones.rs"]
pub mod zones;
