//! Kernel files whose parent module is otherwise a shim (shims.rs re-exports
//! them where the kernel has them).

#[path = "../../../src/nt/registry.rs"]
pub mod registry;
#[path = "../../../src/vsh/vsh_lang.rs"]
pub mod vsh_lang;
#[path = "../../../src/gui/icon_rules.rs"]
pub mod icon_rules;
#[path = "../../../src/gui/lnk.rs"]
pub mod lnk;
#[path = "kernel_ntos.rs"]
pub mod ntos;
#[path = "kernel_net.rs"]
pub mod net;
#[path = "kernel_usb.rs"]
pub mod usb;
/// The touchpad's driver, but for its thread (run.rs).
#[path = "../../../src/drivers/touchpad/mod.rs"]
pub mod touchpad;
