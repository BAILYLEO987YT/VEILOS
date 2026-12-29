// Whose turn it is while threads wait for each other.
// - A lock's holder gets the CPU although those waiting for the lock are above
//   it. They yield, and VEILOS used to pass the CPU round between them alone.
// - Condition variables: no wake is lost, and a wait that runs out says so.
// - A time-critical thread has its turns while another makes a file longer:
//   VEILOS writes zeros to all of it, and used to in one go.
// (How long things take is no promise of Windows', so it's a test of VEILOS.)
// No C runtime of its own and no SDK, so it builds anywhere with clang (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef void *H;
typedef unsigned short W;
#define IMP __declspec(dllimport)
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP U32 GetLastError(void);
IMP void Sleep(U32);
IMP H GetCurrentThread(void);
IMP int SetThreadPriority(H, int);
IMP U32 WaitForSingleObject(H, U32);
IMP H CreateThread(void *, U64, U32 (*)(void *), void *, U32, U32 *);
IMP int QueryPerformanceCounter(U64 *);
IMP int QueryPerformanceFrequency(U64 *);
IMP void GetSystemInfo(void *);
IMP void InitializeCriticalSection(void *);
IMP void EnterCriticalSection(void *);
IMP void LeaveCriticalSection(void *);
IMP int SleepConditionVariableCS(void **, void *, U32);
IMP void WakeConditionVariable(void **);
IMP void WakeAllConditionVariable(void **);
IMP H CreateFileW(const W *, U32, U32, void *, U32, U32, H);
IMP int SetFilePointerEx(H, U64, U64 *, U32);
IMP int SetEndOfFile(H);
IMP int CloseHandle(H);
IMP U32 GetTempPathW(U32, W *);

static int failed;
static U64 per_ms;
static U64 lock[5];

static void out(const char *s) {
    U32 n = 0, done;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &done, 0);
}

static void check(const char *what, int ok, U64 v, const char *unit) {
    char b[24];
    int i = 23;
    b[i] = 0;
    do b[--i] = (char)('0' + v % 10); while (v /= 10);
    out(ok ? "  ok    " : "  FAILED "), out(what), out(" ("), out(b + i), out(unit), out(")\n");
    if (!ok) failed = 1;
}

static U64 now(void) {
    U64 t;
    QueryPerformanceCounter(&t);
    return t / per_ms;
}

// -----| a lock's holder |-----

static void work(U64 rounds) {
    for (volatile U64 i = 0; i < rounds; i++) {}
}

static volatile long waiting;

static U32 wants(void *p) {
    __sync_fetch_and_add(&waiting, 1);
    EnterCriticalSection(lock);
    LeaveCriticalSection(lock);
    return 0;
}

static void holder(void) {
    U32 info[12] = {0};
    GetSystemInfo(info);
    U32 n = info[8] * 2 + 1; // enough to keep every CPU
    if (n > 60) n = 60;
    U64 rounds = 1 << 20, t, alone;
    for (;; rounds *= 2) { // what takes 100 ms or more
        t = now(), work(rounds), alone = now() - t;
        if (alone >= 100) break;
    }
    H threads[60];
    EnterCriticalSection(lock);
    for (U32 i = 0; i < n; i++) {
        threads[i] = CreateThread(0, 0, wants, 0, 0, 0);
        SetThreadPriority(threads[i], 1);
    }
    while (waiting < (long)n) Sleep(1);
    t = now(), work(rounds), t = now() - t;
    LeaveCriticalSection(lock);
    int all = 1;
    for (U32 i = 0; i < n; i++) all &= !WaitForSingleObject(threads[i], 10000), CloseHandle(threads[i]);
    check("each has the lock in the end", all, n, " threads");
    check("its holder isn't kept from its work", t < alone * 3, t * 100 / alone, "% of the time it takes alone");
}

// -----| condition variables |-----

#define ROUNDS 3000
static void *turned, *done;
static volatile int turn, lost, left;

// Two threads take turns, each waking the other.
static U32 player(void *p) {
    int me = (int)(U64)p;
    EnterCriticalSection(lock);
    for (int i = 0; i < ROUNDS && !lost; i++) {
        while (turn != me && !lost)
            if (!SleepConditionVariableCS(&turned, lock, 10000)) lost = 1;
        turn = !me;
        WakeConditionVariable(&turned);
    }
    LeaveCriticalSection(lock);
    return 0;
}

static volatile int go;

static U32 sleeper(void *p) {
    EnterCriticalSection(lock);
    left++;
    while (!go && !lost)
        if (!SleepConditionVariableCS(&turned, lock, 10000)) lost = 1;
    if (!--left) WakeAllConditionVariable(&done);
    LeaveCriticalSection(lock);
    return 0;
}

static void variables(void) {
    U64 t = now();
    H a = CreateThread(0, 0, player, (void *)0, 0, 0), b = CreateThread(0, 0, player, (void *)1, 0, 0);
    int ended = !WaitForSingleObject(a, 30000) && !WaitForSingleObject(b, 30000);
    check("two threads wake each other in turn", ended && !lost, now() - t, " ms for 3000 rounds");
    lost = 0;
    for (int i = 0; i < 12; i++) CloseHandle(CreateThread(0, 0, sleeper, 0, 0, 0));
    while (left < 12) Sleep(1);
    EnterCriticalSection(lock);
    go = 1;
    WakeAllConditionVariable(&turned);
    int ok = 1;
    while (left && ok) ok = SleepConditionVariableCS(&done, lock, 5000);
    LeaveCriticalSection(lock);
    check("all wake at once", ok && !lost, 12 - left, " of 12");
    void *never = 0;
    EnterCriticalSection(lock);
    t = now();
    ok = SleepConditionVariableCS(&never, lock, 50);
    U32 e = GetLastError();
    t = now() - t;
    LeaveCriticalSection(lock);
    check("a wait runs out", !ok && e == 1460 && t >= 45, t, " ms of 50");
}

// -----| a file grows |-----

static volatile int stop;
static volatile U64 longest;

static U32 ticks(void *p) {
    U64 last = now();
    while (!stop) {
        Sleep(1);
        U64 t = now();
        if (t - last > longest) longest = t - last;
        last = t;
    }
    return 0;
}

static void growing(void) {
    W path[300];
    U32 n = GetTempPathW(260, path);
    for (const W *s = L"turns1.tmp"; (path[n] = *s); s++) n++;
    H f = CreateFileW(path, 0xC0000000, 0, 0, 2, 0x04000100, 0); // deleted when closed
    H t = CreateThread(0, 0, ticks, 0, 0, 0);
    SetThreadPriority(t, 15);
    Sleep(100);
    longest = 0;
    U64 began = now(), size = 0;
    int ok = f != (H)-1 && SetFilePointerEx(f, 32 << 20, 0, 0) && SetEndOfFile(f) && SetFilePointerEx(f, 0, &size, 2);
    U64 took = now() - began;
    Sleep(5);
    stop = 1;
    WaitForSingleObject(t, 5000);
    check("a file made 32 MiB long", ok && size == 32 << 20, took, " ms");
    check("a time-critical thread goes on meanwhile", longest < 50, longest, " ms at the longest without a turn");
    CloseHandle(f);
}

void start(void) {
    U64 f;
    QueryPerformanceFrequency(&f);
    per_ms = f / 1000;
    InitializeCriticalSection(lock);
    holder();
    variables();
    growing();
    out(failed ? "turns1: FAILED\n" : "turns1: all passed\n");
    ExitProcess(failed);
}
