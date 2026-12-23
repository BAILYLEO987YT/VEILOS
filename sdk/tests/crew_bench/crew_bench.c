/* crew_bench: step N2's test app (NATIVE_ABI_DESIGN.md §4). Checks threads,
 * wait/wake, the crew runtime and kernel copies racing frees, then times a
 * CPU-bound job on one thread and on the crew. Prints "ok:" or "FAIL:" per
 * check and "speedup: N.NNx" at the end; exits with the number of failures.
 * (The TLB shootdown has a test of its own, tlb_probe.c: it passes by
 * faulting, which ends its process.)
 *
 * Its manifest declares crew and crew.all_cpus, so the crew has a worker on
 * every CPU (CPU 0 included). */
#include <veil.h>

/* ----- output ----- */

static uint64_t text_len(const char *s) {
    uint64_t n = 0;
    while (s[n]) n++;
    return n;
}

static void put(const char *s) { veil_console_write(s, text_len(s)); }

static void put_u64(uint64_t v) {
    char b[24];
    int i = 23;
    b[i] = 0;
    do { b[--i] = (char)('0' + v % 10); v /= 10; } while (v);
    put(b + i);
}

static void put_hex(uint64_t v) {
    char b[19];
    int i = 18;
    b[i] = 0;
    do { b[--i] = "0123456789abcdef"[v & 15]; v >>= 4; } while (v);
    b[--i] = 'x';
    b[--i] = '0';
    put(b + i);
}

static int failures;

static void check(int ok, const char *what) {
    put(ok ? "ok: " : "FAIL: ");
    put(what);
    put("\n");
    if (!ok) failures++;
}

/* ----- atomics (clang builtins; no C runtime) ----- */

#define LOAD(p) __atomic_load_n((p), __ATOMIC_SEQ_CST)
#define STORE(p, v) __atomic_store_n((p), (v), __ATOMIC_SEQ_CST)
#define ADD(p, v) __atomic_fetch_add((p), (v), __ATOMIC_SEQ_CST)

static uint64_t now_ns(void) {
    uint64_t t = 0;
    veil_sys_clock(&t);
    return t;
}

/* ----- threads ----- */

static uint32_t return_42(void *arg, uint32_t worker) {
    (void)arg; (void)worker;
    return 42;
}

static uint32_t report_cpu(void *arg, uint32_t worker) {
    (void)worker;
    *(volatile int64_t *)arg = veil_thread_cpu();
    return 0;
}

static volatile uint32_t flag;

static uint32_t wait_for_flag(void *arg, uint32_t worker) {
    (void)arg; (void)worker;
    while (LOAD(&flag) == 0)
        veil_wait(&flag, 0, VEIL_WAIT_FOREVER);
    return 7;
}

/* ----- a copy into memory another thread frees meanwhile ----- */

static volatile uint32_t race_stop;
static volatile uint64_t race_buf;
static volatile uint64_t race_ok, race_bad, race_other;

static uint32_t race_topology(void *arg, uint32_t worker) {
    (void)arg; (void)worker;
    while (!LOAD(&race_stop)) {
        VeilTopology *t = (VeilTopology *)LOAD(&race_buf);
        if (!t) continue;
        /* size is read by the kernel: the page may already be gone. */
        VeilStatus s = veil_sys_topology(t);
        if (s == VEIL_OK) ADD(&race_ok, 1);
        else if (s == VEIL_BAD_POINTER || s == VEIL_TOO_SMALL) ADD(&race_bad, 1);
        else ADD(&race_other, 1);
    }
    return 0;
}

/* ----- the crew ----- */

static uint64_t work(uint64_t i) {
    /* CPU-bound, no memory traffic: an xorshift chain (about 1 s for all of
     * them on one CPU under QEMU's emulation). */
    uint64_t x = i * 0x9E3779B97F4A7C15ull + 1;
    for (int k = 0; k < 2000; k++) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
    }
    return x;
}

static uint64_t sum_total;

enum { BENCH_N = 200000 };
static uint64_t serial_sum, serial_ns;

/* The one-thread time: the best of 3 runs (the emulator's host can slow
 * any single run). */
