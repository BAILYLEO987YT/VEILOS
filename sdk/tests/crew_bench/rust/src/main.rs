//! crew_bench (Rust): step N2's test app (NATIVE_ABI_DESIGN.md §4) through
//! the SDK's safe wrappers: threads, `sync`, `crew::for_each` and
//! `crew::scope`, then the same benchmark as `crew_bench.c`.
//!
//! It declares crew, and crew.all_cpus only in `[mode.performance]`
//! (veil.toml): in Performance Mode its crew covers every CPU, in Security
//! Mode every CPU but 0, and pinning a thread to CPU 0 is refused (and
//! logged). The exit code is the number of failures.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use veil::abi::{cpu_flags, status, CPU_ANY};
use veil::sync::Mutex;
use veil::{crew, sync, sys, thread};

veil::main!(main);

static FAILURES: AtomicU32 = AtomicU32::new(0);

fn check(ok: bool, what: &str) {
    if ok {
        veil::println!("ok: {}", what);
    } else {
        FAILURES.fetch_add(1, Ordering::Relaxed);
        veil::println!("FAIL: {}", what);
    }
}

/// CPU-bound, no memory traffic: an xorshift chain (as in crew_bench.c).
#[inline(never)]
fn work(i: u64) -> u64 {
    let mut x = i.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(1);
    for _ in 0..2000 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
    }
    x
}

fn fib(n: u32) -> u64 {
    if n < 2 { n as u64 } else { fib(n - 1) + fib(n - 2) }
}

/// fib by fork/join on the crew, cut off at 16.
fn fib_crew(n: u32) -> u64 {
    if n < 16 {
        return fib(n);
    }
    let (mut a, mut b) = (0, 0);
    crew::scope(|s| {
        s.spawn(|| a = fib_crew(n - 1));
        s.spawn(|| b = fib_crew(n - 2));
    });
    a + b
}

