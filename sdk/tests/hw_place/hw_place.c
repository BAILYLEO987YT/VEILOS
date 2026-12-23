/* hw_place: step N8's test app (NATIVE_ABI_DESIGN.md §9, the CPU part).
 * Its manifest says placement = "efficiency" and declares crew and
 * hw.inspect (not crew.all_cpus). It lists the CPUs, checks that it started
 * where its placement says (its first thread, new threads and the crew),
 * asks for other placements with veil_hw_place, and checks the refusals.
 * Prints "ok:" or "FAIL:" per check; exits with the number of failures.
 *
 * Under the user's APP_PLACEMENT for org.veilos.tests.hw_place, every set
 * is chosen inside theirs: the checks that depend on what the app asked for
 * then only check that the user chose (VEIL_PLACED_BY_USER), and the sets
 * are printed for the person running the test to compare. */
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

static void put_n(const char *s, uint64_t max) {
    uint64_t n = 0;
    while (n < max && s[n]) n++;
    veil_console_write(s, n);
}

/* A CPU set as "1,3-4". */
static void put_set(uint64_t m) {
    if (!m) { put("none"); return; }
    int first = 1;
    for (int c = 0; c < 64; c++) {
        if (!(m & (1ull << c))) continue;
        int e = c;
        while (e + 1 < 64 && (m & (1ull << (e + 1)))) e++;
        if (!first) put(",");
        first = 0;
        put_u64((uint64_t)c);
        if (e > c) { put("-"); put_u64((uint64_t)e); }
        c = e;
    }
}

static int failures;

static void check(int ok, const char *what) {
    put(ok ? "ok: " : "FAIL: ");
    put(what);
    put("\n");
    if (!ok) failures++;
}

#define OR(p, v) __atomic_fetch_or((p), (v), __ATOMIC_SEQ_CST)

static const char *objective_name(uint32_t o) {
    switch (o) {
    case VEIL_PLACEMENT_DEFAULT: return "default";
    case VEIL_PLACEMENT_PERFORMANCE: return "performance";
    case VEIL_PLACEMENT_EFFICIENCY: return "efficiency";
    case VEIL_PLACEMENT_BALANCED: return "balanced";
    default: return "?";
    }
}

static const char *source_name(uint32_t s) {
    switch (s) {
    case VEIL_PLACED_BY_NONE: return "nobody";
    case VEIL_PLACED_BY_MANIFEST: return "the manifest";
    case VEIL_PLACED_BY_APP: return "the app";
    case VEIL_PLACED_BY_USER: return "the user";
    default: return "?";
    }
}

static void put_placement(const char *what, const VeilPlacement *p) {
    put(what); put(": CPUs "); put_set(p->devices);
    put(", "); put(objective_name(p->objective));
    put(", by "); put(source_name(p->source));
    if (p->flags & VEIL_PLACE_NO_SUCH_KIND) put(", no such cores");
    if (p->flags & VEIL_PLACE_PREFERENCE_SKIPPED) put(", a preference skipped");
    if (p->flags & VEIL_PLACE_SIMULATED) put(", kinds SIMULATED");
    put("\n");
}

/* ----- where threads run ----- */

static uint32_t report_cpu(void *arg, uint32_t worker) {
    (void)worker;
    *(volatile int64_t *)arg = veil_thread_cpu();
    return 0;
}

/* The CPUs `n` unpinned threads started on (each kept busy a moment so the
 * next one goes elsewhere). */
static uint32_t busy_report(void *arg, uint32_t worker) {
    (void)worker;
    OR((volatile uint64_t *)arg, 1ull << veil_thread_cpu());
    uint64_t t0 = 0, t = 0;
    veil_sys_clock(&t0);
    do { veil_sys_clock(&t); } while (t - t0 < 20000000ull);
    return 0;
}

static uint64_t unpinned_cpus(int n) {
    volatile uint64_t mask = 0;
    VeilHandle h[16];
    int started = 0;
    for (int i = 0; i < n && i < 16; i++)
        if (veil_thread_start(busy_report, (void *)&mask, VEIL_CPU_ANY, &h[started]) == VEIL_OK) started++;
    for (int i = 0; i < started; i++) veil_thread_join(h[i], VEIL_WAIT_FOREVER, 0);
    return mask;
}

static volatile uint64_t crew_mask;

static void crew_body(void *ctx, uint64_t begin, uint64_t end) {
    (void)ctx;
    OR(&crew_mask, 1ull << veil_thread_cpu());
    /* Long enough per item that every worker takes some. */
    for (uint64_t i = begin; i < end; i++) {
        uint64_t t0 = 0, t = 0;
        veil_sys_clock(&t0);
        do { veil_sys_clock(&t); } while (t - t0 < 2000000ull);
    }
}

