// GetThreadTimes and GetProcessTimes: a thread that spins has run for about as
// long as the clock says, one that sleeps for hardly any time, and a process
// for as long as its threads together, also once they, or it, have ended.
// (VEILOS used to say 0 for all of it.) "times1 spin" is another process,
// which spins for a while. No C runtime and no SDK (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef unsigned short W;
typedef void *H;
#define IMP __declspec(dllimport)
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP U32 GetLastError(void);
IMP int CloseHandle(H);
IMP W *GetCommandLineW(void);
IMP U32 GetModuleFileNameW(H, W *, U32);
IMP int CreateProcessW(const W *, W *, void *, void *, int, U32, void *, const W *, void *, void *);
IMP U32 WaitForSingleObject(H, U32);
IMP H CreateThread(void *, U64, U32 (*)(void *), void *, U32, U32 *);
IMP U32 ResumeThread(H);
IMP void Sleep(U32);
IMP int QueryPerformanceCounter(U64 *);
IMP int QueryPerformanceFrequency(U64 *);
IMP void GetSystemTimeAsFileTime(U64 *);
IMP int GetThreadTimes(H, U64 *, U64 *, U64 *, U64 *);
IMP int GetProcessTimes(H, U64 *, U64 *, U64 *, U64 *);
IMP U32 NtQueryInformationThread(H, U32, void *, U32, U32 *);
IMP U32 NtQueryInformationProcess(H, U32, void *, U32, U32 *);
#define THREAD ((H)-2)
#define SELF ((H)-1)

static int failed;
static U64 frequency;
void *memset(void *d, int c, U64 n) { char *p = d; while (n--) *p++ = (char)c; return d; }
static void out(const char *s) { U32 n = 0, w; while (s[n]) n++; WriteFile(GetStdHandle((U32)-11), s, n, &w, 0); }
static void number(U64 v) { char b[24]; int i = 23; b[i] = 0; do b[--i] = (char)('0' + v % 10); while (v /= 10); out(b + i); }
// `a` and `b`: what was compared, in microseconds for times.
static void check(const char *what, int ok, U64 a, U64 b) {
    out(ok ? "  ok     " : "  FAILED "); out(what); out(" ("); number(a); out(", "); number(b); out(")\n");
    if (!ok) failed = 1;
}

typedef struct { U64 created, exited, kernel, user; } Times;
// How long it has run, in microseconds.
static U64 ran(const Times *t) { return (t->kernel + t->user) / 10; }
static Times of_thread(H h) {
    Times t = {1, 1, 1, 1};
    if (!GetThreadTimes(h, &t.created, &t.exited, &t.kernel, &t.user)) check("GetThreadTimes", 0, GetLastError(), 0);
    return t;
}
static Times of_process(H h) {
    Times t = {1, 1, 1, 1};
    if (!GetProcessTimes(h, &t.created, &t.exited, &t.kernel, &t.user)) check("GetProcessTimes", 0, GetLastError(), 0);
    return t;
}
static U64 now(void) { U64 t; QueryPerformanceCounter(&t); return t * 1000000ull / frequency; }
static U64 date(void) { U64 t; GetSystemTimeAsFileTime(&t); return t; }

static volatile int stop;
static void spin_for(U64 us) { U64 t = now(); while (now() - t < us) ; }
static U32 spinner(void *p) { (void)p; while (!stop) {} return 0; }
static U32 sleeper(void *p) { (void)p; while (!stop) Sleep(50); return 0; }

