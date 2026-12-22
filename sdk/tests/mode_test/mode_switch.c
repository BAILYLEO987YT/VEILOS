/* mode_switch: step N9's test of the switch protocol (NATIVE_ABI_DESIGN.md
 * §10). Built twice from this file:
 *  - mode_answer.exe answers a switch (veil_mode_ready) soon after it is
 *    told of it;
 *  - mode_late.exe (-DLATE) never answers: the kernel applies the switch
 *    at the deadline anyway.
 * Its manifest grants perf.writeback in Performance Mode and sec.drop in
 * Security Mode. It reports its mode, takes a page writable and executable
 * where its mode allows that (Performance Mode), then waits for switches
 * (MODE APP pid SECURITY|PERFORMANCE in the terminal, or the system's
 * switch and the popup) and checks each: the events come in order, the
 * abilities in force are the new mode's profile, and after a switch to
 * Security Mode the page is no longer writable. That last check writes to
 * the page: the write faults and the app ends there, which is the pass
 * (the serial log shows the fault); it prints FAIL if the write worked.
 * Prints "ok:" or "FAIL:" per check. */
#include <veil.h>

#ifdef LATE
#define WHO "mode_late"
#else
#define WHO "mode_answer"
#endif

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

#ifndef LATE
static void put_i64(int64_t v) {
    if (v < 0) { put("-"); put_u64((uint64_t)-v); } else put_u64((uint64_t)v);
}
#endif

static int failures;

static void check(int ok, const char *what) {
    put(ok ? "ok: " : "FAIL: ");
    put(what);
    put("\n");
    if (!ok) failures++;
}

static const char *mode_name(uint32_t m) {
    return m == VEIL_MODE_PERFORMANCE ? "Performance" : m == VEIL_MODE_SECURITY ? "Security" : "none";
}

static void put_abilities(uint64_t a) {
    put(a & VEIL_ABILITY_PERF_WRITEBACK ? " perf.writeback" : "");
    put(a & VEIL_ABILITY_SEC_DROP ? " sec.drop" : "");
    put(a & VEIL_ABILITY_CREW ? " crew" : "");
}

/* The abilities its manifest gives in `mode`: crew always, and the mode's
 * own grant. */
static int profile_ok(uint64_t a, uint32_t mode) {
    int perf = mode == VEIL_MODE_PERFORMANCE;
    return (a & VEIL_ABILITY_CREW) != 0
        && ((a & VEIL_ABILITY_PERF_WRITEBACK) != 0) == perf
        && ((a & VEIL_ABILITY_SEC_DROP) != 0) == !perf;
}

#ifndef LATE
static void sleep_ms(uint64_t ms) {
    static uint32_t never;
    veil_wait(&never, 0, ms);
}
#endif

