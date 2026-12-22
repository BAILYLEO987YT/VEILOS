/* ring_test: step N9's test of perf.rings (NATIVE_ABI_DESIGN.md §10), a
 * native app. Start it in Performance Mode (perf.rings is in its
 * Performance profile only); started in Security Mode it checks that a ring
 * is refused and ends.
 *
 *  1. A ring without a poller: 64 NOPs for one veil_ring_enter.
 *  2. Files through it: 16 writes and a sync, then 16 reads, for one call
 *     each; the data reads back.
 *  3. Errors stay in their own completion: an unknown op, flags, a bad
 *     handle, a bad pointer; the entries after them still run.
 *  4. WAKE wakes a thread waiting in veil_wait.
 *  5. An impossible sq_tail is refused; a full completion ring says BUSY.
 *  6. Speed, printed: 4096 64-byte reads one call each, then 64 to a call.
 *  7. A polled ring: 4096 reads with no system call at all while the
 *     poller is awake; once idle it sleeps (NEED_WAKEUP) and
 *     veil_ring_enter wakes it.
 *  8. The most rings an app has (VEIL_RING_MAX), and destroy.
 *  9. A mode switch, done by hand in a terminal (MODE APP <pid> SECURITY,
 *     then PERFORMANCE): the rings are SUSPENDED, enter is refused, entries
 *     wait; back in Performance Mode they run. Skipped if no switch comes
 *     within 2 minutes.
 * 10. It ends with its polled ring still running: the poller stops before
 *     the process's memory goes.
 * Prints "ok:" or "FAIL:" per check; exits with the number of failures. */
#include <veil.h>

static uint64_t text_len(const char *s) {
    uint64_t n = 0;
    while (s[n]) n++;
    return n;
}

static void put(const char *s) { veil_console_write(s, text_len(s)); }

static void put_dec(int64_t v) {
    char b[24];
    int i = 23, neg = v < 0;
    uint64_t u = neg ? (uint64_t)-v : (uint64_t)v;
    b[i] = 0;
    do { b[--i] = (char)('0' + u % 10); u /= 10; } while (u);
    if (neg) b[--i] = '-';
    put(b + i);
}

static int failures;

static void check(int ok, const char *what, int64_t status) {
    put(ok ? "ok: " : "FAIL: ");
    put(what);
    put(" (");
    put_dec(status);
    put(")\n");
    if (!ok) failures++;
}

static uint64_t now_ns(void) {
    uint64_t ns = 0;
    veil_sys_clock(&ns);
    return ns;
}

static void sleep_ms(uint64_t ms) {
    static volatile uint32_t never;
    veil_wait(&never, 0, ms);
}

/* ----- a ring, seen from the app ----- */

typedef struct {
    VeilRingInfo info;
    uint32_t tail; /* what sq_tail becomes on publish */
    uint64_t enters; /* system calls this test made on it */
} Ring;

static VeilRingHeader *hdr(Ring *r) { return (VeilRingHeader *)r->info.header; }

static VeilStatus ring_make(Ring *r, uint32_t entries, uint32_t completions, uint32_t flags, uint32_t idle_ms) {
    VeilRingSpec spec = { .size = sizeof spec, .entries = entries, .completions = completions, .flags = flags, .poll_idle_ms = idle_ms };
    r->info.size = sizeof r->info;
    r->tail = 0;
    r->enters = 0;
    return veil_ring_create(&spec, &r->info);
}

static int push(Ring *r, VeilRingEntry e) {
    uint32_t head = __atomic_load_n(&hdr(r)->sq_head, __ATOMIC_ACQUIRE);
    if (r->tail - head >= r->info.entries) return 0;
    VeilRingEntry *slots = (VeilRingEntry *)r->info.entries_at;
    slots[r->tail & (r->info.entries - 1)] = e;
    r->tail++;
    return 1;
}

static void publish(Ring *r) {
    __atomic_store_n(&hdr(r)->sq_tail, r->tail, __ATOMIC_RELEASE);
    /* Before reading NEED_WAKEUP (the poller sets it, then reads sq_tail). */
    __atomic_thread_fence(__ATOMIC_SEQ_CST);
}

static VeilStatus enter(Ring *r, uint32_t min, uint64_t timeout_ms) {
    r->enters++;
    return veil_ring_enter(r->info.handle, min, timeout_ms);
}