static uint32_t serial_run(void *arg, uint32_t worker) {
    (void)arg; (void)worker;
    serial_ns = ~0ull;
    for (int r = 0; r < 3; r++) {
        uint64_t s = 0, t0 = now_ns();
        for (uint64_t i = 0; i < BENCH_N; i++) s += work(i);
        uint64_t ns = now_ns() - t0;
        if (ns < serial_ns) serial_ns = ns;
        serial_sum = s;
    }
    return 0;
}

/* v / 100 as "N.NNx". */
static void put_x100(uint64_t v) {
    put_u64(v / 100); put("."); put_u64(v / 10 % 10); put_u64(v % 10); put("x");
}

/* Per CPU, over the timed crew runs: items done and time spent on them, to
 * tell time lost to waiting (busy well under the wall time) from slower
 * items (ns per item above the one-thread figure). */
static uint64_t cpu_items[VEIL_MAX_CPUS], cpu_busy_ns[VEIL_MAX_CPUS];
static int counting;

static void sum_body(void *ctx, uint64_t begin, uint64_t end) {
    (void)ctx;
    int64_t cpu = counting ? veil_thread_cpu() : -1;
    uint64_t t0 = counting ? now_ns() : 0;
    uint64_t s = 0;
    for (uint64_t i = begin; i < end; i++) s += work(i);
    ADD(&sum_total, s);
    if (cpu >= 0 && cpu < VEIL_MAX_CPUS) {
        ADD(&cpu_busy_ns[cpu], now_ns() - t0);
        ADD(&cpu_items[cpu], end - begin);
    }
}

static uint64_t items_seen[1000];

static void mark_body(void *ctx, uint64_t begin, uint64_t end) {
    (void)ctx;
    for (uint64_t i = begin; i < end; i++) ADD(&items_seen[i], 1);
}

static uint64_t nested_total;

static void inner_body(void *ctx, uint64_t begin, uint64_t end) {
    (void)ctx;
    ADD(&nested_total, end - begin);
}

static void outer_body(void *ctx, uint64_t begin, uint64_t end) {
    (void)ctx;
    for (uint64_t i = begin; i < end; i++) veil_crew_for_each(100, 7, inner_body, 0);
}

typedef struct Fib {
    uint32_t n;
    uint64_t result;
} Fib;

static uint64_t fib_serial(uint32_t n) { return n < 2 ? n : fib_serial(n - 1) + fib_serial(n - 2); }

static void fib_task(void *ctx) {
    Fib *f = (Fib *)ctx;
    if (f->n < 16) {
        f->result = fib_serial(f->n);
        return;
    }
    Fib a = { f->n - 1, 0 }, b = { f->n - 2, 0 };
    VeilCrewGroup g = { 0 };
    veil_crew_spawn(&g, fib_task, &a);
    veil_crew_spawn(&g, fib_task, &b);
    veil_crew_wait(&g);
    f->result = a.result + b.result;
}

