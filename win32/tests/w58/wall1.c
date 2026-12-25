// Waits for all of several objects (WaitForMultipleObjects with bWaitAll)
// while other threads wait for single ones: the wait takes every object
// together, or none of them. Each object is a token that one thread at a time
// can hold, and its holders are counted: two at once means a wait was
// answered without having taken it. No C runtime and no SDK, so it builds
// anywhere with clang (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef unsigned short W;
typedef void *H;
#define IMP __declspec(dllimport)
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP H CreateEventW(void *, int, int, const W *);
IMP int SetEvent(H);
IMP int ResetEvent(H);
IMP H CreateSemaphoreW(void *, int, int, const W *);
IMP int ReleaseSemaphore(H, int, int *);
IMP H CreateMutexW(void *, int, const W *);
IMP int ReleaseMutex(H);
IMP H CreateWaitableTimerW(void *, int, const W *);
IMP int SetWaitableTimer(H, const long long *, int, void *, void *, int);
IMP H CreateThread(void *, U64, U32 (*)(void *), void *, U32, U32 *);
IMP U32 WaitForSingleObject(H, U32);
IMP U32 WaitForMultipleObjects(U32, const H *, int, U32);
IMP U32 GetLastError(void);
IMP U64 GetTickCount64(void);
IMP void Sleep(U32);
IMP int CloseHandle(H);
IMP void ExitProcess(U32);
void *memset(void *d, int c, U64 n) { unsigned char *p = d; while (n--) *p++ = c; return d; }

static void out(const char *s) { U32 n = 0, w; while (s[n]) n++; WriteFile(GetStdHandle((U32)-11), s, n, &w, 0); }
static void num(int v) {
    char b[12]; int i = 11; unsigned u = v < 0 ? -v : v;
    b[11] = 0;
    do b[--i] = '0' + u % 10; while (u /= 10);
    if (v < 0) b[--i] = '-';
    out(b + i);
}
static int bad;
static void check(const char *what, int ok, int got) {
    if (ok) return;
    bad++; out("FAILED: "), out(what), out(" ("), num(got), out(")\n");
}
#define ADD(x, n) __atomic_add_fetch(&(x), n, __ATOMIC_SEQ_CST)
#define GET(x) __atomic_load_n(&(x), __ATOMIC_SEQ_CST)
#define PUT(x, v) __atomic_store_n(&(x), v, __ATOMIC_SEQ_CST)

enum { TIMEOUT = 258, FAILED = -1, STUCK_MS = 15000, PHASE_MS = 5000 };
enum { EVENT, SEMAPHORE, MUTEX, TIMER, KINDS };
static const char *const NAMES[KINDS] = {"the event", "the semaphore", "the mutex", "the timer"};

static H token[KINDS];
static int holders[KINDS], twice[KINDS], refused[KINDS], singles[KINDS];
static int alls, stuck, stop;
// Manual-reset events that stay set, waited for with the tokens: the more
// there are, the longer a wait-all takes to look at everything.
enum { ALWAYS = 24 };
static H always[ALWAYS];

static void spin(int n) { while (n--) __asm__ volatile("pause"); }
/// The running thread's wait took token `k`: is it the only one?
static void took(int k) { if (ADD(holders[k], 1) != 1) ADD(twice[k], 1); }
static void give(int k) {
    static const long long now = -1;
    int ok = 1;
    ADD(holders[k], -1);
    switch (k) {
        case EVENT: ok = SetEvent(token[k]); break;
        case SEMAPHORE: ok = ReleaseSemaphore(token[k], 1, 0); break;
        // (Only its owner can.)
        case MUTEX: ok = ReleaseMutex(token[k]); break;
        case TIMER: ok = SetWaitableTimer(token[k], &now, 0, 0, 0, 0); break;
    }
    if (!ok) ADD(refused[k], 1);
}

/// Waits for one token at a time.
static U32 one(void *p) {
    int k = (int)(U64)p;
    while (!GET(stop)) {
        if (WaitForSingleObject(token[k], STUCK_MS)) { ADD(stuck, 1); break; }
        took(k), ADD(singles[k], 1);
        spin(20);
        give(k);
        spin(200);
    }
    return 0;
}
/// Waits for the tokens in the mask, in this order or the other, and the
/// events that are always set.
static U32 every(void *p) {
    int mask = (int)(U64)p & 0xFF, backwards = (int)(U64)p >> 8, n = 0;
    H all[KINDS + ALWAYS];
    for (int i = 0; i < KINDS; i++) {
        int k = backwards ? KINDS - 1 - i : i;
        if (mask >> k & 1) all[n++] = token[k];
    }
    for (int i = 0; i < ALWAYS; i++) all[n++] = always[i];
    while (!GET(stop)) {
        if (WaitForMultipleObjects(n, all, 1, STUCK_MS)) { ADD(stuck, 1); break; }
        for (int k = 0; k < KINDS; k++) if (mask >> k & 1) took(k);
        ADD(alls, 1);
        spin(20);
        for (int k = 0; k < KINDS; k++) if (mask >> k & 1) give(k);
        spin(200);
    }
    return 0;
}

