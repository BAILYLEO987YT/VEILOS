//! Kernel services: logging, crash handling, power, diagnostics, install.

pub mod acpi;
pub mod aml;
pub mod archive;
#[cfg(feature = "autorun")]
pub mod autorun;
pub mod browser;
pub mod compression;
pub mod counters;
pub mod crash;
pub mod timezone;
pub mod keyboard_layout;
pub mod debugger;
pub mod hypervisor;
pub mod disk_info;
pub mod install;
pub mod klog;
pub mod mce;
pub mod power;
pub mod recovery;
pub mod sleep;
pub mod sleeptest;
pub mod wakevga;
pub mod sampler;
pub mod stability;
pub mod update;
pub mod watchdog;