static int run(void) {
    put("crew_bench (C), ABI ");
    uint32_t v = 0;
    veil_sys_version(&v);
    put_u64(v >> 16); put("."); put_u64(v & 0xFFFF); put("\n");

    /* Topology */
    static VeilTopology topo;
    topo.size = sizeof topo;
    check(veil_sys_topology(&topo) == VEIL_OK, "veil_sys_topology");
    put("cpus: "); put_u64(topo.count); put(", may use "); put_hex(topo.allowed); put("\n");
    for (uint32_t c = 0; c < topo.count; c++) {
        put("  cpu "); put_u64(c); put(": apic "); put_u64(topo.cpus[c].apic_id);
        put(", package "); put_u64(topo.cpus[c].package); put(", core "); put_u64(topo.cpus[c].core);
        put(", thread "); put_u64(topo.cpus[c].thread);
        put(topo.cpus[c].flags & VEIL_CPU_ALLOWED ? ", allowed" : "");
        put(topo.cpus[c].flags & VEIL_CPU_BOOT ? ", boot" : "");
        put("\n");
    }
    static VeilTopology small; /* static: no memset without a C runtime */
    small.size = 8;
    check(veil_sys_topology(&small) == VEIL_TOO_SMALL, "a too-small topology struct is refused");

    /* Clock */
    uint64_t t0 = now_ns(), t1 = now_ns();
    check(t0 > 0 && t1 >= t0, "veil_sys_clock goes forward");

    /* Threads */
    VeilHandle h = 0;
    uint32_t code = 0;
    check(veil_thread_start(return_42, 0, VEIL_CPU_ANY, &h) == VEIL_OK && h != 0, "veil_thread_start");
    check(veil_thread_join(h, VEIL_WAIT_FOREVER, &code) == VEIL_OK && code == 42, "veil_thread_join gives the thread's code");
    check(veil_thread_join(h, VEIL_WAIT_FOREVER, &code) == VEIL_BAD_HANDLE, "a joined handle is closed");
    check(veil_thread_start(0, 0, VEIL_CPU_ANY, &h) == VEIL_INVALID_ARGUMENT, "a null entry is refused");
    check(veil_thread_start(return_42, 0, 9999, &h) == VEIL_INVALID_ARGUMENT, "a CPU that isn't there is refused");
    check(veil_thread_start(return_42, 0, VEIL_CPU_ANY, (VeilHandle *)8) == VEIL_BAD_POINTER, "a bad handle pointer is refused");

    int pinned_ok = 1;
    for (uint32_t c = 0; c < topo.count; c++) {
        if (!(topo.allowed & (1ull << c))) continue;
        volatile int64_t where = -1;
        if (veil_thread_start(report_cpu, (void *)&where, c, &h) != VEIL_OK
            || veil_thread_join(h, VEIL_WAIT_FOREVER, 0) != VEIL_OK || where != (int64_t)c)
            pinned_ok = 0;
    }
    check(pinned_ok, "a thread pinned to each allowed CPU runs there");

    /* Wait / wake */
    volatile uint32_t word = 5;
    check(veil_wait(&word, 4, VEIL_WAIT_FOREVER) == VEIL_OK, "veil_wait returns at once when the value differs");
    uint64_t w0 = now_ns();
    check(veil_wait(&word, 5, 50) == VEIL_TIMEOUT, "veil_wait times out");
    check(now_ns() - w0 >= 40000000ull, "the timeout took its 50 ms");
    check(veil_wait((uint32_t *)((char *)&word + 1), 5, 0) == VEIL_INVALID_ARGUMENT, "an unaligned address is refused");
    check(veil_wait((uint32_t *)16, 5, 0) == VEIL_BAD_POINTER, "an unmapped address is refused");
    check(veil_wake(&word, 1) == 0, "veil_wake with nobody waiting wakes 0");
    flag = 0;
    check(veil_thread_start(wait_for_flag, 0, VEIL_CPU_ANY, &h) == VEIL_OK, "start a waiter");
    /* Let it get to sleep, then wake it. */
    veil_wait(&word, 5, 30);
    STORE(&flag, 1);
    veil_wake(&flag, 1);
    check(veil_thread_join(h, 5000, &code) == VEIL_OK && code == 7, "veil_wake wakes a sleeping thread");

    /* A kernel copy racing a free on another CPU */
    {
        void *b = 0;
        veil_mem_alloc(sizeof(VeilTopology), VEIL_PROT_READ | VEIL_PROT_WRITE, &b);
        ((VeilTopology *)b)->size = sizeof(VeilTopology);
        race_buf = (uint64_t)b;
        race_stop = 0;
        veil_thread_start(race_topology, 0, VEIL_CPU_ANY, &h);
        for (int i = 0; i < 2000; i++) {
            STORE(&race_buf, 0);
            veil_mem_free(b);
            b = 0;
            veil_mem_alloc(sizeof(VeilTopology), VEIL_PROT_READ | VEIL_PROT_WRITE, &b);
            ((VeilTopology *)b)->size = sizeof(VeilTopology);
            STORE(&race_buf, (uint64_t)b);
        }
        STORE(&race_stop, 1);
        veil_thread_join(h, VEIL_WAIT_FOREVER, 0);
        veil_mem_free(b);
        check(race_other == 0, "copies racing frees end in OK or VEIL_BAD_POINTER, never a fault");
        put("  ("); put_u64(race_ok); put(" ok, "); put_u64(race_bad); put(" bad pointer)\n");
    }

    /* The crew */
    uint32_t workers = veil_crew_workers();
    put("crew workers: "); put_u64(workers); put("\n");
    check(workers == (uint32_t)__builtin_popcountll(topo.allowed), "a worker on every CPU the app may use");

    veil_crew_for_each(1000, 1, mark_body, 0);
    int each_once = 1;
    for (int i = 0; i < 1000; i++) if (items_seen[i] != 1) each_once = 0;
    check(each_once, "veil_crew_for_each runs every item exactly once");

    nested_total = 0;
    veil_crew_for_each(50, 1, outer_body, 0);
    check(nested_total == 50 * 100, "nested veil_crew_for_each");

    Fib f = { 27, 0 };
    VeilCrewGroup g = { 0 };
    veil_crew_spawn(&g, fib_task, &f);
    veil_crew_wait(&g);
    check(f.result == 196418, "veil_crew_spawn / veil_crew_wait (fib 27)");

    /* The benchmark: the same job on one thread and on the crew. The
     * one-thread time is taken on a thread pinned to a CPU other than 0 when
     * there is one, so the desktop (on CPU 0) doesn't slow it and flatter
     * the crew's figure. Speedups are against the best one-thread run. */
    uint32_t solo_cpu = VEIL_CPU_ANY;
    for (uint32_t c = topo.count; c-- > 1;)
        if (topo.allowed & (1ull << c)) { solo_cpu = c; break; }
    if (veil_thread_start(serial_run, 0, solo_cpu, &h) != VEIL_OK || veil_thread_join(h, VEIL_WAIT_FOREVER, 0) != VEIL_OK)
        check(0, "the one-thread run");
    put("one thread");
    if (solo_cpu != VEIL_CPU_ANY) { put(" (CPU "); put_u64(solo_cpu); put(")"); }
    put(", best of 3: "); put_u64(serial_ns / 1000000); put(" ms\n");

    enum { RUNS = 5 };
    uint64_t times[RUNS], wall = 0;
    int sums_ok = 1;
    counting = 1;
    for (int r = 0; r < RUNS; r++) {
        sum_total = 0;
        uint64_t c0 = now_ns();
        veil_crew_for_each(BENCH_N, 0, sum_body, 0);
        uint64_t ns = now_ns() - c0;
        wall += ns;
        if (sum_total != serial_sum) sums_ok = 0;
        put("crew run "); put_u64(r + 1); put(": "); put_u64(ns / 1000000); put(" ms\n");
        /* Insertion sort: best first. */
        int k = r;
        while (k > 0 && times[k - 1] > ns) { times[k] = times[k - 1]; k--; }
        times[k] = ns;
    }
    counting = 0;
    check(sums_ok, "the crew's sum matches the one-thread sum");
    put("one thread: "); put_u64(serial_ns / BENCH_N); put(" ns per item\n");
    for (uint32_t c = 0; c < VEIL_MAX_CPUS; c++) {
        if (!cpu_items[c]) continue;
        put("  cpu "); put_u64(c); put(": "); put_u64(cpu_items[c]); put(" items, busy ");
        put_u64(cpu_busy_ns[c] * 100 / wall); put("% of the time, ");
        put_u64(cpu_busy_ns[c] / cpu_items[c]); put(" ns per item\n");
    }
    put("speedup: best "); put_x100(serial_ns * 100 / times[0]);
    put(", median "); put_x100(serial_ns * 100 / times[RUNS / 2]);
    put(" on "); put_u64(workers ? workers : 1); put(" worker(s)\n");

    check(veil_crew_shutdown() == VEIL_OK, "veil_crew_shutdown");
    check(veil_crew_workers() == workers, "the crew starts again after a shutdown");
    sum_total = 0;
    veil_crew_for_each(1000, 0, sum_body, 0);
    check(sum_total != 0, "work runs on the restarted crew");

    put(failures ? "crew_bench: FAILED " : "crew_bench: all passed");
    if (failures) put_u64((uint64_t)failures);
    put("\n");
    return failures;
}

VEIL_APP_MAIN(run)
