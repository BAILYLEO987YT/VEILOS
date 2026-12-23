/* mem_test: step N9's test of perf.memory (NATIVE_ABI_DESIGN.md §10), a
 * native app. Start it in Performance Mode (MODE PERFORMANCE, then
 * RUN /tests/mem_test.exe): perf.memory is in its Performance profile only.
 *
 *  1. veil_mem_stats: a size too small is refused; perf.memory is in force
 *     (VEIL_MEM_UP_FRONT).
 *  2. Up front: the main stack came in whole at the start, so touching
 *     600 KiB of it brings nothing in by a fault; a new thread's stack is
 *     in as it starts, the same.
 *  3. 2 MiB pages: 8 MiB comes on a 2 MiB boundary, all of it in 2 MiB
 *     pages, zeroed, and is written and read back with no fault; 3 MiB and
 *     12 KiB is one 2 MiB page and 4 KiB pages; under 2 MiB is 4 KiB pages.
 *  4. A protection change on part of a 2 MiB page splits it (the rest of
 *     it stays writable); one on a whole 2 MiB page keeps it whole; freeing
 *     gives the 2 MiB pages back.
 *  5. RWX memory in a 2 MiB page (Performance Mode allows it) runs.
 *  6. A mode switch, done by hand in a terminal (MODE APP <pid> SECURITY,
 *     then PERFORMANCE). In Security Mode: perf.memory is out of force; a
 *     big allocation is 4 KiB pages; a new thread's stack comes in on
 *     demand (faults); what was in stays (2 MiB pages included); the RWX
 *     code still runs (the serial log says its 2 MiB lost write access).
 *     Back in Performance Mode: up front again, new stacks in as they
 *     start. Skipped if no switch comes within 2 minutes.
 *  7. Read-only memory made writable, in 2 MiB pages and in 4 KiB pages
 *     (the page tables above them must allow writing too: they didn't,
 *     for a table made for read-only memory). The 2 MiB pages go where
 *     memory freed earlier left an empty page table too.
 *  8. Dropped (sec.drop): out of force for good; what it has stays.
 * Prints "ok:" or "FAIL:" per check; exits with the number of failures. */
#include <veil.h>

#define MIB (1024ull * 1024)
#define LARGE (2 * MIB)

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

static void check(int ok, const char *what, int64_t value) {
    put(ok ? "ok: " : "FAIL: ");
    put(what);
    put(" (");
    put_dec(value);
    put(")\n");
    if (!ok) failures++;
}

static VeilMemStats stats(void) {
    VeilMemStats s = { .size = sizeof s };
    if (veil_mem_stats(&s) != VEIL_OK) {
        put("FAIL: veil_mem_stats\n");
        failures++;
    }
    return s;
}

static void show(const char *when) {
    VeilMemStats s = stats();
    put("mem_test: ");
    put(when);
    put(": ");
    put_dec((int64_t)(s.resident / 1024));
    put(" KiB in, ");
    put_dec((int64_t)(s.large / 1024));
    put(" KiB in 2 MiB pages, ");
    put_dec((int64_t)s.faults);
    put(" faults, ");
    put(s.flags & VEIL_MEM_UP_FRONT ? "up front\n" : "on demand\n");
}

/* The step between bytes written: read at run time, so the compiler must
 * keep all of each frame's array (with constant indices it kept only the
 * bytes written, and 200 levels touched 10 KiB). */
static volatile uint32_t stride = 512;

/* Uses about 3 KiB of stack per level, every 512 bytes of it written
 * (under 4 KiB a frame: no stack probe is called, there being no C
 * library). */
static uint64_t deep(int n) {
    volatile uint8_t pad[3000];
    uint32_t step = stride;
    for (uint32_t i = 0; i < sizeof pad; i += step) pad[i] = (uint8_t)(n + i);
    if (n == 0) return pad[0] + 1;
    return deep(n - 1) + pad[0];
}

/* 200 levels: about 600 KiB. */
static uint64_t touch_stack(void) { return deep(200); }

