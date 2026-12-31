// Thread and process priorities as Windows has them (BROWSER_DESIGN.md, B5):
// a browser's sound comes from threads that must run within a few
// milliseconds of being woken, whatever else the CPUs do.
// prio1: what the calls say and give back, that ending a thread ends that
// one only, that a time-critical thread is woken promptly on busy CPUs (and
// a normal one isn't starved by it). No C runtime and no SDK (build.sh).
typedef unsigned long long U64;
typedef long long I64;
typedef unsigned int U32;
typedef unsigned short W;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)

IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP H CreateEventW(void *, int, int, const W *);
IMP int SetEvent(H);
IMP U32 WaitForSingleObject(H, U32);
IMP H CreateThread(void *, U64, U32 (*)(void *), void *, U32, U32 *);
IMP int TerminateThread(H, U32);
IMP int GetExitCodeThread(H, U32 *);
IMP H GetCurrentThread(void);
IMP U32 GetCurrentProcessorNumber(void);
IMP H GetCurrentProcess(void);
IMP int SetThreadPriority(H, int);
IMP int GetThreadPriority(H);
IMP int SetPriorityClass(H, U32);
IMP U32 GetPriorityClass(H);
IMP int SetThreadInformation(H, int, void *, U32);
IMP int SetProcessInformation(H, int, void *, U32);
IMP int QueryPerformanceCounter(I64 *);
IMP int QueryPerformanceFrequency(I64 *);
IMP void Sleep(U32);
IMP U32 GetLastError(void);
IMP void ExitProcess(U32);
IMP H AvSetMmThreadCharacteristicsW(const W *, U32 *);
IMP int AvSetMmThreadPriority(H, int);
IMP int AvRevertMmThreadCharacteristics(H);

static int failed;
int _fltused;
void *memset(void *d, int c, U64 n) { U8 *p = d; while (n--) *p++ = c; return d; }

static void out(const char *s) {
    U32 n = 0, w;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &w, 0);
}
static void hex(U64 v) {
    char b[17]; int i = 16; b[16] = 0;
    do { b[--i] = "0123456789abcdef"[v & 15]; v >>= 4; } while (v);
    out(b + i);
}
static void num(U64 v) {
    char b[21]; int i = 20; b[20] = 0;
    do { b[--i] = '0' + v % 10; v /= 10; } while (v);
    out(b + i);
}
static void check(const char *what, int ok, U64 got) {
    if (ok) return;
    failed++;
    out("FAIL "); out(what); out(" (got 0x"); hex(got); out(")\n");
}

static U64 now(void) {
    static I64 f; I64 t;
    if (!f) QueryPerformanceFrequency(&f);
    QueryPerformanceCounter(&t);
    return (U64)t * 1000000 / f;
}

// -----| threads that do nothing but run |-----

#define MANY 24
static volatile int stop;
// (A cache line each: neighbours would slow each other down on two CPUs.)
static volatile struct { U64 n; U64 pad[15]; } counts[MANY];
static volatile U32 ran_on[MANY];
static U32 spin(void *p) {
    volatile U64 *c = &counts[(U64)p].n;
    while (!stop) if (!(++*c & 0xFFFF)) ran_on[(U64)p] = GetCurrentProcessorNumber();
    return 7;
}

// -----| one that's woken every 10 ms, and says how late |-----