fn main() -> i32 {
    let v = sys::version().unwrap_or(0);
    veil::println!("crew_bench (Rust), ABI {}.{}", v >> 16, v & 0xFFFF);

    // Topology
    let topo = sys::topology();
    check(topo.is_ok(), "sys::topology");
    let topo = topo.unwrap_or_default();
    veil::println!("cpus: {}, may use {:#x}", topo.count, topo.allowed);
    let performance = topo.allowed & 1 != 0;
    veil::println!("CPU 0 {}", if performance { "allowed (Performance Mode)" } else { "not allowed (Security Mode)" });
    for c in 0..topo.count as usize {
        let i = &topo.cpus[c];
        veil::println!(
            "  cpu {}: apic {}, package {}, core {}, thread {}{}{}",
            c, i.apic_id, i.package, i.core, i.thread,
            if i.flags & cpu_flags::ALLOWED != 0 { ", allowed" } else { "" },
            if i.flags & cpu_flags::BOOT != 0 { ", boot" } else { "" }
        );
    }

    // Threads
    let h = thread::spawn(|| 42);
    check(h.is_ok_and(|h| h.join() == Ok(42)), "thread::spawn / join");
    let mut pinned_ok = true;
    for c in 0..topo.count {
        if topo.allowed & (1 << c) == 0 {
            continue;
        }
        match thread::spawn_on(Some(c), thread::cpu).map(|h| h.join()) {
            Ok(Ok(got)) if got == c => {}
            _ => pinned_ok = false,
        }
    }
    check(pinned_ok, "a thread pinned to each allowed CPU runs there");
    if !performance && topo.count > 1 {
        let r = thread::spawn_on(Some(0), || 0);
        check(matches!(r, Err(ref e) if e.0 == status::DENIED), "pinning to CPU 0 without crew.all_cpus is refused");
    }
    let r = thread::spawn_on(Some(CPU_ANY - 1), || 0);
    check(matches!(r, Err(ref e) if e.0 == status::INVALID_ARGUMENT), "a CPU that isn't there is refused");

    // Wait / wake and the Mutex
    let word = AtomicU32::new(5);
    check(sync::wait(&word, 4, None), "wait returns at once when the value differs");
    let t0 = sys::clock_ns();
    check(!sync::wait(&word, 5, Some(50)), "wait times out");
    check(sys::clock_ns() - t0 >= 40_000_000, "the timeout took its 50 ms");

    static COUNTER: Mutex<u64> = Mutex::new(0);
    let threads: Vec<_> = (0..4)
        .filter_map(|_| {
            thread::spawn(|| {
                for _ in 0..10_000 {
                    *COUNTER.lock() += 1;
                }
                0
            })
            .ok()
        })
        .collect();
    let n = threads.len() as u64;
    for t in threads {
        let _ = t.join();
    }
    check(n == 4 && *COUNTER.lock() == 40_000, "a Mutex shared by 4 threads loses no update");

    // The crew
    let workers = crew::workers();
    veil::println!("crew workers: {}", workers);
    check(workers == topo.allowed.count_ones(), "a worker on every CPU the app may use");

    let seen: Vec<AtomicU32> = (0..1000).map(|_| AtomicU32::new(0)).collect();
    crew::for_each(0..1000, |i| {
        seen[i as usize].fetch_add(1, Ordering::Relaxed);
    });
    check(seen.iter().all(|s| s.load(Ordering::Relaxed) == 1), "crew::for_each runs every item exactly once");

    let shifted = AtomicU64::new(0);
    crew::for_each_range(100..200, 3, |r| {
        assert!(r.start >= 100 && r.end <= 200 && r.end - r.start <= 3);
        shifted.fetch_add(r.sum::<u64>(), Ordering::Relaxed);
    });
    check(shifted.load(Ordering::Relaxed) == (100..200).sum::<u64>(), "crew::for_each_range over 100..200");

    check(fib_crew(27) == 196_418, "crew::scope fork/join (fib 27)");

    // The benchmark: the same job on one thread and on the crew. The
    // one-thread time is taken on a thread pinned to a CPU other than 0 when
    // there is one, so the desktop (on CPU 0) doesn't slow it and flatter
    // the crew's figure. Speedups are against the best one-thread run.
    const N: u64 = 200_000;
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    static SERIAL_NS: AtomicU64 = AtomicU64::new(0);
    let solo_cpu = (1..topo.count).rev().find(|&c| topo.allowed & (1 << c) != 0);
    // The best of 3 runs: the emulator's host can slow any single run.
    let solo = thread::spawn_on(solo_cpu, || {
        let mut best = u64::MAX;
        for _ in 0..3 {
            let t0 = sys::clock_ns();
            let s = (0..N).fold(0u64, |s, i| s.wrapping_add(work(i)));
            best = best.min(sys::clock_ns() - t0);
            SERIAL.store(s, Ordering::Relaxed);
        }
        SERIAL_NS.store(best, Ordering::Relaxed);
        0
    });
    check(solo.is_ok_and(|h| h.join().is_ok()), "the one-thread run");
    let (serial, serial_ns) = (SERIAL.load(Ordering::Relaxed), SERIAL_NS.load(Ordering::Relaxed));
    match solo_cpu {
        Some(c) => veil::println!("one thread (CPU {}), best of 3: {} ms", c, serial_ns / 1_000_000),
        None => veil::println!("one thread, best of 3: {} ms", serial_ns / 1_000_000),
    }

    const RUNS: usize = 5;
    let mut times = Vec::new();
    let mut sums_ok = true;
    for run in 1..=RUNS {
        let total = AtomicU64::new(0);
        let c0 = sys::clock_ns();
        crew::for_each_range(0..N, 0, |r| {
            let s = r.fold(0u64, |s, i| s.wrapping_add(work(i)));
            total.fetch_add(s, Ordering::Relaxed);
        });
        let ns = sys::clock_ns() - c0;
        sums_ok &= total.load(Ordering::Relaxed) == serial;
        veil::println!("crew run {}: {} ms", run, ns / 1_000_000);
        times.push(ns);
    }
    check(sums_ok, "the crew's sum matches the one-thread sum");
    times.sort_unstable();
    let x100 = |t: u64| if t > 0 { serial_ns * 100 / t } else { 0 };
    let (best, median) = (x100(times[0]), x100(times[RUNS / 2]));
    veil::println!(
        "speedup: best {}.{:02}x, median {}.{:02}x on {} worker(s)",
        best / 100, best % 100, median / 100, median % 100, workers.max(1)
    );

    check(crew::shutdown().is_ok(), "crew::shutdown");

    let failures = FAILURES.load(Ordering::Relaxed);
    if failures == 0 {
        veil::println!("crew_bench (Rust): all passed");
    } else {
        veil::println!("crew_bench (Rust): FAILED {}", failures);
    }
    failures as i32
}