void start(void) {
    QueryPerformanceFrequency(&frequency);
    const W *c = GetCommandLineW();
    if (*c == '"') do c++; while (*c && *c != '"');
    while (*c && *c != ' ') c++;
    while (*c == ' ') c++;
    if (*c == 's') spin_for(1000000), ExitProcess(0);

    // This thread, alone: against the clock.
    Times t0 = of_thread(THREAD), p0 = of_process(SELF);
    U64 at = now();
    spin_for(1000000);
    Times t1 = of_thread(THREAD);
    U64 took = now() - at, used = ran(&t1) - ran(&t0);
    check("spinning, it runs as long as the clock says", used <= took + 20000 && used >= took / 2, used, took);
    Times p1 = of_process(SELF);
    check("and its process as long", ran(&p1) - ran(&p0) >= used, ran(&p1) - ran(&p0), used);
    t0 = of_thread(THREAD), at = now();
    Sleep(1000);
    t1 = of_thread(THREAD), took = now() - at, used = ran(&t1) - ran(&t0);
    check("asleep, hardly at all", used < took / 10, used, took);

    // Two others, seen from here: how one shares a CPU with the rest is the
    // scheduler's business, so the spinner need only have had some of one.
    U64 before = date();
    H s = CreateThread(0, 0, spinner, 0, 0, 0), z = CreateThread(0, 0, sleeper, 0, 0, 0), w = CreateThread(0, 0, spinner, 0, 4, 0);
    at = now();
    U64 last = 0, last_p = 0, back = 0, under = 0;
    while (now() - at < 1500000) {
        Times a = of_thread(s), b = of_thread(z), p = of_process(SELF);
        back += ran(&a) < last || ran(&p) < last_p;
        under += ran(&p) + 1 < ran(&a) + ran(&b);
        last = ran(&a), last_p = ran(&p);
        Sleep(1);
    }
    took = now() - at;
    Times a = of_thread(s), b = of_thread(z);
    check("another that spins", ran(&a) > took / 4 && ran(&a) <= took + 20000, ran(&a), took);
    check("another that sleeps", ran(&b) < took / 10, ran(&b), took);
    check("neither thread nor process ever goes back", !back, back, 0);
    check("the process has always run as long as they have", !under, under, 0);
    Times n = of_thread(w);
    check("one that hasn't begun hasn't run", !n.kernel && !n.user && !n.exited, ran(&n), n.exited);
    // (The clock programs read moves a millisecond or more at a time.)
    check("created when it was", a.created + 200000 >= before && a.created <= date(), a.created, before);
    check("and not ended", !a.exited && !p1.exited, a.exited, p1.exited);
    check("the process before its threads", p1.created && p1.created <= t1.created && t1.created <= a.created, p1.created, t1.created);

    stop = 1;
    ResumeThread(w);
    WaitForSingleObject(s, 10000), WaitForSingleObject(z, 10000), WaitForSingleObject(w, 10000);
    Times e = of_thread(s);
    check("ended, it's still known how long it ran", ran(&e) >= ran(&a), ran(&e), ran(&a));
    check("and when it ended", e.created == a.created && e.exited > a.created && e.exited <= date() + 200000, e.exited, e.created);
    Sleep(200);
    Times f = of_thread(s), p = of_process(SELF);
    check("which stays so", f.user == e.user && f.exited == e.exited, ran(&f), ran(&e));
    b = of_thread(z), t1 = of_thread(THREAD);
    check("the process's time has theirs in it", ran(&p) + 1 >= ran(&f) + ran(&b), ran(&p), ran(&f) + ran(&b));

    // Another process, running and ended.
    static W self[300], line[] = L"times1 spin";
    static char si[104];
    U64 pi[3] = {0};
    GetModuleFileNameW(0, self, 300);
    *(U32 *)si = 104;
    before = date(), at = now();
    if (!CreateProcessW(self, line, 0, 0, 0, 0, 0, 0, si, pi)) check("another process", 0, GetLastError(), 0);
    H q = (H)pi[0], qt = (H)pi[1];
    check("another process ends", !WaitForSingleObject(q, 60000), 0, 0);
    took = now() - at;
    Times x = of_process(q), y = of_thread(qt);
    check("it ran for most of its second", ran(&x) >= 250000 && ran(&x) <= took + 20000, ran(&x), took);
    check("as its only thread did", ran(&x) >= ran(&y) && ran(&y) >= 250000, ran(&x), ran(&y));
    check("created and ended when it was", x.created + 200000 >= before && x.exited >= x.created + 5000000 && x.exited <= date() + 200000, x.exited - x.created, took);
    Sleep(200);
    Times later = of_process(q);
    check("which stays so", later.user == x.user && later.exited == x.exited, ran(&later), ran(&x));
    CloseHandle(q), CloseHandle(qt);

    // What it refuses.
    Times r = {0};
    U32 size = 0;
    check("NtQueryInformationThread", !NtQueryInformationThread(THREAD, 1, &r, 32, &size) && size == 32 && r.user, size, r.user);
    check("a buffer of the wrong size", NtQueryInformationProcess(SELF, 4, &r, 24, 0) == 0xC0000004 && NtQueryInformationThread(THREAD, 1, &r, 24, 0) == 0xC0000004, 0, 0);
    check("a process's times for a thread, and the other way round", !GetProcessTimes(THREAD, &r.created, &r.exited, &r.kernel, &r.user) && !GetThreadTimes(SELF, &r.created, &r.exited, &r.kernel, &r.user), GetLastError(), 6);
    check("no such handle", !GetThreadTimes((H)0x7770, &r.created, &r.exited, &r.kernel, &r.user) && GetLastError() == 6, GetLastError(), 6);
    out(failed ? "times1: FAILED\n" : "times1: all passed\n");
    ExitProcess(failed);
}