/// Threads wait for all the tokens in `mask`, others for each one alone.
static void contend(const char *what, int mask) {
    H t[16]; int n = 0;
    out(what), out("\n");
    alls = stuck = stop = 0;
    for (int k = 0; k < KINDS; k++) holders[k] = twice[k] = refused[k] = singles[k] = 0;
    for (int i = 0; i < 4; i++) t[n++] = CreateThread(0, 0, every, (void *)(U64)(mask | (i & 1) << 8), 0, 0);
    for (int k = 0; k < KINDS; k++)
        for (int i = 0; i < 2 && mask >> k & 1; i++) t[n++] = CreateThread(0, 0, one, (void *)(U64)k, 0, 0);
    Sleep(PHASE_MS);
    PUT(stop, 1);
    // Every token comes back, so every wait ends: one that doesn't missed it.
    for (int i = 0; i < n; i++) {
        check("a thread ended", WaitForSingleObject(t[i], 2 * STUCK_MS) == 0, i);
        CloseHandle(t[i]);
    }
    out("  waits for all: "), num(alls), out("\n");
    check("no wait was left asleep", stuck == 0, stuck);
    check("waits for all were answered", alls > 0, alls);
    for (int k = 0; k < KINDS; k++) {
        if (!(mask >> k & 1)) continue;
        out("  "), out(NAMES[k]), out(" alone: "), num(singles[k]), out(", held twice: "), num(twice[k]), out("\n");
        check("held by one thread at a time", twice[k] == 0, twice[k]);
        check("given back by its holder", refused[k] == 0, refused[k]);
        check("waits for it alone were answered", singles[k] > 0, singles[k]);
        // It's there exactly once.
        check("still there", WaitForSingleObject(token[k], 1000) == 0, k);
        if (k != MUTEX) check("but only once", WaitForSingleObject(token[k], 20) == TIMEOUT, k);
        holders[k] = 1, give(k);
    }
}

/// Waits for all of an event that main sets and resets, and the semaphore.
static H flicker;
static int got;
static U32 flickering(void *p) {
    H all[2 + ALWAYS] = {flicker, token[SEMAPHORE]};
    for (int i = 0; i < ALWAYS; i++) all[2 + i] = always[i];
    while (!GET(stop)) {
        if (WaitForMultipleObjects(2 + ALWAYS, all, 1, 100)) continue;
        ADD(got, 1);
        ReleaseSemaphore(token[SEMAPHORE], 1, 0);
    }
    return 0;
}

void start(void) {
    token[EVENT] = CreateEventW(0, 0, 1, 0);
    token[SEMAPHORE] = CreateSemaphoreW(0, 1, 1, 0);
    token[MUTEX] = CreateMutexW(0, 0, 0);
    token[TIMER] = CreateWaitableTimerW(0, 0, 0);
    holders[TIMER] = 1, give(TIMER);
    for (int i = 0; i < ALWAYS; i++) always[i] = CreateEventW(0, 1, 1, 0);

    contend("an event and a semaphore", 1 << EVENT | 1 << SEMAPHORE);
    contend("and a mutex", 1 << EVENT | 1 << SEMAPHORE | 1 << MUTEX);
    contend("a timer and a semaphore", 1 << TIMER | 1 << SEMAPHORE);

    // A wait for all that finds one of them gone doesn't undo a ResetEvent
    // that came meanwhile.
    out("an event that's reset\n");
    {
        H t[4]; int sets = 0, back = 0;
        flicker = CreateEventW(0, 0, 0, 0);
        stop = 0;
        for (int i = 0; i < 2; i++) t[i] = CreateThread(0, 0, flickering, 0, 0, 0);
        for (int i = 2; i < 4; i++) t[i] = CreateThread(0, 0, one, (void *)SEMAPHORE, 0, 0);
        for (U64 end = GetTickCount64() + PHASE_MS; GetTickCount64() < end; sets++) {
            SetEvent(flicker);
            spin(sets % 300);
            ResetEvent(flicker);
            for (int i = 0; i < 3; i++) back += WaitForSingleObject(flicker, 0) == 0;
        }
        PUT(stop, 1);
        for (int i = 0; i < 4; i++) check("a thread ended", WaitForSingleObject(t[i], 2 * STUCK_MS) == 0, i), CloseHandle(t[i]);
        out("  set "), num(sets), out(" times, taken "), num(got), out("\n");
        check("it stayed reset", back == 0, back);
        check("no more taken than set", got <= sets, got);
    }

    // One that can't be satisfied leaves the others alone.
    out("one that isn't signalled\n");
    {
        H never = CreateEventW(0, 1, 0, 0);
        H all[] = {token[EVENT], token[SEMAPHORE], token[MUTEX], never};
        check("times out", WaitForMultipleObjects(4, all, 1, 50) == TIMEOUT, 0);
        check("the event is still set", WaitForSingleObject(token[EVENT], 0) == 0, 0);
        check("the semaphore has its count", WaitForSingleObject(token[SEMAPHORE], 0) == 0, 0);
        check("the mutex isn't owned", !ReleaseMutex(token[MUTEX]), 0);
        SetEvent(token[EVENT]), ReleaseSemaphore(token[SEMAPHORE], 1, 0);
    }

    // As on Windows, an object can't be named twice in a wait for all.
    out("the same one twice\n");
    {
        H both[] = {token[EVENT], token[EVENT]};
        U32 r = WaitForMultipleObjects(2, both, 1, 1000);
        check("refused", r == (U32)FAILED && GetLastError() == 87, r);
        check("and not taken", WaitForSingleObject(token[EVENT], 0) == 0, 0);
        SetEvent(token[EVENT]);
        check("any of them is fine", WaitForMultipleObjects(2, both, 0, 1000) == 0, 0);
        SetEvent(token[EVENT]);
    }
    out(bad ? "wall1: FAILED\n" : "wall1: all passed\n");
    ExitProcess(bad != 0);
}