static uint32_t ready(Ring *r) {
    return __atomic_load_n(&hdr(r)->cq_tail, __ATOMIC_ACQUIRE) - hdr(r)->cq_head;
}

static int pop(Ring *r, VeilRingCompletion *out) {
    uint32_t head = hdr(r)->cq_head;
    if (__atomic_load_n(&hdr(r)->cq_tail, __ATOMIC_ACQUIRE) == head) return 0;
    VeilRingCompletion *slots = (VeilRingCompletion *)r->info.completions_at;
    *out = slots[head & (r->info.completions - 1)];
    __atomic_store_n(&hdr(r)->cq_head, head + 1, __ATOMIC_RELEASE);
    return 1;
}

static uint32_t flags(Ring *r) { return __atomic_load_n(&hdr(r)->flags, __ATOMIC_ACQUIRE); }

static VeilRingEntry nop(uint64_t tag) { return (VeilRingEntry){ .op = VEIL_RING_OP_NOP, .user_data = tag }; }

static VeilRingEntry io(uint32_t op, VeilHandle f, uint64_t off, void *buf, uint64_t len, uint64_t tag) {
    return (VeilRingEntry){ .op = op, .handle = f, .offset = off, .addr = (uint64_t)buf, .len = len, .user_data = tag };
}

/* ----- the WAKE test's sleeper ----- */

static volatile uint32_t word;
static volatile uint32_t sleeper_started;
static volatile uint32_t sleeper_woke;

static uint32_t sleeper(void *arg, uint32_t n) {
    (void)arg; (void)n;
    sleeper_started = 1;
    while (word == 0) veil_wait(&word, 0, 10000);
    sleeper_woke = 1;
    return 0;
}

static uint8_t data[16 * 4096];
static uint8_t back[16 * 4096];
static uint8_t small[64][64];