/* A thread that touches 600 KiB of its stack: the faults that took. */
static uint32_t stack_thread(void *arg, uint32_t worker) {
    (void)worker;
    uint64_t before = stats().faults;
    uint64_t sum = touch_stack();
    *(uint64_t *)arg = stats().faults - before + (sum == 0 ? 1000000 : 0);
    return 0;
}

static int64_t thread_faults(void) {
    uint64_t faults = 0;
    VeilHandle t;
    if (veil_thread_start(stack_thread, &faults, VEIL_CPU_ANY, &t) != VEIL_OK) return -1;
    uint32_t code = 0;
    if (veil_thread_join(t, 10000, &code) != VEIL_OK) return -2;
    return (int64_t)faults;
}

/* Writes every page of `p` (a pattern) and reads it back: 1 if all held. */
static int fill_and_check(uint8_t *p, uint64_t size, uint8_t seed) {
    for (uint64_t i = 0; i < size; i += 4096) {
        p[i] = (uint8_t)(seed + i / 4096);
        p[i + 4095] = (uint8_t)(seed ^ (i / 4096));
    }
    for (uint64_t i = 0; i < size; i += 4096) {
        if (p[i] != (uint8_t)(seed + i / 4096) || p[i + 4095] != (uint8_t)(seed ^ (i / 4096))) return 0;
    }
    return 1;
}

static int all_zero(const uint8_t *p, uint64_t size) {
    for (uint64_t i = 0; i < size; i += 512)
        if (p[i]) return 0;
    return 1;
}

typedef int (*Code)(void);

/* mov eax, 42; ret */
static const uint8_t answer[] = { 0xB8, 0x2A, 0x00, 0x00, 0x00, 0xC3 };

/* Read-only memory of `size` (`large` bytes of it in 2 MiB pages) made
 * writable, written and read back. */
static void read_only_to_writable(uint64_t size, uint64_t large, const char *what) {
    uint8_t *p = 0;
    VeilMemStats before = stats();
    VeilStatus s = veil_mem_alloc(size, VEIL_PROT_READ, (void **)&p);
    VeilMemStats after = stats();
    check(s == VEIL_OK && all_zero(p, size) && after.large - before.large == large, what, (int64_t)((after.large - before.large) / 1024));
    if (s != VEIL_OK) return;
    s = veil_mem_protect(p, size, VEIL_PROT_READ | VEIL_PROT_WRITE);
    check(s == VEIL_OK, "made writable", s);
    if (s == VEIL_OK) check(fill_and_check(p, size, 0x5A), "every page written and read back", 0);
    veil_mem_free(p);
}

