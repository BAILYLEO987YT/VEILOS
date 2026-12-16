//! mesh_test: step N6's test app (NATIVE_ABI_DESIGN.md §5). One job, split
//! into pieces, run twice: on this machine's crew only (the reference), then
//! with `crew::for_each_mesh`, which also sends pieces to paired nodes as
//! MESH_OFFLOAD_POLICY allows (MESH ALLOW org.veilos.tests.mesh_test under
//! "ask"). Every piece's output must match the reference wherever it ran,
//! including the ones a node dropped (it was turned off mid-job) and that
//! ran here instead. The mesh run is done twice, the second time with the
//! module already in the nodes' caches.
//!
//! The exit code is the number of pieces that didn't match.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use veil::sync::Mutex;
use veil::{crew, sys};

veil::main!(main);

/// Pieces in the job, and the work in each (xorshift rounds).
const PIECES: u64 = 24;
const ROUNDS: u32 = 400_000_000;

/// The kernel: `[seed u64][rounds u32]` in, 1 to 8 words out (the state
/// after each stretch of rounds). Pure: the same input always gives the
/// same output, here or on any node.
fn churn(input: &[u8]) -> Vec<u8> {
    if input.len() != 12 {
        return Vec::new();
    }
    let seed = u64::from_le_bytes(input[0..8].try_into().unwrap());
    let rounds = u32::from_le_bytes(input[8..12].try_into().unwrap());
    let words = 1 + (seed % 8) as u32;
    let stretch = rounds / words;
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut out = Vec::with_capacity(words as usize * 8);
    for _ in 0..words {
        for _ in 0..stretch {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
        }
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

veil::mesh_kernel!(static CHURN = mesh_test_churn(churn));

fn fnv(data: &[u8], mut h: u64) -> u64 {
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01B3);
    }
    h
}

fn main() -> i32 {
    let v = sys::version().unwrap_or(0);
    veil::println!("mesh_test, ABI {}.{}", v >> 16, v & 0xFFFF);
    let cpus = sys::topology().map(|t| t.count).unwrap_or(0);
    veil::println!("{} pieces of {} rounds, {} CPUs here", PIECES, ROUNDS, cpus);

    let pieces: Vec<[u8; 12]> = (0..PIECES)
        .map(|i| {
            let mut p = [0u8; 12];
            p[0..8].copy_from_slice(&(i.wrapping_mul(0x0123_4567_89AB) + 7).to_le_bytes());
            p[8..12].copy_from_slice(&ROUNDS.to_le_bytes());
            p
        })
        .collect();

    // The reference: the same function, called directly, on the crew here.
    let t0 = sys::clock_ns();
    let slots: Vec<Mutex<Vec<u8>>> = (0..PIECES).map(|_| Mutex::new(Vec::new())).collect();
    crew::for_each(0..PIECES, |i| {
        *slots[i as usize].lock() = churn(&pieces[i as usize]);
    });
    let reference: Vec<Vec<u8>> = slots.into_iter().map(|m| core::mem::take(&mut *m.lock())).collect();
    let local_ms = (sys::clock_ns() - t0) / 1_000_000;
    let digest = reference.iter().fold(0xCBF2_9CE4_8422_2325, |h, o| fnv(o, h));
    veil::println!("here only: {} ms, digest {:016x}", local_ms, digest);

    let mut failures = 0;
    for round in 1..=2 {
        let t0 = sys::clock_ns();
        let results = crew::for_each_mesh(&pieces, &CHURN);
        let ms = (sys::clock_ns() - t0) / 1_000_000;
        let remote = results.iter().filter(|r| r.remote).count();
        let mut wrong = 0;
        for (i, r) in results.iter().enumerate() {
            if r.code != 0 || r.output != reference[i] {
                if wrong == 0 {
                    veil::println!(
                        "  piece {} differs: code {}, {} bytes (expected {}), ran {}",
                        i, r.code, r.output.len(), reference[i].len(), if r.remote { "on a node" } else { "here" }
                    );
                }
                wrong += 1;
            }
        }
        let digest_mesh = results.iter().fold(0xCBF2_9CE4_8422_2325, |h, r| fnv(&r.output, h));
        veil::println!(
            "mesh run {}: {} ms, {} of {} pieces on paired nodes, digest {:016x}: {}",
            round, ms, remote, PIECES, digest_mesh,
            if wrong == 0 { "same as here" } else { "DIFFERENT" }
        );
        failures += wrong;
    }
    veil::println!("{}", if failures == 0 { "ok: every piece matches" } else { "FAIL: pieces differ" });
    failures
}
