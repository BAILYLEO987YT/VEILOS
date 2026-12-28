// Registered waits: UnregisterWaitEx waits for a callback that's running, if
// asked to, and for nothing else. VEILOS used to wait for the wait's thread to
// end too, which on a busy machine took up to a second: Chrome's main thread
// calls this for every process it starts, and by the time it came back the
// graphics process had ended, so its "I can't draw" was never read and it was
// started again, up to 74 times.
// The same on Windows, where it can be run as well.
// No C runtime of its own and no SDK, so it builds anywhere with clang (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef void *H;
#define IMP __declspec(dllimport)
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP U32 GetLastError(void);
IMP void SetLastError(U32);
IMP void Sleep(U32);
IMP U64 GetTickCount64(void);
IMP U32 GetCurrentThreadId(void);
IMP H CreateEventW(void *, int, int, const void *);
IMP int SetEvent(H);
IMP int CloseHandle(H);
IMP U32 WaitForSingleObject(H, U32);
IMP int RegisterWaitForSingleObject(H *, H, void (*)(void *, unsigned char), void *, U32, U32);
IMP int UnregisterWaitEx(H, H);
IMP int UnregisterWait(H);

#define INFINITE 0xFFFFFFFFu
#define ALL_DONE ((H)(long long)-1)
#define ONCE 8
#define IN_WAIT_THREAD 4
#define PENDING 997

static int failed;
static U32 main_thread;

// Every thread but the first is slow to end.
static void __stdcall at_thread(void *module, U32 why, void *reserved) {
    (void)module, (void)reserved;
    if (why == 3 && main_thread && GetCurrentThreadId() != main_thread) Sleep(700);
}
#pragma section(".CRT$XLB", read)
#pragma section(".tls", read, write)
__declspec(allocate(".CRT$XLB")) void(__stdcall *const callbacks[])(void *, U32, void *) = {at_thread, 0};
__declspec(allocate(".tls")) char tls_data[8] = {1};
U32 _tls_index;
struct {
    const void *start, *end;
    U32 *index;
    const void *callbacks;
    U32 zeros, flags;
} const _tls_used = {tls_data, tls_data + 8, &_tls_index, callbacks, 0, 0};

static void out(const char *s) {
    U32 n = 0, done;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &done, 0);
}

static void check(const char *what, int ok) {
    out(ok ? "  ok    " : "  FAILED ");
    out(what);
    out("\n");
    if (!ok) failed = 1;
}

static volatile long begun, ended, timed_out;
static volatile U32 takes;

static void on_wait(void *p, unsigned char timeout) {
    (void)p;
    __atomic_add_fetch(&begun, 1, __ATOMIC_SEQ_CST);
    if (timeout) timed_out = 1;
    if (takes) Sleep(takes);
    __atomic_add_fetch(&ended, 1, __ATOMIC_SEQ_CST);
}

static void reset(U32 callback_takes) {
    begun = ended = timed_out = 0;
    takes = callback_takes;
}

static int begins(void) {
    for (int i = 0; i < 1000 && !begun; i++) Sleep(5);
    return begun;
}

static H from_inside;
static volatile int inside_answer = -1;
static volatile U32 inside_error;
static void on_inside(void *event, unsigned char timeout) {
    (void)timeout;
    while (!from_inside) Sleep(1);
    SetLastError(0);
    inside_answer = UnregisterWaitEx(from_inside, event);
    inside_error = GetLastError();
    Sleep(200);
    ended = 1;
}