static int run(void) {
    VeilModeInfo info = {0};
    info.size = sizeof info;
    check(veil_mode_get(&info) == VEIL_OK, "veil_mode_get");
    put(WHO ": in "); put(mode_name(info.mode)); put(" Mode, the system in "); put(mode_name(info.system));
    put(info.how == VEIL_MODE_HELD ? " (held)" : " (follows)"); put("; abilities:"); put_abilities(info.abilities); put("\n");
    check(profile_ok(info.abilities, info.mode), "the abilities are its mode's profile");
    check(info.switching_to == VEIL_MODE_NONE, "no switch under way at the start");
    check(veil_mode_ready() == VEIL_NOT_FOUND, "veil_mode_ready with no switch says VEIL_NOT_FOUND");

    /* Writable code: only in Performance Mode. */
    uint8_t *page = 0;
    VeilStatus s = veil_mem_alloc(4096, VEIL_PROT_READ | VEIL_PROT_WRITE | VEIL_PROT_EXECUTE, (void **)&page);
    if (info.mode == VEIL_MODE_PERFORMANCE) {
        check(s == VEIL_OK, "a writable, executable page in Performance Mode");
        if (s == VEIL_OK) {
            page[0] = 0xC3; /* ret */
            ((void (*)(void))page)();
            check(1, "wrote code to it and ran it");
        }
    } else {
        check(s == VEIL_DENIED, "no writable, executable page in Security Mode (W^X)");
        page = 0;
    }
    put(WHO ": waiting for a switch (MODE APP pid SECURITY|PERFORMANCE)\n");

    uint64_t serial = 0;
    uint32_t to = VEIL_MODE_NONE;
    for (int changes = 0; changes < 4;) {
        VeilModeEvent e = {0};
        e.size = sizeof e;
        s = veil_mode_next_event(&e, 300000);
        if (s == VEIL_TIMEOUT) {
            put(WHO ": no switch in 5 minutes\n");
            break;
        }
        check(s == VEIL_OK, "veil_mode_next_event");
        if (s != VEIL_OK) break;
        if (e.kind == VEIL_MODE_CHANGING) {
            put(WHO ": switching "); put(mode_name(e.from)); put(" -> "); put(mode_name(e.to));
            put(", "); put_u64(e.deadline_ms); put(" ms to answer\n");
            serial = e.serial;
            to = e.to;
            info.size = sizeof info;
            check(veil_mode_get(&info) == VEIL_OK && info.switching_to == e.to && info.mode == e.from,
                  "during the switch: still in the old mode, switching_to the new one");
#ifndef LATE
            sleep_ms(50); /* getting ready */
            s = veil_mode_ready();
            put(WHO ": veil_mode_ready: "); put_i64(s); put("\n");
            check(s == VEIL_OK, "answered within the deadline");
#else
            put(WHO ": not answering\n");
#endif
        } else if (e.kind == VEIL_MODE_CHANGED) {
            changes++;
            put(WHO ": now in "); put(mode_name(e.to)); put(" Mode (");
            put(e.flags & VEIL_MODE_ANSWERED ? "answered" : e.flags & VEIL_MODE_FORCED ? "forced at the deadline" : "called off");
            put("); abilities:"); put_abilities(e.abilities); put("\n");
            check(e.serial == serial, "CHANGED has CHANGING's serial");
            if (e.to != to || to == VEIL_MODE_NONE) {
                /* Called off: the system came back before it was done. */
                check(e.flags & VEIL_MODE_CANCELLED, "a switch back is CANCELLED");
            }
#ifdef LATE
            check((e.flags & VEIL_MODE_FORCED) || (e.flags & VEIL_MODE_CANCELLED), "applied anyway, unanswered (FORCED)");
#else
            check((e.flags & VEIL_MODE_ANSWERED) || (e.flags & VEIL_MODE_CANCELLED), "applied at the answer (ANSWERED)");
#endif
            check(profile_ok(e.abilities, e.to), "the abilities are the new mode's profile");
            info.size = sizeof info;
            check(veil_mode_get(&info) == VEIL_OK && info.mode == e.to && info.switching_to == VEIL_MODE_NONE
                  && info.abilities == e.abilities, "veil_mode_get agrees");
            if (e.to == VEIL_MODE_SECURITY) {
                uint8_t *p = 0;
                check(veil_mem_alloc(4096, VEIL_PROT_READ | VEIL_PROT_WRITE | VEIL_PROT_EXECUTE, (void **)&p) == VEIL_DENIED,
                      "W^X again: no new writable, executable page");
                if (page) {
                    put(WHO ": writing to the page that was writable and executable (should fault and end the app)\n");
                    page[1] = 0xC3;
                    check(0, "the page is still writable after leaving Performance Mode");
                    break;
                }
            } else if (!page) {
                s = veil_mem_alloc(4096, VEIL_PROT_READ | VEIL_PROT_WRITE | VEIL_PROT_EXECUTE, (void **)&page);
                check(s == VEIL_OK, "in Performance Mode now: a writable, executable page");
                if (s != VEIL_OK) page = 0;
            }
        }
    }
    put(failures ? WHO ": FAILED\n" : WHO ": all passed\n");
    return failures;
}

void veil_start(void) {
    veil_exit(run());
}
