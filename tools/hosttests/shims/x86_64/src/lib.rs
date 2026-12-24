//! What src/hal/pci.rs uses of the x86_64 crate. Ports 0xCF8 and 0xCFC are a
//! PCI configuration space in memory: `config::set` puts a device's 256
//! bytes there, and each register's writable bits (a BAR's size is found by
//! writing ones and reading back which stuck).

pub mod config {
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    pub struct Function {
        pub bytes: [u8; 256],
        /// Bits a write changes; the others keep their value.
        pub writable: [u8; 256],
    }

    #[derive(Default)]
    pub struct Bus {
        /// Keyed by the address register's bits 23..8 (bus, device, function).
        pub functions: BTreeMap<u32, Function>,
        pub address: u32,
        /// Dwords read and written since `reset`.
        pub accesses: u64,
    }

    thread_local!(pub static BUS: RefCell<Bus> = RefCell::default());

    pub fn reset() {
        BUS.with_borrow_mut(|b| *b = Bus::default());
    }

    pub fn set(bus: u8, device: u8, function: u8, f: Function) {
        let key = (bus as u32) << 8 | (device as u32) << 3 | function as u32;
        BUS.with_borrow_mut(|b| b.functions.insert(key, f));
    }

    pub fn accesses() -> u64 {
        BUS.with_borrow(|b| b.accesses)
    }

    pub(crate) fn read(port: u16) -> u32 {
        BUS.with_borrow_mut(|b| {
            if port != 0xCFC {
                return b.address;
            }
            b.accesses += 1;
            let at = (b.address & 0xFC) as usize;
            match b.functions.get(&(b.address >> 8 & 0xFFFF)) {
                Some(f) => u32::from_le_bytes(f.bytes[at..at + 4].try_into().unwrap()),
                None => 0xFFFF_FFFF, // no device answers
            }
        })
    }

    pub(crate) fn write(port: u16, bytes: &[u8]) {
        BUS.with_borrow_mut(|b| {
            if port == 0xCF8 {
                b.address = u32::from_le_bytes(bytes.try_into().unwrap());
                return;
            }
            b.accesses += 1;
            let at = (b.address & 0xFC) as usize + (port - 0xCFC) as usize;
            if let Some(f) = b.functions.get_mut(&(b.address >> 8 & 0xFFFF)) {
                for (i, &new) in bytes.iter().enumerate() {
                    let w = f.writable[at + i];
                    f.bytes[at + i] = f.bytes[at + i] & !w | new & w;
                }
            }
        })
    }
}

pub mod instructions {
    pub mod interrupts {
        pub fn without_interrupts<R>(f: impl FnOnce() -> R) -> R {
            f()
        }
        pub fn are_enabled() -> bool {
            true
        }
        pub fn disable() {}
        pub fn enable_and_hlt() {}
    }
    pub mod port {
        pub struct Port<T>(u16, core::marker::PhantomData<T>);
        impl<T> Port<T> {
            pub const fn new(port: u16) -> Self {
                Port(port, core::marker::PhantomData)
            }
        }
        impl Port<u32> {
            /// # Safety
            /// None needed: nothing real is behind it.
            pub unsafe fn read(&mut self) -> u32 {
                crate::config::read(self.0)
            }
            /// # Safety
            /// None needed: nothing real is behind it.
            pub unsafe fn write(&mut self, v: u32) {
                crate::config::write(self.0, &v.to_le_bytes())
            }
        }
        impl Port<u16> {
            /// # Safety
            /// None needed: nothing real is behind it.
            pub unsafe fn write(&mut self, v: u16) {
                crate::config::write(self.0, &v.to_le_bytes())
            }
        }
        impl Port<u8> {
            /// # Safety
            /// None needed: nothing real is behind it.
            pub unsafe fn write(&mut self, v: u8) {
                crate::config::write(self.0, &[v])
            }
        }
    }
}