static int32_t app_main(void) {
    put("mem_test: perf.memory (2 MiB pages, memory up front)\n");
    VeilModeInfo m = { .size = sizeof m };
    veil_mode_get(&m);
    int perf = m.mode == VEIL_MODE_PERFORMANCE;
    VeilStatus s;

    /* 1. the call */
    VeilMemStats small = { .size = 8 };
    s = veil_mem_stats(&small);
    check(s == VEIL_TOO_SMALL, "a VeilMemStats too small is refused", s);
    VeilMemStats st = stats();
    show("at the start");
    if (!perf) {
        check(!(st.flags & VEIL_MEM_UP_FRONT), "Security Mode: perf.memory is not in force", st.flags);
        put("mem_test: start it in Performance Mode for the rest\n");
        put("mem_test: ");
        put_dec(failures);
        put(" failures\n");
        return failures;
    }
    check(st.flags & VEIL_MEM_UP_FRONT, "perf.memory is in force", st.flags);
    check(st.resident >= MIB, "its stack is in: at least 1 MiB in", (int64_t)(st.resident / 1024));

    /* 2. up front */
    uint64_t f0 = stats().faults;
    uint64_t sum = touch_stack();
    uint64_t f1 = stats().faults;
    check(sum != 0 && f1 == f0, "600 KiB of the main stack touched: no fault", (int64_t)(f1 - f0));
    int64_t tf = thread_faults();
    check(tf == 0, "a new thread touches 600 KiB of its stack: no fault", tf);

    /* 3. 2 MiB pages */
    uint8_t *big = 0;
    VeilMemStats b0 = stats();
    s = veil_mem_alloc(8 * MIB, VEIL_PROT_READ | VEIL_PROT_WRITE, (void **)&big);
    VeilMemStats b1 = stats();
    check(s == VEIL_OK, "8 MiB", s);
    check(((uint64_t)big & (LARGE - 1)) == 0, "on a 2 MiB boundary", (int64_t)((uint64_t)big & (LARGE - 1)));
    check(b1.large - b0.large == 8 * MIB, "all of it in 2 MiB pages", (int64_t)((b1.large - b0.large) / 1024));
    check(all_zero(big, 8 * MIB), "zeroed", 0);
    check(fill_and_check(big, 8 * MIB, 1), "written and read back", 0);
    VeilMemStats b2 = stats();
    check(b2.faults == b1.faults, "no fault", (int64_t)(b2.faults - b1.faults));

    uint8_t *odd = 0;
    s = veil_mem_alloc(3 * MIB + 12 * 1024, VEIL_PROT_READ | VEIL_PROT_WRITE, (void **)&odd);
    VeilMemStats b3 = stats();
    check(s == VEIL_OK && b3.large - b2.large == LARGE, "3 MiB and 12 KiB: one 2 MiB page", (int64_t)((b3.large - b2.large) / 1024));
    check(b3.resident - b2.resident == 3 * MIB + 12 * 1024, "and 4 KiB pages for the rest", (int64_t)((b3.resident - b2.resident) / 1024));
    check(fill_and_check(odd, 3 * MIB + 12 * 1024, 2), "written and read back", 0);

    uint8_t *less = 0;
    s = veil_mem_alloc(LARGE - 4096, VEIL_PROT_READ | VEIL_PROT_WRITE, (void **)&less);
    VeilMemStats b4 = stats();
    check(s == VEIL_OK && b4.large == b3.large, "under 2 MiB: 4 KiB pages", (int64_t)((b4.large - b3.large) / 1024));
    veil_mem_free(less);

    /* 4. protection changes and freeing */
    s = veil_mem_protect(big + LARGE + 4096, 4096, VEIL_PROT_READ);
    VeilMemStats p1 = stats();
    check(s == VEIL_OK && b4.large - p1.large == LARGE, "4 KiB of a 2 MiB page made read-only: that one is split", (int64_t)((b4.large - p1.large) / 1024));
    check(big[LARGE + 4096] == (uint8_t)(1 + (LARGE + 4096) / 4096), "the read-only page still reads", big[LARGE + 4096]);
    big[LARGE] = 7;
    big[2 * LARGE - 1] = 9;
    check(big[LARGE] == 7 && big[2 * LARGE - 1] == 9, "the rest of it is still writable", 0);
    s = veil_mem_protect(big + 2 * LARGE, LARGE, VEIL_PROT_READ);
    VeilMemStats p2 = stats();
    check(s == VEIL_OK && p2.large == p1.large, "a whole 2 MiB page made read-only stays whole", (int64_t)((p1.large - p2.large) / 1024));
    check(big[2 * LARGE + 8192] == (uint8_t)(1 + (2 * LARGE + 8192) / 4096), "and reads", 0);
    s = veil_mem_protect(big + 2 * LARGE, LARGE, VEIL_PROT_READ | VEIL_PROT_WRITE);
    big[2 * LARGE + 8192] = 3;
    check(s == VEIL_OK && big[2 * LARGE + 8192] == 3, "writable again", s);
    s = veil_mem_free(big);
    VeilMemStats p3 = stats();
    check(s == VEIL_OK && p2.large - p3.large == 6 * MIB, "freed: its 2 MiB pages are gone", (int64_t)((p2.large - p3.large) / 1024));
    check(p2.resident - p3.resident == 8 * MIB, "and all of its memory", (int64_t)((p2.resident - p3.resident) / 1024));

    /* 5. RWX in a 2 MiB page */
    uint8_t *rwx = 0;
    s = veil_mem_alloc(LARGE, VEIL_PROT_READ | VEIL_PROT_WRITE | VEIL_PROT_EXECUTE, (void **)&rwx);
    VeilMemStats r1 = stats();
    check(s == VEIL_OK && r1.large - p3.large == LARGE, "2 MiB of RWX memory: a 2 MiB page", (int64_t)((r1.large - p3.large) / 1024));
    int got = 0;
    if (s == VEIL_OK) {
        for (unsigned i = 0; i < sizeof answer; i++) rwx[i] = answer[i];
        got = ((Code)(void *)rwx)();
    }
    check(got == 42, "code written into it runs", got);
    show("before the switch");

    /* 6. a mode switch, by hand */
    put("mem_test: now switch me to Security Mode (MODE APP ... SECURITY), then back\n");
    VeilModeEvent e = { .size = sizeof e };
    int to_security = 0;
    while (veil_mode_next_event(&e, 120000) == VEIL_OK) {
        if (e.kind == VEIL_MODE_CHANGED && e.to == VEIL_MODE_SECURITY) { to_security = 1; break; }
    }
    if (!to_security) {
        put("skipped: no switch to Security Mode in 2 minutes\n");
    } else {
        show("in Security Mode");
        VeilMemStats q0 = stats();
        check(!(q0.flags & VEIL_MEM_UP_FRONT), "perf.memory is out of force", q0.flags);
        check(q0.large == r1.large, "what was in 2 MiB pages stays", (int64_t)(q0.large / 1024));
        uint8_t *sec = 0;
        s = veil_mem_alloc(4 * MIB, VEIL_PROT_READ | VEIL_PROT_WRITE, (void **)&sec);
        VeilMemStats q1 = stats();
        check(s == VEIL_OK && q1.large == q0.large, "4 MiB now: 4 KiB pages", (int64_t)((q1.large - q0.large) / 1024));
        check(s == VEIL_OK && fill_and_check(sec, 4 * MIB, 3), "written and read back", 0);
        tf = thread_faults();
        check(tf >= 100, "a new thread's stack comes in on demand", tf);
        got = ((Code)(void *)rwx)();
        check(got == 42, "the RWX code still runs (it can't be written now)", got);
        put("mem_test: waiting to be switched back\n");
        int back_perf = 0;
        while (veil_mode_next_event(&e, 120000) == VEIL_OK) {
            if (e.kind == VEIL_MODE_CHANGED && e.to == VEIL_MODE_PERFORMANCE) { back_perf = 1; break; }
        }
        if (!back_perf) {
            put("skipped: no switch back to Performance Mode in 2 minutes\n");
        } else {
            show("back in Performance Mode");
            VeilMemStats q2 = stats();
            check(q2.flags & VEIL_MEM_UP_FRONT, "perf.memory is in force again", q2.flags);
            tf = thread_faults();
            check(tf == 0, "a new thread's stack is in as it starts again", tf);
            uint8_t *again = 0;
            VeilMemStats q3 = stats();
            s = veil_mem_alloc(4 * MIB, VEIL_PROT_READ | VEIL_PROT_WRITE, (void **)&again);
            VeilMemStats q4 = stats();
            check(s == VEIL_OK && q4.large - q3.large == 4 * MIB, "4 MiB in 2 MiB pages again", (int64_t)((q4.large - q3.large) / 1024));
            if (s == VEIL_OK) veil_mem_free(again);
        }
        if (sec) veil_mem_free(sec);
    }

    /* 7. read-only made writable */
    read_only_to_writable(4 * MIB, 4 * MIB, "4 MiB read-only, in 2 MiB pages (KiB)");

    /* 8. dropped */
    VeilMemStats d0 = stats();
    s = veil_ability_drop(VEIL_ABILITY_PERF_MEMORY);
    VeilMemStats d1 = stats();
    check(s == VEIL_OK && !(d1.flags & VEIL_MEM_UP_FRONT), "perf.memory dropped: out of force", d1.flags);
    check(d1.large == d0.large, "what is in 2 MiB pages stays", (int64_t)(d1.large / 1024));
    read_only_to_writable(4 * MIB, 0, "4 MiB read-only, in 4 KiB pages (KiB in 2 MiB pages)");
    show("at the end");

    put("mem_test: ");
    put_dec(failures);
    put(" failures\n");
    return failures;
}

VEIL_APP_MAIN(app_main)
