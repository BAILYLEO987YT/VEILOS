//! Memory management: physical frames, the kernel heap, address spaces, ASLR.

pub mod address_space;
pub mod allocator;
pub mod aslr;
pub mod heap_pages;
#[cfg(feature = "heap-trace")]
pub mod heap_trace;
pub mod memory;
