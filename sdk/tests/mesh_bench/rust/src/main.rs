//! mesh_bench: is sharing work with paired nodes faster than doing it here
//! (NATIVE_ABI_DESIGN.md §5)? Three kinds of work, each timed on this
//! machine's crew alone and then with `crew::for_each_mesh`:
//!
//! - calculation: next to nothing to send
//! - big files: 1 MiB each way per piece, with a lot of work on it
//! - light work: 1 MiB each way per piece, with little work on it, where
//!   sending it may cost more than it saves
//!
//! The work per piece is set by how fast this machine is, so a run takes
//! about as long on any of them. Every output must match the one made here.
//! Under MESH_OFFLOAD_POLICY "ask" it needs
//! MESH ALLOW org.veilos.tests.mesh_bench.
//!
//! Paired PCs that are asleep are woken first (`mesh::prepare`), so they are
//! part of what is timed.
//!
//! The exit code is the number of pieces that didn't match.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use veil::sync::Mutex;
use veil::{crew, sys};

veil::main!(main);

const MIB: usize = 1024 * 1024;

/// The kernel: `[passes u64][words]` in, the words after that many passes
/// of xorshift out. Pure.
fn churn(input: &[u8]) -> Vec<u8> {
    let Some((head, data)) = input.split_at_checked(8) else { return Vec::new() };
    let passes = u64::from_le_bytes(head.try_into().unwrap());
    let mut out = Vec::with_capacity(data.len());
    for w in data.chunks_exact(8) {
        let mut x = u64::from_le_bytes(w.try_into().unwrap()) | 1;
        for _ in 0..passes {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
        }
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

veil::mesh_kernel!(static CHURN = mesh_bench_churn(churn));

/// `count` pieces of `size` bytes, each different, with `passes` each.
fn pieces(count: usize, size: usize, passes: u64) -> Vec<Vec<u8>> {
    (0..count)
        .map(|i| {
            let mut p = Vec::with_capacity(8 + size);
            p.extend_from_slice(&passes.to_le_bytes());
            let mut x = (i as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            for _ in 0..size / 8 {
                x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
                p.extend_from_slice(&x.to_le_bytes());
            }
            p
        })
        .collect()
}

fn ms_since(t0: u64) -> u64 {
    (sys::clock_ns() - t0) / 1_000_000
}

/// Time one kind of work both ways; how many pieces came out wrong.
fn compare(name: &str, pieces: &[Vec<u8>]) -> i32 {
    let t0 = sys::clock_ns();
    let slots: Vec<Mutex<Vec<u8>>> = pieces.iter().map(|_| Mutex::new(Vec::new())).collect();
    crew::for_each(0..pieces.len() as u64, |i| {
        *slots[i as usize].lock() = churn(&pieces[i as usize]);
    });
    let here = ms_since(t0).max(1);

    let t0 = sys::clock_ns();
    let results = crew::for_each_mesh(pieces, &CHURN);
    let shared = ms_since(t0).max(1);

    let remote = results.iter().filter(|r| r.remote).count();
    let wrong = results.iter().zip(&slots).filter(|(r, s)| r.code != 0 || r.output != *s.lock()).count();
    let speed = here * 100 / shared;
    veil::println!("{}: {} pieces", name, pieces.len());
    veil::println!("  this PC alone {} ms, shared {} ms", here, shared);
    veil::println!("  {}.{:02}x the speed, {} pieces done elsewhere", speed / 100, speed % 100, remote);
    if wrong != 0 {
        veil::println!("  WRONG: {} pieces differ", wrong);
    }
    wrong as i32
}

fn main() -> i32 {
    let cpus = sys::topology().map(|t| t.count as usize).unwrap_or(1).max(1);

    // How many word-passes one thread does in a millisecond.
    let probe = pieces(1, 4096, 20_000);
    let t0 = sys::clock_ns();
    let out = churn(&probe[0]);
    let per_ms = (512 * 20_000 * 1_000_000 / (sys::clock_ns() - t0).max(1)).max(1);
    veil::println!("mesh_bench: {} CPUs, {} passes/us ({} bytes)", cpus, per_ms / 1000, out.len());

    let passes = |size: usize, ms: u64| (per_ms * ms / (size as u64 / 8)).max(1);
    let mut wrong = 0;
    // PCs that sleep until there's work: up before anything is timed.
    let t0 = sys::clock_ns();
    if veil::mesh::prepare(0).waking {
        veil::println!("Waiting for sleeping PCs to wake (up to a minute)");
    }
    let ready = veil::mesh::prepare(60_000).ready;
    veil::println!("{} other PC(s) ready after {} ms", ready, ms_since(t0));
    // One first, so a node has the program before anything is timed.
    crew::for_each_mesh(&pieces(cpus * 4, 4096, passes(4096, 100)), &CHURN);
    wrong += compare("Calculation", &pieces(cpus * 24, 4096, passes(4096, 250)));
    wrong += compare("Big files", &pieces(cpus * 10, MIB, passes(MIB, 500)));
    wrong += compare("Light work", &pieces(cpus * 10, MIB, passes(MIB, 20)));
    veil::println!("{}", if wrong == 0 { "ok: every piece matches" } else { "FAIL: pieces differ" });
    wrong
}