static H wake;
// When each was asked, so that one that comes late, or not until the next, is
// known by its own time.
static volatile U64 asked[101], worst, total, rounds;
static volatile U32 sent, merged;
static volatile int level, done;
static U32 woken(void *p) {
    (void)p;
    SetThreadPriority(GetCurrentThread(), level);
    for (;;) {
        WaitForSingleObject(wake, ~0u);
        if (done) return 0;
        U64 t = now();
        U32 upto = sent;
        if (upto > rounds + 1) merged++;
        for (; rounds < upto; rounds++) {
            U64 late = t - asked[rounds];
            if (late > worst) worst = late;
            total += late;
        }
    }
}
static U32 waker(void *p) {
    (void)p;
    // It has to be on time itself.
    SetThreadPriority(GetCurrentThread(), 15);
    for (int i = 0; i < 100; i++) {
        Sleep(10);
        asked[i] = now();
        sent = i + 1;
        SetEvent(wake);
    }
    Sleep(200);
    done = 1;
    SetEvent(wake);
    return 0;
}
static void late(const char *what, int priority) {
    level = priority; done = 0; worst = total = rounds = 0; sent = merged = 0;
    H a = CreateThread(0, 0, woken, 0, 0, 0);
    H b = CreateThread(0, 0, waker, 0, 0, 0);
    WaitForSingleObject(b, ~0u);
    WaitForSingleObject(a, ~0u);
    out(what); out(": asked "); num(rounds); out(" times, late by "); num(rounds ? total / rounds : 0); out(" us, at worst "); num(worst); out(", "); num(merged); out(" times not until a later one\n");
}

