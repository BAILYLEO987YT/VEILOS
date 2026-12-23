/* grant_perf: step N9's test of perf.cores, perf.slice, perf.writeback and
 * sec.drop (NATIVE_ABI_DESIGN.md §10), a native app. Run it in
 * Performance Mode (its perf.* grants are in its Performance profile).
 *
 *  1. veil_hw_place with VEIL_PLACE_RESERVE: the CPUs nothing else runs on
 *     become its own (CPU 0 never, and one CPU is always left to the rest).
 *  2. A crew on exactly those CPUs spins for 60 s. Meanwhile HW CORES in a
 *     terminal must show nothing but the CPUs' park loops and its own
 *     workers there; a second grant_perf gets VEIL_BUSY (nothing left to
 *     reserve), and other programs' threads start elsewhere.
 *  3. It drops perf.cores (sec.drop): the CPUs go back, and its placement
 *     no longer says reserved.
 *  4. Files: one in its own folder (written back only while perf.writeback
 *     is in force, made durable with veil_file_sync) and one in a scratch
 *     folder, grants_scratch (written back in either mode). MODE in the
 *     terminal shows how much each program wrote through and left in the
 *     cache. A scratch folder must be inside its folder and exist.
 *  5. It drops files.write: a write on a file it still has open is then
 *     refused.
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

static void put_set(uint64_t m) {
    if (!m) { put("none"); return; }
    int first = 1;
    for (int c = 0; c < 64; c++) {
        if (!(m & (1ull << c))) continue;
        int e = c;
        while (e + 1 < 64 && (m & (1ull << (e + 1)))) e++;
        if (!first) put(",");
        first = 0;
        put_dec(c);
        if (e > c) { put("-"); put_dec(e); }
        c = e;
    }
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

static uint64_t now_ms(void) {
    uint64_t ns = 0;
    veil_sys_clock(&ns);
    return ns / 1000000;
}

/* ----- the crew on the reserved CPUs ----- */

static volatile uint64_t until_ms;
static volatile uint64_t ran_on;    /* CPUs the workers found themselves on */
static volatile uint64_t spins[64];

static uint32_t worker(void *arg, uint32_t n) {
    (void)arg;
    __atomic_fetch_or(&ran_on, 1ull << veil_thread_cpu(), __ATOMIC_SEQ_CST);
    uint64_t count = 0;
    while (now_ms() < until_ms) {
        for (int i = 0; i < 100000; i++) __asm__ volatile("" ::: "memory");
        count++;
    }
    spins[n & 63] = count;
    return 0;
}

static VeilStatus write_file(const char *path, uint64_t bytes, int sync) {
    static uint8_t block[16384];
    for (uint64_t i = 0; i < sizeof block; i++) block[i] = (uint8_t)i;
    VeilHandle f = 0;
    VeilStatus s = veil_file_open(path, text_len(path), VEIL_OPEN_WRITE | VEIL_OPEN_CREATE | VEIL_OPEN_TRUNCATE, &f);
    if (s != VEIL_OK) return s;
    for (uint64_t at = 0; at < bytes && s == VEIL_OK; at += sizeof block) {
        uint64_t done = 0;
        s = veil_file_write(f, at, block, sizeof block, &done);
    }
    if (s == VEIL_OK && sync) s = veil_file_sync(f);
    veil_file_close(f);
    return s;
}