void start(void) {
    main_thread = GetCurrentThreadId();
    H wait, object = CreateEventW(0, 1, 0, 0), done = CreateEventW(0, 0, 0, 0);
    U64 t;
    int r;

    // As Chromium's ObjectWatcher does it.
    reset(0);
    check("a wait is registered", RegisterWaitForSingleObject(&wait, object, on_wait, 0, INFINITE, IN_WAIT_THREAD | ONCE));
    Sleep(200);
    t = GetTickCount64();
    r = UnregisterWaitEx(wait, done);
    int set = WaitForSingleObject(done, 5000) == 0;
    t = GetTickCount64() - t;
    check("unregistered with an event, which is set", r && set);
    check("  without waiting for the thread to end", t < 400);
    SetEvent(object);
    Sleep(100);
    check("  and it isn't called after", begun == 0);
    CloseHandle(object);

    object = CreateEventW(0, 0, 0, 0);
    RegisterWaitForSingleObject(&wait, object, on_wait, 0, INFINITE, 0);
    Sleep(200);
    t = GetTickCount64();
    r = UnregisterWaitEx(wait, ALL_DONE);
    t = GetTickCount64() - t;
    check("unregistered with INVALID_HANDLE_VALUE, as quickly", r && t < 400);

    // A callback that's running.
    reset(500);
    RegisterWaitForSingleObject(&wait, object, on_wait, 0, INFINITE, ONCE);
    SetEvent(object);
    begins();
    t = GetTickCount64();
    r = UnregisterWaitEx(wait, done);
    U32 e = GetLastError();
    t = GetTickCount64() - t;
    check("with a callback running: pending, and at once", !r && e == PENDING && t < 300 && !ended);
    check("  the event is set once it's done", WaitForSingleObject(done, 5000) == 0 && ended == 1);

    reset(500);
    RegisterWaitForSingleObject(&wait, object, on_wait, 0, INFINITE, ONCE);
    SetEvent(object);
    begins();
    check("  INVALID_HANDLE_VALUE waits for it", UnregisterWaitEx(wait, ALL_DONE) && ended == 1);

    reset(300);
    RegisterWaitForSingleObject(&wait, object, on_wait, 0, INFINITE, ONCE);
    SetEvent(object);
    begins();
    r = UnregisterWait(wait);
    e = GetLastError();
    check("  UnregisterWait says it's pending", !r && e == PENDING);
    for (int i = 0; i < 1000 && !ended; i++) Sleep(5);

    ended = 0;
    RegisterWaitForSingleObject(&wait, object, on_inside, done, INFINITE, ONCE);
    SetEvent(object);
    from_inside = wait;
    r = WaitForSingleObject(done, 5000) == 0;
    check("a callback unregisters its own: pending, and the event after it", r && ended == 1 && inside_answer == 0 && inside_error == PENDING);

    // After a callback that was the only one.
    reset(0);
    RegisterWaitForSingleObject(&wait, object, on_wait, 0, INFINITE, ONCE);
    SetEvent(object);
    begins();
    Sleep(100);
    check("after its one callback", UnregisterWaitEx(wait, ALL_DONE) && ended == 1);

    // Over and over, and with a time limit.
    reset(0);
    RegisterWaitForSingleObject(&wait, object, on_wait, 0, 20, 0);
    // (Its thread may first have to wait for a slow one to end.)
    for (int i = 0; i < 1000 && begun < 3; i++) Sleep(5);
    r = UnregisterWaitEx(wait, ALL_DONE);
    long n = begun;
    Sleep(100);
    check("a time limit calls it over and over, until it's unregistered", r && timed_out && n > 2 && begun == n);

    // Signalled as it's unregistered: called or not, but never after.
    int late = 0, bad = 0;
    for (int i = 0; i < 200; i++) {
        reset(0);
        if (!RegisterWaitForSingleObject(&wait, object, on_wait, 0, INFINITE, ONCE)) bad = 1;
        if (i % 3) SetEvent(object);
        if (i % 4 == 0) Sleep(1);
        if (!UnregisterWaitEx(wait, ALL_DONE)) bad = 1;
        n = begun;
        if (ended != n) late = 1;
        Sleep(0);
        if (begun != n) late = 1;
        WaitForSingleObject(object, 0);
    }
    check("200 unregistered as they're signalled", !bad);
    check("  and none is called after", !late);

    // The object's handle is the program's to close, at once.
    reset(0);
    r = 1;
    for (int i = 0; i < 50; i++) {
        H o = CreateEventW(0, 0, 0, 0);
        r &= RegisterWaitForSingleObject(&wait, o, on_wait, 0, INFINITE, ONCE);
        r &= UnregisterWaitEx(wait, done) && WaitForSingleObject(done, 5000) == 0;
        CloseHandle(o);
    }
    check("the object is closed right after", r && begun == 0);

    out(failed ? "wait1: FAILED\n" : "wait1: all passed\n");
    ExitProcess(failed);
}
