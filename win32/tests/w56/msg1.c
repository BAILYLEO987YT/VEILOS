// Messages between two programs, as Chromium finds the copy of itself that's
// already running: a message-only window looked up by its class and title,
// WM_COPYDATA to it, and what its procedure returns. No C runtime and no SDK,
// so it builds anywhere with clang (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef unsigned short W;
typedef void *H;
#define IMP __declspec(dllimport)
typedef struct { H hwnd; U32 msg; U64 wp; long long lp; U32 time; int x, y; U32 more; } MSG;
typedef struct { U64 what; U32 len; void *data; } COPY;
typedef struct { U32 style; long long (*proc)(H, U32, U64, long long); int a, b; H inst, icon, cursor, brush; const W *menu, *name; } CLASS;
typedef struct { H process, thread; U32 pid, tid; } PI;
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP H CreateEventW(void *, int, int, const W *);
IMP int SetEvent(H);
IMP int ResetEvent(H);
IMP U32 WaitForSingleObject(H, U32);
IMP void Sleep(U32);
IMP U32 GetTickCount(void);
IMP U32 GetLastError(void);
IMP void SetLastError(U32);
IMP void ExitProcess(U32);
IMP U32 GetCurrentProcessId(void);
IMP U32 GetCurrentThreadId(void);
IMP W *GetCommandLineW(void);
IMP U32 GetModuleFileNameW(H, W *, U32);
IMP int CreateProcessW(const W *, W *, void *, void *, int, U32, void *, const W *, void *, PI *);
IMP int GetExitCodeProcess(H, U32 *);
IMP W RegisterClassW(const CLASS *);
IMP H CreateWindowExW(U32, const W *, const W *, U32, int, int, int, int, H, H, H, void *);
IMP int DestroyWindow(H);
IMP int IsWindow(H);
IMP H FindWindowW(const W *, const W *);
IMP H FindWindowExW(H, H, const W *, const W *);
IMP U32 GetWindowThreadProcessId(H, U32 *);
IMP int SetWindowTextW(H, const W *);
IMP long long DefWindowProcW(H, U32, U64, long long);
IMP long long SendMessageW(H, U32, U64, long long);
IMP int SendNotifyMessageW(H, U32, U64, long long);
IMP long long SendMessageTimeoutW(H, U32, U64, long long, U32, U32, U64 *);
IMP int PostMessageW(H, U32, U64, long long);
IMP int GetMessageW(MSG *, H, U32, U32);
IMP int PeekMessageW(MSG *, H, U32, U32, U32);
IMP long long DispatchMessageW(const MSG *);
IMP int InSendMessage(void);
IMP int ReplyMessage(long long);

enum { COPYDATA = 0x4A, GETTEXT = 0x0D, QUIT = 0x12, USER = 0x400 };
#define ONLY_MESSAGES ((H)-3)
void *memset(void *d, int c, U64 n) { unsigned char *p = d; while (n--) *p++ = c; return d; }
static void out(const char *s) { U32 n = 0, w; while (s[n]) n++; WriteFile(GetStdHandle((U32)-11), s, n, &w, 0); }
static void num(U64 v) { char b[21]; int i = 20; b[20] = 0; do b[--i] = '0' + v % 10; while (v /= 10); out(b + i); }
static int bad;
static void check(const char *what, int ok, U64 got) {
    if (ok) return;
    bad++; out("FAILED: "), out(what), out(" ("), num(got), out(")\n");
}

// -----| the child: it has the windows |-----

static H posted;
static unsigned char seen[1 << 20];
static long long proc(H w, U32 m, U64 wp, long long lp) {
    switch (m) {
    case COPYDATA: {
        const COPY *c = (const COPY *)lp;
        U32 sum = 0;
        for (U32 i = 0; i < c->len; i++) seen[i] = ((unsigned char *)c->data)[i], sum += seen[i];
        return InSendMessage() ? (long long)(c->what * 1000000 + sum) : -1;
    }
    case USER: return (long long)wp * 2 + lp;
    case USER + 1: Sleep((U32)wp); return 7;
    // Answered before it's done.
    case USER + 2: ReplyMessage(5); Sleep((U32)wp); return 6;
    // Asks the sender something while the sender waits.
    case USER + 3: return SendMessageW((H)wp, USER + 4, 20, 0) + 1;
    case USER + 5: SetEvent(posted); return 0;
    case USER + 6: SetWindowTextW(w, L"another name"); return 0;
    case USER + 7: DestroyWindow(w); return 9;
    case USER + 8: ExitProcess(3);
    }
    return DefWindowProcW(w, m, wp, lp);
}
static H window(const W *class, const W *title) {
    CLASS c; memset(&c, 0, sizeof c);
    c.proc = proc, c.name = class;
    RegisterClassW(&c);
    return CreateWindowExW(0, class, title, 0, 0, 0, 0, 0, ONLY_MESSAGES, 0, 0, 0);
}
static void child(void) {
    posted = CreateEventW(0, 1, 0, L"msg1 posted");
    window(L"msg1 class", L"C:\\Some\\Profile"), window(L"msg1 class", L"second");
    SetEvent(CreateEventW(0, 1, 0, L"msg1 ready"));
    MSG m;
    while (GetMessageW(&m, 0, 0, 0) > 0) DispatchMessageW(&m);
    ExitProcess(0);
}

// -----| the parent: it finds them |-----

static long long mine(H w, U32 m, U64 wp, long long lp) { return m == USER + 4 ? (long long)wp + 1 : DefWindowProcW(w, m, wp, lp); }