void start(void) {
    H me = GetCurrentThread(), process = GetCurrentProcess();
    H threads[MANY];
    U32 code;

    // Ending every other one of a crowd leaves the rest running.
    for (U64 i = 0; i < MANY; i++) threads[i] = CreateThread(0, 0, spin, (void *)i, 0, 0);
    Sleep(500);
    TerminateThread(threads[5], 99);
    TerminateThread(threads[10], 99);
    Sleep(500);
    for (int i = 0; i < MANY; i++) {
        code = 0;
        GetExitCodeThread(threads[i], &code);
        check("ending two threads ends those two", code == (i == 5 || i == 10 ? 99 : 259), (U64)i << 32 | code);
    }
    out("ending threads: done\n");

    // Equals get equal turns: any of them a share of its CPU's time.
    static U64 before[MANY];
    for (int i = 0; i < MANY; i++) before[i] = counts[i].n;
    Sleep(2000);
    U64 least = ~0ull, most = 0;
    for (int i = 0; i < MANY; i++) {
        if (i == 5 || i == 10) continue;
        U64 ran = counts[i].n - before[i];
        if (ran < least) least = ran;
        if (ran > most) most = ran;
    }
    check("equal threads get like turns", least * 3 > most, most ? least * 100 / most : 0);
    out("equal threads: the least ran "); num(most ? least * 100 / most : 0); out("% of the most\n");

    U64 cpus = 0;
    for (int i = 0; i < MANY; i++) cpus |= 1ull << (ran_on[i] & 63);
    check("GetCurrentProcessorNumber tells CPUs apart", cpus & (cpus - 1), cpus);

    // Every third of them began on one CPU, whatever the number of CPUs is
    // here (4: programs run on three). The others stopping, those left over
    // have a CPU each and run on at full speed.
    static U64 alone[MANY];
    for (int i = 0; i < MANY; i++) if (i % 3) TerminateThread(threads[i], 0);
    for (int i = 3; i < MANY; i++) if (i % 3 == 0 && i > 6) TerminateThread(threads[i], 0);
    Sleep(300);
    for (int i = 0; i < 9; i += 3) alone[i] = counts[i].n;
    U64 t0 = now();
    Sleep(1000);
    U64 took = now() - t0;
    for (int i = 0; i < 9; i += 3) alone[i] = (counts[i].n - alone[i]) * 1000 / took;
    TerminateThread(threads[3], 0); TerminateThread(threads[6], 0);
    Sleep(100);
    U64 one = counts[0].n; t0 = now();
    Sleep(1000);
    one = (counts[0].n - one) * 1000 / (now() - t0);
    out("three left on idle CPUs ran at");
    for (int i = 0; i < 9; i += 3) { out(" "); num(alone[i] * 100 / one); out("%"); }
    out(" of one's speed\n");
    for (int i = 0; i < 9; i += 3) check("a waiting thread goes to an idle CPU", alone[i] * 100 / one > 60, alone[i] * 100 / one);
    for (U64 i = 1; i < MANY; i++) {
        WaitForSingleObject(threads[i], 20000);
        threads[i] = CreateThread(0, 0, spin, (void *)i, 0, 0);
    }
    Sleep(300);

    wake = CreateEventW(0, 0, 0, 0);
    // Every CPU is busy. The normal thread's figures are only told.
    late("a normal thread", 0);
    late("a time-critical one", 15);
    check("a time-critical thread is woken each time", rounds == 100, rounds);
    check("... and soon", total / 100 < 3000, total / 100);

    // Below-normal threads still get a turn beside busy normal ones.
    U64 was = counts[3].n;
    SetThreadPriority(threads[3], -2);
    Sleep(1500);
    check("a low one gets a turn", counts[3].n > was, 0);
    stop = 1;
    for (int i = 0; i < MANY; i++) check("they end", WaitForSingleObject(threads[i], 20000) == 0, i);
    out("busy CPUs: done\n");

    // What the calls say.
    check("normal to start with", GetThreadPriority(me) == 0, GetThreadPriority(me));
    static const int LEVELS[] = {-15, -2, -1, 1, 2, 15, 0};
    for (int i = 0; i < 7; i++) {
        check("set a priority", SetThreadPriority(me, LEVELS[i]), GetLastError());
        check("... and read it", GetThreadPriority(me) == LEVELS[i], GetThreadPriority(me));
    }
    check("not every number is one", !SetThreadPriority(me, 7) && GetLastError() == 87, GetLastError());
    check("nothing's priority", !SetThreadPriority((H)0x7770, 1) && GetLastError() == 6, GetLastError());
    check("... is an error", GetThreadPriority((H)0x7770) == 0x7fffffff, GetThreadPriority((H)0x7770));
    check("the normal class", GetPriorityClass(process) == 0x20, GetPriorityClass(process));
    static const U32 CLASSES[] = {0x40, 0x4000, 0x8000, 0x80, 0x20};
    for (int i = 0; i < 5; i++) {
        check("set a class", SetPriorityClass(process, CLASSES[i]), GetLastError());
        check("... and read it", GetPriorityClass(process) == CLASSES[i], GetPriorityClass(process));
        check("a thread's own is as it was", GetThreadPriority(me) == 0, GetThreadPriority(me));
    }
    check("not every number is a class", !SetPriorityClass(process, 3) && GetLastError() == 87, GetLastError());
    // Power throttling ("EcoQoS"): a version, which bits it's about, and
    // those that are on.
    U32 eco[3] = {1, 1, 1}, own[3] = {1, 1, 0}, none[3] = {1, 0, 0}, odd[3] = {1, 0, 1}, old[3] = {0, 1, 1};
    check("a thread that may run slowly", SetThreadInformation(me, 3, eco, 12), GetLastError());
    check("... that may not", SetThreadInformation(me, 3, own, 12), GetLastError());
    check("... that doesn't say", SetThreadInformation(me, 3, none, 12), GetLastError());
    check("on, but not about it", !SetThreadInformation(me, 3, odd, 12) && GetLastError() == 87, GetLastError());
    check("no such version", !SetThreadInformation(me, 3, old, 12) && GetLastError() == 87, GetLastError());
    check("a process that may run slowly", SetProcessInformation(process, 4, eco, 12), GetLastError());
    check("... that doesn't say", SetProcessInformation(process, 4, none, 12), GetLastError());
    check("... priorities are as they were", GetThreadPriority(me) == 0 && GetPriorityClass(process) == 0x20, GetPriorityClass(process));
    U32 task = 0;
    H av = AvSetMmThreadCharacteristicsW(L"Pro Audio", &task);
    check("Pro Audio", av && task, GetLastError());
    check("... high", AvSetMmThreadPriority(av, 1), GetLastError());
    check("... and back", AvRevertMmThreadCharacteristics(av), GetLastError());
    check("no such task", !AvSetMmThreadCharacteristicsW(L"Nonsense", &task) && GetLastError() == 1550, GetLastError());
    out("the calls: done\n");

    out(failed ? "prio1: FAILED\n" : "prio1: all passed\n");
    ExitProcess(failed != 0);
}