/* The CPUs the crew's workers ran on, after starting it afresh. */
static uint64_t crew_cpus(void) {
    veil_crew_shutdown();
    crew_mask = 0;
    veil_crew_for_each(64, 1, crew_body, 0);
    return crew_mask;
}

/* ----- requests ----- */

static VeilPlaceRequest req;

static void request(uint32_t objective, uint32_t spread) {
    uint8_t *b = (uint8_t *)&req;
    for (uint64_t i = 0; i < sizeof req; i++) b[i] = 0;
    req.size = sizeof req;
    req.hw_class = VEIL_HW_CPU;
    req.objective = objective;
    req.spread = spread;
}

static VeilStatus place(VeilPlacement *out) {
    out->size = sizeof *out;
    return veil_hw_place(&req, out);
}

static VeilHwDevice devs[VEIL_MAX_CPUS];
static VeilTopology topo;

static int run(void) {
    put("hw_place (C), ABI ");
    uint32_t v = 0;
    veil_sys_version(&v);
    put_u64(v >> 16); put("."); put_u64(v & 0xFFFF); put("\n");
    check(v >= 0x10004, "the kernel has ABI 1.4");
    check(veil_sys_has(VEIL_CALL_HW_LIST) == 1 && veil_sys_has(VEIL_CALL_HW_PLACE) == 1
          && veil_sys_has(VEIL_CALL_HW_PLACEMENT) == 1, "veil_sys_has knows the hw calls");

    /* ----- the list ----- */
    uint64_t count = 0;
    VeilStatus s = veil_hw_list(VEIL_HW_CPU, 0, 0, &count);
    check(s == VEIL_TOO_SMALL && count > 0, "veil_hw_list with no room gives the count");
    devs[0].size = sizeof devs[0];
    uint64_t got = 0;
    check(veil_hw_list(VEIL_HW_CPU, devs, VEIL_MAX_CPUS, &got) == VEIL_OK && got == count, "veil_hw_list lists every CPU");
    devs[0].size = 8;
    check(veil_hw_list(VEIL_HW_CPU, devs, VEIL_MAX_CPUS, &got) == VEIL_TOO_SMALL, "a too-small entry is refused");
    devs[0].size = sizeof devs[0];
    veil_hw_list(VEIL_HW_CPU, devs, VEIL_MAX_CPUS, &got);
    check(veil_hw_list(VEIL_HW_GPU, devs, VEIL_MAX_CPUS, &got) == VEIL_NOT_IMPLEMENTED, "GPUs aren't listed yet");
    check(veil_hw_list(99, devs, VEIL_MAX_CPUS, &got) == VEIL_INVALID_ARGUMENT, "an unknown class is refused");
    got = count;

    uint64_t perf = 0, eff = 0, listed_placed = 0, all = 0;
    int simulated = 0, smt_ok = 1;
    put("cpu: "); put_n(devs[0].name, sizeof devs[0].name); put(" ("); put_n(devs[0].vendor, sizeof devs[0].vendor); put("), family ");
    put_hex(devs[0].family); put(" model "); put_hex(devs[0].model);
    put(", base "); put_u64(devs[0].base_mhz); put(" MHz\n");
    for (uint64_t i = 0; i < got; i++) {
        VeilHwDevice *d = &devs[i];
        uint64_t bit = 1ull << d->index;
        all |= bit;
        put("  cpu "); put_u64(d->index);
        put(d->power == VEIL_POWER_PERFORMANCE ? ": performance core" : d->power == VEIL_POWER_EFFICIENCY ? ": efficiency core" : ": core");
        put(", package "); put_u64(d->package); put(" core "); put_u64(d->core); put(" thread "); put_u64(d->thread);
        put(", SMT "); put_set(d->smt_siblings);
        put(", L2 "); put_u64(d->l2_kib); put(" KiB with "); put_set(d->l2_siblings);
        put(", L3 "); put_u64(d->l3_kib); put(" KiB with "); put_set(d->l3_siblings);
        put(", features "); put_hex(d->features);
        if (d->flags & VEIL_HW_BOOT) put(", boot");
        if (d->flags & VEIL_HW_ALLOWED) put(", allowed");
        if (d->flags & VEIL_HW_PLACED) put(", placed");
        if (d->flags & VEIL_HW_SIMULATED) put(", SIMULATED");
        put("\n");
        if (d->power == VEIL_POWER_PERFORMANCE) perf |= bit;
        if (d->power == VEIL_POWER_EFFICIENCY) eff |= bit;
        if (d->flags & VEIL_HW_PLACED) listed_placed |= bit;
        if (d->flags & VEIL_HW_SIMULATED) simulated = 1;
        if (!(d->smt_siblings & bit)) smt_ok = 0;
        /* A CPU's SMT siblings list it back. */
        for (uint64_t j = 0; j < got; j++)
            if ((d->smt_siblings >> devs[j].index) & 1)
                if (!((devs[j].smt_siblings >> d->index) & 1)) smt_ok = 0;
    }
    check(smt_ok, "SMT siblings include the CPU and agree with each other");
    int hybrid = perf && eff;
    put(hybrid ? (simulated ? "hybrid CPU (SIMULATED kinds)\n" : "hybrid CPU\n") : "every core the same kind\n");

    /* ----- where it started ----- */
    VeilPlacement p0;
    p0.size = sizeof p0;
    check(veil_hw_placement(VEIL_HW_CPU, &p0) == VEIL_OK, "veil_hw_placement");
    put_placement("started on", &p0);
    int user = p0.source == VEIL_PLACED_BY_USER;
    if (user) {
        put("(the user's APP_PLACEMENT chose: the sets below are theirs)\n");
    } else {
        check(p0.source == VEIL_PLACED_BY_MANIFEST && p0.objective == VEIL_PLACEMENT_EFFICIENCY, "the manifest's placement is in force");
        if (hybrid)
            check(p0.devices == (eff & ~1ull) || p0.devices == eff, "an efficiency app starts on the efficiency cores");
        else
            check((p0.flags & VEIL_PLACE_NO_SUCH_KIND) && p0.devices == (all & ~1ull), "without efficiency cores it gets every CPU but 0");
    }
    check(!(p0.devices & 1) || user, "CPU 0 isn't in it (no crew.all_cpus)");
    check(listed_placed == p0.devices, "veil_hw_list marks the same CPUs placed");
    int64_t me = veil_thread_cpu();
    put("first thread on CPU "); put_u64((uint64_t)me); put("\n");
    check(me >= 0 && ((p0.devices >> me) & 1), "the first thread runs in the placement");

    topo.size = sizeof topo;
    veil_sys_topology(&topo);
    check(topo.allowed == p0.devices, "the CPUs it may pin to are the placement");
    uint64_t ran = unpinned_cpus(8);
    put("unpinned threads ran on "); put_set(ran); put("\n");
    check(ran && !(ran & ~p0.devices), "unpinned threads start only in the placement");
    if (__builtin_popcountll(p0.devices) > 1)
        check(__builtin_popcountll(ran) > 1, "and are spread over it");
    uint64_t cm = crew_cpus();
    put("crew ran on "); put_set(cm); put(" ("); put_u64(veil_crew_workers()); put(" workers)\n");
    check(cm == p0.devices && veil_crew_workers() == (uint32_t)__builtin_popcountll(p0.devices), "the crew is a worker on each CPU of the placement");

    /* Pinning outside the placement. */
    uint64_t outside = all & ~p0.devices & ~1ull;
    VeilHandle h = 0;
    if (outside) {
        uint32_t c = (uint32_t)__builtin_ctzll(outside);
        check(veil_thread_start(report_cpu, 0, c, &h) == VEIL_DENIED, "pinning a thread outside the placement is refused");
    }

    /* ----- asking ----- */
    VeilPlacement g;
    request(VEIL_PLACEMENT_PERFORMANCE, VEIL_SPREAD_ALL);
    check(place(&g) == VEIL_OK, "veil_hw_place performance");
    put_placement("performance", &g);
    if (user) {
        check(g.source == VEIL_PLACED_BY_USER, "the user's placement still decides");
    } else {
        check(g.source == VEIL_PLACED_BY_APP && g.objective == VEIL_PLACEMENT_PERFORMANCE, "the app's request is in force");
        if (hybrid) check(g.devices == (perf & ~1ull) || g.devices == perf, "performance: the performance cores");
        else check(g.devices == (all & ~1ull), "performance without hybrid cores: every CPU but 0");
    }
    ran = unpinned_cpus(8);
    put("unpinned threads ran on "); put_set(ran); put("\n");
    check(ran && !(ran & ~g.devices), "new threads follow the new placement");
    cm = crew_cpus();
    put("crew ran on "); put_set(cm); put("\n");
    check(cm == g.devices, "a crew started again follows it too");

    /* One CPU, by requirement. */
    uint32_t last = 0;
    for (uint64_t i = 0; i < got; i++) if (devs[i].index > last) last = devs[i].index;
    request(VEIL_PLACEMENT_DEFAULT, VEIL_SPREAD_ALL);
    req.require.devices = 1ull << last;
    s = place(&g);
    put_placement("require the last CPU", &g);
    if (!user || s == VEIL_OK) {
        check(s == VEIL_OK && g.devices == (1ull << last), "a requirement narrows the set to one CPU");
        volatile int64_t where = -1;
        check(veil_thread_start(report_cpu, (void *)&where, VEIL_CPU_ANY, &h) == VEIL_OK
              && veil_thread_join(h, VEIL_WAIT_FOREVER, 0) == VEIL_OK && where == (int64_t)last,
              "a new thread starts on that CPU");
        if (last != 1 && got > 2)
            check(veil_thread_start(report_cpu, 0, 1, &h) == VEIL_DENIED, "pinning to CPU 1, outside it, is refused");
    } else {
        check(s == VEIL_NOT_FOUND, "a CPU outside the user's set can't be required");
    }

    /* A requirement nothing meets leaves the placement as it was. */
    VeilPlacement before;
    before.size = sizeof before;
    veil_hw_placement(VEIL_HW_CPU, &before);
    request(VEIL_PLACEMENT_DEFAULT, VEIL_SPREAD_ALL);
    req.require.devices = 1ull << 63;
    check(place(&g) == VEIL_NOT_FOUND, "a requirement no CPU meets: VEIL_NOT_FOUND");
    if (!hybrid) {
        request(VEIL_PLACEMENT_DEFAULT, VEIL_SPREAD_ALL);
        req.require.power = VEIL_POWER_EFFICIENCY;
        check(place(&g) == VEIL_NOT_FOUND, "requiring efficiency cores where there are none: VEIL_NOT_FOUND");
    }
    VeilPlacement after;
    after.size = sizeof after;
    veil_hw_placement(VEIL_HW_CPU, &after);
    check(after.devices == before.devices && after.source == before.source, "and the placement is unchanged");

    /* Preferences, spread one. */
    request(VEIL_PLACEMENT_BALANCED, VEIL_SPREAD_ALL);
    req.prefer_count = 2;
    req.prefer[0].devices = 1ull << 63;        /* nothing: skipped */
    req.prefer[1].features = devs[0].features; /* every CPU has its own */
    check(place(&g) == VEIL_OK && (g.flags & VEIL_PLACE_PREFERENCE_SKIPPED), "a preference that leaves nothing is skipped");
    put_placement("balanced, preferences", &g);
    request(VEIL_PLACEMENT_BALANCED, VEIL_SPREAD_ONE);
    check(place(&g) == VEIL_OK && __builtin_popcountll(g.devices) == 1, "spread one: a single CPU");
    put_placement("spread one", &g);

    /* Bad requests. */
    request(VEIL_PLACEMENT_DEFAULT, VEIL_SPREAD_ALL);
    req.hw_class = 99;
    check(place(&g) == VEIL_INVALID_ARGUMENT, "an unknown class is refused");
    request(VEIL_PLACEMENT_DEFAULT, VEIL_SPREAD_ALL);
    req.hw_class = VEIL_HW_GPU;
    check(place(&g) == VEIL_NOT_IMPLEMENTED, "GPU placement isn't there yet");
    request(9, VEIL_SPREAD_ALL);
    check(place(&g) == VEIL_INVALID_ARGUMENT, "an unknown objective is refused");
    request(VEIL_PLACEMENT_DEFAULT, VEIL_SPREAD_ALL);
    req.prefer_count = VEIL_PREFER_MAX + 1;
    check(place(&g) == VEIL_INVALID_ARGUMENT, "too many preferences are refused");
    request(VEIL_PLACEMENT_DEFAULT, VEIL_SPREAD_ALL);
    req.size = 8;
    check(place(&g) == VEIL_TOO_SMALL, "a too-small request is refused");
    request(VEIL_PLACEMENT_DEFAULT, VEIL_SPREAD_ALL);
    check(veil_hw_place(&req, (VeilPlacement *)16) == VEIL_BAD_POINTER, "a bad pointer is refused");

    /* Back to efficiency, as it started. */
    request(VEIL_PLACEMENT_EFFICIENCY, VEIL_SPREAD_ALL);
    check(place(&g) == VEIL_OK && g.devices == p0.devices, "asking for efficiency again gives the first set back");

    put(failures ? "hw_place: FAILED\n" : "hw_place: all passed\n");
    return failures;
}

void veil_start(void) {
    veil_exit(run());
}