void start(void) {
    for (const W *c = GetCommandLineW(); *c; c++) if (c[0] == '#') child();
    static W me[260], line[300]; static U64 si[13] = {104}; PI pi;
    GetModuleFileNameW(0, me, 260);
    { W *q = line; for (W *s = me; *s;) *q++ = *s++; *q++ = ' ', *q++ = '#', *q = 0; }
    H ready = CreateEventW(0, 1, 0, L"msg1 ready");
    posted = CreateEventW(0, 1, 0, L"msg1 posted");
    check("nobody yet", !FindWindowExW(ONLY_MESSAGES, 0, L"msg1 class", 0), 0);
    check("a child", CreateProcessW(me, line, 0, 0, 0, 0, 0, 0, si, &pi), GetLastError());
    check("it's ready", WaitForSingleObject(ready, 20000) == 0, 0);

    H w = FindWindowExW(ONLY_MESSAGES, 0, L"MSG1 Class", L"c:\\some\\profile");
    check("found by class and title", w != 0, 0);
    check("by FindWindow too", FindWindowW(L"msg1 class", L"C:\\Some\\Profile") == w, 0);
    check("not under another title", !FindWindowExW(ONLY_MESSAGES, 0, L"msg1 class", L"C:\\Other"), 0);
    H two = FindWindowExW(ONLY_MESSAGES, w, L"msg1 class", 0);
    check("the next one", two && two != w && !FindWindowExW(ONLY_MESSAGES, two, L"msg1 class", 0), 0);
    U32 pid = 0, tid = GetWindowThreadProcessId(w, &pid);
    check("whose it is", pid == pi.pid && tid == pi.tid && IsWindow(w), pid);

    static unsigned char data[1 << 20];
    U32 sum = 0;
    for (U32 i = 0; i < sizeof data; i++) data[i] = (unsigned char)(i * 7 + i / 300), sum += data[i];
    COPY c = {42, sizeof data, data};
    U64 r = 0;
    check("WM_COPYDATA", SendMessageTimeoutW(w, COPYDATA, 0, (long long)&c, 2, 20000, &r) && r == 42000000ull + sum, r);
    COPY none = {3, 0, 0};
    check("with nothing in it", SendMessageW(w, COPYDATA, 0, (long long)&none) == 3000000, 0);
    int right = 0;
    U32 t = GetTickCount();
    for (int i = 0; i < 1000; i++) right += SendMessageW(w, USER, i, 5) == i * 2 + 5;
    check("1000 messages", right == 1000, right);
    out("1000 messages sent and answered in "), num(GetTickCount() - t), out(" ms\n");

    // Too slow, then on time.
    t = GetTickCount();
    r = 99, SetLastError(0);
    long long ok = SendMessageTimeoutW(w, USER + 1, 1500, 0, 0, 200, &r);
    U32 e = GetLastError(), took = GetTickCount() - t;
    check("a time limit", !ok && e == 1460 && took >= 190 && took < 1200, e * 10000ull + took);
    check("the late answer goes nowhere", SendMessageW(w, USER, 1, 1) == 3, 0);
    MSG m;
    check("nor to the queue", !PeekMessageW(&m, 0, 0, 0, 1), m.msg);
    t = GetTickCount();
    check("an early answer", SendMessageW(w, USER + 2, 1000, 0) == 5 && GetTickCount() - t < 800, GetTickCount() - t);

    // Each waits for the other.
    CLASS mc; memset(&mc, 0, sizeof mc);
    mc.proc = mine, mc.name = L"msg1 mine", RegisterClassW(&mc);
    H here = CreateWindowExW(0, mc.name, L"", 0, 0, 0, 0, 0, ONLY_MESSAGES, 0, 0, 0);
    check("asked back while asking", SendMessageTimeoutW(w, USER + 3, (U64)here, 0, 0, 10000, &r) && r == 22, r);

    check("posted", PostMessageW(w, USER + 5, 0, 0) && WaitForSingleObject(posted, 5000) == 0, GetLastError());
    ResetEvent(posted);
    check("sent without waiting", SendNotifyMessageW(w, USER + 5, 0, 0) && WaitForSingleObject(posted, 5000) == 0, GetLastError());
    check("WM_COPYDATA can't be posted", !PostMessageW(w, COPYDATA, 0, (long long)&c), 0);

    SendMessageW(w, USER + 6, 0, 0);
    check("its new title", FindWindowExW(ONLY_MESSAGES, 0, 0, L"another name") == w, 0);
    check("a window that ends itself", SendMessageW(two, USER + 7, 0, 0) == 9 && !IsWindow(two), 0);
    check("is gone", SendMessageTimeoutW(two, USER, 0, 0, 0, 1000, &r) == 0 && GetLastError() == 1400, GetLastError());

    // The program ends instead of answering.
    t = GetTickCount();
    SetLastError(0);
    check("no answer from the dead", SendMessageW(w, USER + 8, 0, 0) == 0 && GetLastError() == 1400 && GetTickCount() - t < 5000, GetLastError());
    U32 code = 0;
    check("it ended", WaitForSingleObject(pi.process, 5000) == 0 && GetExitCodeProcess(pi.process, &code) && code == 3, code);
    check("with its windows", !IsWindow(w) && !FindWindowExW(ONLY_MESSAGES, 0, L"msg1 class", 0), 0);
    out(bad ? "msg1: FAILED\n" : "msg1: all passed\n");
    ExitProcess(bad != 0);
}