void veil_start(void) {
    VeilModeInfo m = { .size = sizeof m };
    veil_mode_get(&m);
    put("ring_test: ");
    put(m.mode == VEIL_MODE_PERFORMANCE ? "Performance" : "Security");
    put(" Mode; perf.rings ");
    put(m.abilities & VEIL_ABILITY_PERF_RINGS ? "in force\n" : "not in force\n");

    Ring a, p;
    VeilStatus s = ring_make(&a, 64, 0, 0, 0);
    if (!(m.abilities & VEIL_ABILITY_PERF_RINGS)) {
        check(s == VEIL_DENIED, "a ring without perf.rings in force is refused", s);
        put("failures: "); put_dec(failures); put("\n");
        veil_exit(failures);
    }

    /* 1. NOPs */
    check(s == VEIL_OK, "veil_ring_create (64 entries, no poller)", s);
    if (s != VEIL_OK) veil_exit(1);
    check(a.info.entries == 64 && a.info.completions == 128 && hdr(&a)->entries == 64 && hdr(&a)->completions == 128,
          "64 entries, 128 completions, in the info and the header", a.info.completions);
    check(!(a.info.flags & VEIL_RING_POLLING) && a.info.poll_cpu == VEIL_CPU_ANY, "no poller asked, none given", a.info.flags);
    for (uint64_t i = 0; i < 64; i++) push(&a, nop(1000 + i));
    publish(&a);
    s = enter(&a, 64, 1000);
    check(s == 64, "one veil_ring_enter ran 64 NOPs", s);
    int good = 1;
    VeilRingCompletion c;
    for (uint64_t i = 0; i < 64; i++) good &= pop(&a, &c) && c.user_data == 1000 + i && c.result == 0;
    check(good && ready(&a) == 0, "64 completions in order, each 0", good);

    /* 2. files */
    VeilHandle f = 0;
    s = veil_file_open("ring_test.dat", 13, VEIL_OPEN_READ | VEIL_OPEN_WRITE | VEIL_OPEN_CREATE | VEIL_OPEN_TRUNCATE, &f);
    check(s == VEIL_OK, "ring_test.dat open", s);
    for (uint64_t i = 0; i < sizeof data; i++) data[i] = (uint8_t)(i * 7 + i / 4096);
    for (uint64_t i = 0; i < 16; i++) push(&a, io(VEIL_RING_OP_FILE_WRITE, f, i * 4096, data + i * 4096, 4096, i));
    push(&a, (VeilRingEntry){ .op = VEIL_RING_OP_FILE_SYNC, .handle = f, .user_data = 99 });
    publish(&a);
    s = enter(&a, 17, 10000);
    check(s == 17, "16 writes and a sync for one call", s);
    good = 1;
    for (uint64_t i = 0; i < 17; i++) good &= pop(&a, &c) && c.user_data == (i < 16 ? i : 99) && c.result == (i < 16 ? 4096 : 0);
    check(good, "each write moved 4096 bytes, the sync gave 0", good);
    for (uint64_t i = 0; i < 16; i++) push(&a, io(VEIL_RING_OP_FILE_READ, f, i * 4096, back + i * 4096, 4096, i));
    publish(&a);
    s = enter(&a, 16, 10000);
    check(s == 16, "16 reads for one call", s);
    good = 1;
    for (uint64_t i = 0; i < 16; i++) good &= pop(&a, &c) && c.result == 4096;
    for (uint64_t i = 0; i < sizeof data; i++) good &= data[i] == back[i];
    check(good, "what was written reads back", good);

    /* 3. errors stay in their own completion */
    push(&a, (VeilRingEntry){ .op = 99, .user_data = 1 });
    push(&a, (VeilRingEntry){ .op = VEIL_RING_OP_NOP, .flags = 1, .user_data = 2 });
    push(&a, io(VEIL_RING_OP_FILE_READ, 12344, 0, back, 64, 3));
    push(&a, io(VEIL_RING_OP_FILE_READ, f, 0, (void *)0x10, 64, 4));
    push(&a, (VeilRingEntry){ .op = VEIL_RING_OP_UI_SET, .handle = 999, .addr = (uint64_t)"x", .len = 1, .arg = 0, .user_data = 5 });
    push(&a, nop(6));
    publish(&a);
    s = enter(&a, 6, 1000);
    VeilStatus want[6] = { VEIL_INVALID_ARGUMENT, VEIL_INVALID_ARGUMENT, VEIL_BAD_HANDLE, VEIL_BAD_POINTER, VEIL_BAD_HANDLE, VEIL_OK };
    good = s == 6;
    for (uint64_t i = 0; i < 6; i++) {
        good &= pop(&a, &c) && c.user_data == i + 1 && c.result == want[i];
        if (c.result != want[i]) { put("  entry "); put_dec(i + 1); put(" gave "); put_dec(c.result); put("\n"); }
    }
    check(good, "unknown op, flags, bad handle, bad pointer, bad window each fail alone; the NOP after runs", s);

    /* 4. WAKE */
    VeilHandle t = 0;
    s = veil_thread_start(sleeper, 0, VEIL_CPU_ANY, &t);
    check(s == VEIL_OK, "a thread sleeping in veil_wait", s);
    /* Only once it sleeps in veil_wait: set the word, then wake it. */
    for (int i = 0; i < 100 && !sleeper_started; i++) sleep_ms(10);
    sleep_ms(200);
    word = 1;
    int64_t woken = 0;
    for (int i = 0; i < 50 && woken == 0; i++) {
        push(&a, (VeilRingEntry){ .op = VEIL_RING_OP_WAKE, .addr = (uint64_t)&word, .len = 1, .user_data = 7 });
        publish(&a);
        enter(&a, 1, 1000);
        if (pop(&a, &c)) woken = c.result;
        if (sleeper_woke) break;
        sleep_ms(20);
    }
    uint32_t code = 0;
    veil_thread_join(t, 5000, &code);
    check(woken == 1 && sleeper_woke, "a WAKE entry woke it", woken);

    /* 5. an impossible tail; a full completion ring */
    __atomic_store_n(&hdr(&a)->sq_tail, hdr(&a)->sq_head + 64 + 5, __ATOMIC_RELEASE);
    s = enter(&a, 0, 0);
    check(s == VEIL_INVALID_ARGUMENT, "an sq_tail past the ring is refused", s);
    publish(&a); /* back to the real one */
    s = enter(&a, 0, 0);
    check(s == 0, "and the ring works on once it is right", s);
    Ring q;
    s = ring_make(&q, 4, 4, 0, 0);
    check(s == VEIL_OK, "a ring of 4 entries and 4 completions", s);
    for (int i = 0; i < 4; i++) push(&q, nop(i));
    publish(&q);
    s = enter(&q, 0, 0);
    check(s == 4, "4 NOPs fill its completions", s);
    for (int i = 0; i < 4; i++) push(&q, nop(10 + i));
    publish(&q);
    s = enter(&q, 0, 0);
    check(s == VEIL_BUSY && hdr(&q)->sq_head == 4, "with nothing read, the next ones wait (VEIL_BUSY)", s);
    for (int i = 0; i < 4; i++) pop(&q, &c);
    s = enter(&q, 4, 1000);
    check(s == 4 && ready(&q) == 4, "read them, and the 4 waiting run", s);
    check(veil_ring_destroy(q.info.handle) == VEIL_OK, "veil_ring_destroy", 0);
    check(veil_ring_destroy(q.info.handle) == VEIL_BAD_HANDLE, "a second destroy: VEIL_BAD_HANDLE", 0);

    /* 6. speed: one call per read, then 64 to a call */
    const int N = 4096;
    uint64_t t0 = now_ns();
    for (int i = 0; i < N; i++) {
        uint64_t done = 0;
        veil_file_read(f, (uint64_t)(i % 1024) * 64, small[i % 64], 64, &done);
    }
    uint64_t direct = (now_ns() - t0) / N;
    uint64_t calls0 = a.enters;
    t0 = now_ns();
    for (int i = 0; i < N; i += 64) {
        for (int j = 0; j < 64; j++) push(&a, io(VEIL_RING_OP_FILE_READ, f, (uint64_t)((i + j) % 1024) * 64, small[j], 64, j));
        publish(&a);
        enter(&a, 64, 10000);
        while (pop(&a, &c)) {}
    }
    uint64_t batched = (now_ns() - t0) / N;
    put("64-byte reads: "); put_dec(direct); put(" ns each with veil_file_read, ");
    put_dec(batched); put(" ns each through the ring ("); put_dec(a.enters - calls0); put(" calls for "); put_dec(N); put(")\n");
    /* Printed, not checked: under emulation (QEMU TCG) the time goes to
       the kernel's work per read, not the system call, and swings from run
       to run. What the ring saves is checked above: one call for 64. */

    /* 7. a polled ring */
    s = ring_make(&p, 256, 0, VEIL_RING_POLL, 300);
    check(s == VEIL_OK, "veil_ring_create with VEIL_RING_POLL", s);
    check((p.info.flags & VEIL_RING_POLLING) && p.info.poll_cpu != 0 && p.info.poll_cpu != VEIL_CPU_ANY,
          "polled, on a CPU other than 0", p.info.poll_cpu);
    put("poller on CPU "); put_dec(p.info.poll_cpu); put("\n");
    uint64_t done_n = 0, sent = 0, wakeups = 0;
    /* No system call in this loop but veil_ring_enter (counted) when the
       poller sleeps: the time limit is a count of empty passes, not the
       clock. */
    t0 = now_ns();
    uint64_t idle_passes = 0;
    while (done_n < (uint64_t)N && idle_passes < 2000000000ull) {
        int added = 0, got = 0;
        while (sent < (uint64_t)N && push(&p, io(VEIL_RING_OP_FILE_READ, f, (sent % 1024) * 64, small[sent % 64], 64, sent))) {
            sent++;
            added = 1;
        }
        if (added) {
            publish(&p);
            if (flags(&p) & VEIL_RING_NEED_WAKEUP) { enter(&p, 0, 0); wakeups++; }
        }
        while (pop(&p, &c)) {
            if (c.result != 64) { put("  read "); put_dec(c.user_data); put(" gave "); put_dec(c.result); put("\n"); }
            done_n++;
            got = 1;
        }
        if (!added && !got) { idle_passes++; __builtin_ia32_pause(); }
    }
    uint64_t polled_ns = (now_ns() - t0) / N;
    put("polled: "); put_dec(done_n); put(" reads, "); put_dec(polled_ns); put(" ns each, ");
    put_dec(p.enters); put(" system calls ("); put_dec(wakeups); put(" to wake the poller)\n");
    check(done_n == (uint64_t)N, "every read completed", (int64_t)done_n);
    check(p.enters == 0, "no system call while the poller was awake", (int64_t)p.enters);
    sleep_ms(800);
    check(flags(&p) & VEIL_RING_NEED_WAKEUP, "idle past 300 ms, the poller sleeps (NEED_WAKEUP)", flags(&p));
    push(&p, nop(4242));
    publish(&p);
    sleep_ms(100);
    check(ready(&p) == 0, "asleep, it doesn't take a new entry by itself", ready(&p));
    s = enter(&p, 1, 2000);
    check(s == 0 && pop(&p, &c) && c.user_data == 4242, "veil_ring_enter wakes it and the entry runs", s);
    /* veil_wait on cq_tail: completions without spinning. */
    sleep_ms(800);
    uint32_t seen = hdr(&p)->cq_tail;
    push(&p, nop(4343));
    publish(&p);
    veil_wake(&hdr(&p)->sq_tail, 1); /* what veil_ring_enter would do for an asleep poller */
    s = veil_wait(&hdr(&p)->cq_tail, seen, 2000);
    check(pop(&p, &c) && c.user_data == 4343, "veil_wake on sq_tail wakes it; veil_wait on cq_tail sees the result", s);

    /* 8. the most rings */
    Ring more[VEIL_RING_MAX];
    int made = 0;
    while (made < (int)VEIL_RING_MAX && ring_make(&more[made], 1, 0, 0, 0) == VEIL_OK) made++;
    put("rings made with 2 open: "); put_dec(made); put("\n");
    check(made == (int)VEIL_RING_MAX - 2, "VEIL_RING_MAX rings at most", made);
    for (int i = 0; i < made; i++) veil_ring_destroy(more[i].info.handle);
    s = ring_make(&q, 1, 0, 0, 0);
    check(s == VEIL_OK, "once destroyed, a ring can be made again", s);
    veil_ring_destroy(q.info.handle);

    /* 9. the mode switch, done by hand */
    put("ring_test: now switch me to Security Mode (MODE APP ... SECURITY), then back\n");
    VeilModeEvent e = { .size = sizeof e };
    int to_security = 0;
    while (veil_mode_next_event(&e, 120000) == VEIL_OK) {
        if (e.kind == VEIL_MODE_CHANGED && e.to == VEIL_MODE_SECURITY) { to_security = 1; break; }
    }
    if (!to_security) {
        put("skipped: no switch to Security Mode in 2 minutes\n");
    } else {
        check((flags(&a) & VEIL_RING_SUSPENDED) && (flags(&p) & VEIL_RING_SUSPENDED), "in Security Mode both rings are SUSPENDED", flags(&p));
        push(&a, nop(5000));
        publish(&a);
        s = enter(&a, 1, 100);
        check(s == VEIL_DENIED, "veil_ring_enter is refused", s);
        push(&p, nop(5001));
        publish(&p);
        sleep_ms(500);
        check(ready(&a) == 0 && ready(&p) == 0 && hdr(&p)->sq_head == p.tail - 1, "entries wait: nothing ran", ready(&p));
        Ring x;
        s = ring_make(&x, 4, 0, 0, 0);
        check(s == VEIL_DENIED, "a new ring is refused", s);
        int back_perf = 0;
        while (veil_mode_next_event(&e, 120000) == VEIL_OK) {
            if (e.kind == VEIL_MODE_CHANGED && e.to == VEIL_MODE_PERFORMANCE) { back_perf = 1; break; }
        }
        if (!back_perf) {
            put("skipped: no switch back to Performance Mode in 2 minutes\n");
        } else {
            check(!(flags(&a) & VEIL_RING_SUSPENDED) && !(flags(&p) & VEIL_RING_SUSPENDED), "back in Performance Mode: not suspended", flags(&p));
            s = enter(&a, 1, 1000);
            check(s == 1 && pop(&a, &c) && c.user_data == 5000, "the waiting entry runs", s);
            s = enter(&p, 1, 2000);
            check(pop(&p, &c) && c.user_data == 5001, "the poller runs its waiting entry", s);
        }
    }

    /* 10. end with the polled ring running */
    veil_file_close(f);
    check(veil_ring_destroy(a.info.handle) == VEIL_OK, "the first ring destroyed", 0);
    push(&p, nop(6000));
    publish(&p);
    put("failures: "); put_dec(failures); put(" (ending with the polled ring still running)\n");
    veil_exit(failures);
}
