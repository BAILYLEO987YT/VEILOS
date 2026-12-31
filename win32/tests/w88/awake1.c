// What a program can do to hold off the idle lock: SetThreadExecutionState,
// and a power request. The test rig has the screen lock after 12 seconds with
// nobody there, and checks in the log that it did only once "awake1: over" was
// written (tools/test_rig.py, awake1).
// No C runtime of its own and no SDK, so it builds anywhere with clang (build.sh).
typedef unsigned U32;
typedef unsigned short W;
typedef void *H;
#define IMP __declspec(dllimport)
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP void Sleep(U32);
IMP int CloseHandle(H);
IMP U32 GetLastError(void);
IMP U32 WaitForSingleObject(H, U32);
IMP H CreateThread(void *, unsigned long long, U32 (*)(void *), void *, U32, U32 *);
IMP U32 SetThreadExecutionState(U32);
IMP H PowerCreateRequest(const void *);
IMP int PowerSetRequest(H, U32);
IMP int PowerClearRequest(H, U32);

#define CONTINUOUS 0x80000000u
#define AWAY 0x40u
#define SHOW 2u
#define RUN 1u
#define IDLE 12000

static int failed;

static void out(const char *s) {
    U32 n = 0, w;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &w, 0);
}

static void check(int ok, const char *what) {
    if (ok) return;
    failed = 1;
    out("awake1: WRONG: ");
    out(what);
    out("\n");
}

// Holds the display and ends without letting go of it.
static U32 film(void *unused) {
    check(SetThreadExecutionState(CONTINUOUS | SHOW) == CONTINUOUS, "a new thread holds nothing");
    Sleep(IDLE + 5000);
    return 0;
}

void start(void) {
    struct { U32 version, flags; const W *why; void *room[2]; } reason = {0, 1, L"awake1's film", {0, 0}};

    check(SetThreadExecutionState(CONTINUOUS | SHOW | RUN) == CONTINUOUS, "it began with nothing");
    check(SetThreadExecutionState(CONTINUOUS | RUN) == (CONTINUOUS | SHOW | RUN), "it held both");
    check(SetThreadExecutionState(RUN) == (CONTINUOUS | RUN), "a touch says what's held");
    check(SetThreadExecutionState(CONTINUOUS) == (CONTINUOUS | RUN), "a touch changes nothing");
    check(SetThreadExecutionState(CONTINUOUS) == CONTINUOUS, "it let go");
    check(SetThreadExecutionState(AWAY) == 0, "away mode needs ES_CONTINUOUS");
    check(SetThreadExecutionState(0x100) == 0, "an unknown bit is refused");

    check(PowerCreateRequest(0) == (H)-1 && GetLastError() == 87, "a request needs a context");
    H r = PowerCreateRequest(&reason);
    check(r != (H)-1, "a request is made");
    check(!PowerClearRequest(r, 0), "what isn't set can't be cleared");
    check(!PowerSetRequest(r, 4), "there are four kinds");
    check(!PowerSetRequest((H)0x7FF0, 0), "a handle that isn't one");

    out("awake1: a thread's film\n");
    H t = CreateThread(0, 0, film, 0, 0, 0);
    WaitForSingleObject(t, 60000);
    out("awake1: a request's film\n");
    // Set twice and cleared once: still held.
    check(PowerSetRequest(r, 0) && PowerSetRequest(r, 0) && PowerClearRequest(r, 0), "set twice, cleared once");
    Sleep(IDLE + 5000);
    // Closing its handle lets go. Something that only keeps the PC from
    // sleeping doesn't hold off the lock.
    H s = PowerCreateRequest(&reason);
    check(PowerSetRequest(s, 1), "the system's kind");
    out("awake1: over\n");
    CloseHandle(r);
    Sleep(IDLE + 5000);
    out(failed ? "awake1: FAILED\n" : "awake1: all passed\n");
    ExitProcess(failed);
}