void veil_start(void) {
    VeilModeInfo m = { .size = sizeof m };
    veil_mode_get(&m);
    put("grant_perf: ");
    put(m.mode == VEIL_MODE_PERFORMANCE ? "Performance" : "Security");
    put(" Mode; perf.cores ");
    put(m.abilities & VEIL_ABILITY_PERF_CORES ? "in force" : "not in force");
    put(", perf.writeback ");
    put(m.abilities & VEIL_ABILITY_PERF_WRITEBACK ? "in force\n" : "not in force\n");

    /* 1. reserve */
    VeilPlaceRequest req = { .size = sizeof req, .hw_class = VEIL_HW_CPU, .objective = VEIL_PLACEMENT_DEFAULT,
                             .spread = VEIL_SPREAD_ALL, .flags = VEIL_PLACE_RESERVE };
    VeilPlacement got = { .size = sizeof got };
    VeilStatus s = veil_hw_place(&req, &got);
    int reserved = s == VEIL_OK && (got.flags & VEIL_PLACE_RESERVED);
    if (m.abilities & VEIL_ABILITY_PERF_CORES) {
        put("reserved CPUs: ");
        put_set(s == VEIL_OK ? got.devices : 0);
        put("\n");
        check(reserved || s == VEIL_BUSY, "veil_hw_place with VEIL_PLACE_RESERVE", s);
        if (s == VEIL_BUSY) put("(nothing left to reserve: another grant_perf holds them?)\n");
    } else {
        check(s == VEIL_DENIED, "reserving without perf.cores in force is refused", s);
    }
    check(got.devices == 0 || !(got.devices & 1), "CPU 0 is never reserved", (int64_t)got.devices);

    /* 2. the crew on them */
    if (reserved) {
        until_ms = now_ms() + 60000;
        VeilCrewSpec spec = { .size = sizeof spec, .cpus = got.devices, .entry = worker, .arg = 0 };
        VeilHandle crew = 0;
        s = veil_crew_create(&spec, &crew);
        check(s >= 0, "a crew on the reserved CPUs (run HW CORES now)", s);
        if (s >= 0) {
            veil_crew_destroy(crew);
            put("the workers ran on CPUs ");
            put_set(ran_on);
            put("\n");
            check(ran_on == got.devices, "every worker ran on its reserved CPU", (int64_t)ran_on);
        }
    }

    /* 3. drop perf.cores */
    s = veil_ability_drop(VEIL_ABILITY_PERF_CORES);
    check(s == VEIL_OK, "perf.cores dropped", s);
    VeilPlacement after = { .size = sizeof after };
    veil_hw_placement(VEIL_HW_CPU, &after);
    check(!(after.flags & VEIL_PLACE_RESERVED), "no longer reserved after the drop", after.flags);
    s = veil_hw_place(&req, &got);
    check(s == VEIL_DENIED, "reserving after the drop is refused", s);

    /* 4. files */
    s = write_file("grant_perf.dat", 256 * 1024, 1);
    check(s == VEIL_OK, "256 KiB in its own folder, then veil_file_sync", s);
    s = veil_file_scratch("grants_scratch", 14);
    check(s == VEIL_OK, "grants_scratch marked as scratch", s);
    s = write_file("grants_scratch/cache.bin", 512 * 1024, 0);
    check(s == VEIL_OK, "512 KiB in the scratch folder", s);
    s = veil_file_scratch(".", 1);
    check(s == VEIL_DENIED, "its own folder can't be scratch", s);
    s = veil_file_scratch("no_such_folder", 14);
    check(s == VEIL_NOT_FOUND, "a missing folder can't be scratch", s);
    s = veil_file_scratch("/home", 5);
    check(s == VEIL_DENIED, "a folder outside its own can't be scratch", s);

    /* 5. drop files.write with a file open */
    VeilHandle f = 0;
    s = veil_file_open("grant_perf.dat", 14, VEIL_OPEN_WRITE, &f);
    check(s == VEIL_OK, "grant_perf.dat open for writing", s);
    s = veil_ability_drop(VEIL_ABILITY_FILES_WRITE);
    check(s == VEIL_OK, "files.write dropped", s);
    uint64_t done = 0;
    s = veil_file_write(f, 0, "x", 1, &done);
    check(s == VEIL_DENIED, "a write on the open file is then refused", s);
    veil_file_close(f);

    put("failures: ");
    put_dec(failures);
    put("\n");
    veil_exit(failures);
}
