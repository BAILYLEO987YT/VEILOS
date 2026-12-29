// How soon a new thread first runs while threads above it keep every CPU busy.
// VEILOS used to let it wait as long as any other that's outranked, 300 ms at a
// time. Its creator, waiting the same way, then often got the next turn first,
// and programs that count on a new thread being under way found it hadn't
// begun: Chromium, whose main thread swaps an import a few milliseconds after
// it starts its first thread, and once jumped to address 0 in that thread.
// It has its first turns soon now; after those it's outranked like the rest.
// (Windows doesn't promise this where no CPU is free, so it's a test of VEILOS.)
// No C runtime of its own and no SDK, so it builds anywhere with clang (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef void *H;
#define IMP __declspec(dllimport)
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP void Sleep(U32);
IMP int CloseHandle(H);
IMP H GetCurrentThread(void);
IMP int SetThreadPriority(H, int);
IMP U32 WaitForSingleObject(H, U32);
IMP H CreateThread(void *, U64, U32 (*)(void *), void *, U32, U32 *);
IMP int QueryPerformanceCounter(U64 *);
IMP int QueryPerformanceFrequency(U64 *);
IMP void GetSystemInfo(void *);

static int failed;
static U64 per_ms;
static volatile long stop;

static void out(const char *s) {
    U32 n = 0, done;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &done, 0);
}

static void number(U64 v) {
    char b[24];
    int i = 23;
    b[i] = 0;
    do b[--i] = (char)('0' + v % 10); while (v /= 10);
    out(b + i);
}

static void check(const char *what, int ok, const char *measured, U64 v, const char *unit) {
    out(ok ? "  ok    " : "  FAILED ");
    out(what);
    out(" (");
    out(measured);
    out(" ");
    number(v);
    out(unit);
    out(")\n");
    if (!ok) failed = 1;
}

static U64 now(void) {
    U64 t;
    QueryPerformanceCounter(&t);
    return t / per_ms;
}

// How far each spinner has counted: what it has had of a CPU.
static volatile U64 counts[61][8];

static U32 spin(void *p) {
    volatile U64 *count = p;
    while (!stop) ++*count;
    return 0;
}

static U32 note(void *p) {
    *(volatile U64 *)p = now();
    return 0;
}

void start(void) {
    U64 f;
    U32 info[12] = {0};
    QueryPerformanceFrequency(&f);
    per_ms = f / 1000;
    GetSystemInfo(info);
    U32 busy = info[8] + 2; // dwNumberOfProcessors, and some
    if (busy > 60) busy = 60;

    // This one is above them all, so what's measured isn't its own waiting.
    SetThreadPriority(GetCurrentThread(), 2);
    H spinners[60];
    for (U32 i = 0; i < busy; i++) {
        spinners[i] = CreateThread(0, 0, spin, (void *)counts[i], 0, 0);
        SetThreadPriority(spinners[i], 1);
    }
    Sleep(200);

    U64 worst = 0;
    for (int i = 0; i < 10; i++) {
        volatile U64 at = 0;
        U64 made = now();
        H t = CreateThread(0, 0, note, (void *)&at, 0, 0);
        WaitForSingleObject(t, 5000);
        CloseHandle(t);
        U64 took = at ? at - made : 5000;
        if (took > worst) worst = took;
        Sleep(20);
    }
    check("a new thread runs soon", worst < 150, "the slowest of 10 after", worst, " ms");

    // Its start is all it gets that way: then it has the turns of a thread
    // that's outranked, few beside one of those above it, but some.
    H normal = CreateThread(0, 0, spin, (void *)counts[60], 0, 0);
    Sleep(1000);
    U64 above = 0, its = counts[60][0];
    for (U32 i = 0; i < busy; i++) above -= counts[i][0];
    Sleep(2000);
    for (U32 i = 0; i < busy; i++) above += counts[i][0];
    its = counts[60][0] - its;
    U64 share = its * 100 / (above / busy + 1);
    check("after that it's outranked", its != 0 && share < 50, "beside one above it, it had", share, "%");

    stop = 1;
    for (U32 i = 0; i < busy; i++) WaitForSingleObject(spinners[i], 5000);
    WaitForSingleObject(normal, 5000);
    out(failed ? "begin1: FAILED\n" : "begin1: all passed\n");
    ExitProcess(failed);
}
