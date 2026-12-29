// What a program of low integrity may do on the user's desktop (BROWSER_DESIGN.md,
// B6): have windows of its own, look where others are, and play sound, as on Windows. Not
// change others' windows, close them, or see what's typed into them. Chrome's GPU process
// is one, and draws in Chrome's window. The rig presses K (tools/test_rig.py).
// No C runtime and no SDK (build.sh).
typedef unsigned long long U64;
typedef long long I64;
typedef unsigned int U32;
typedef unsigned short W;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)
#define ME ((H)-1)

IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP void Sleep(U32);
IMP U64 GetTickCount64(void);
IMP U32 GetLastError(void);
IMP W *GetCommandLineW(void);
IMP U32 GetModuleFileNameW(H, W *, U32);
IMP U32 WaitForSingleObject(H, U32);
IMP int GetExitCodeProcess(H, U32 *);
IMP int TerminateProcess(H, U32);
IMP int OpenProcessToken(H, U32, H *);
IMP int DuplicateTokenEx(H, U32, void *, U32, U32, H *);
IMP int SetTokenInformation(H, U32, const void *, U32);
IMP int CreateProcessAsUserW(H, const W *, W *, void *, void *, int, U32, void *, const W *, void *, void *);
IMP U32 GetWindowThreadProcessId(H, U32 *);
IMP H CreateWindowExW(U32, const W *, const W *, U32, int, int, int, int, H, H, H, void *);
IMP int DestroyWindow(H);
IMP int ShowWindow(H, int);
IMP int SetForegroundWindow(H);
IMP H GetForegroundWindow(void);
IMP int IsWindowVisible(H);
IMP int GetWindowRect(H, int *);
IMP int SetWindowPos(H, H, int, int, int, int, U32);
IMP int SetWindowTextW(H, const W *);
IMP int GetWindowTextW(H, W *, int);
IMP int PostMessageW(H, U32, U64, I64);
IMP int PeekMessageW(void *, H, U32, U32, U32);
IMP I64 DispatchMessageW(const void *);
IMP short GetAsyncKeyState(int);
IMP int GetSystemMetrics(int);
IMP int OpenClipboard(H);
IMP int EmptyClipboard(void);
IMP int CloseClipboard(void);
IMP H CreateJobObjectW(void *, const W *);
IMP int SetInformationJobObject(H, U32, const void *, U32);
IMP int AssignProcessToJobObject(H, H);

static int failed;
static const char *who = "the user's";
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
static void check_(const char *what, int ok, U64 got) {
    if (ok) return;
    failed++;
    out("FAIL "); out(who); out(": "); out(what); out(" (got 0x"); hex(got); out(")\n");
}
#define check(what, ok, got) do { int ok_ = !!(ok); check_(what, ok_, (U64)(got)); } while (0)

#define TITLE L"desk1: the user's"
static void pump(void) { U64 m[6]; while (PeekMessageW(m, 0, 0, 0, 1)) DispatchMessageW(m); }

// Is K seen going down, within five seconds? (The rig keeps pressing it.)
static int sees_key(void) {
    for (U64 end = GetTickCount64() + 5000; GetTickCount64() < end; Sleep(5)) if (GetAsyncKeyState('K') < 0) return 1;
    return 0;
}

// The system calls themselves: user32 looks first, a sandbox needn't.
static U32 raw(U32 id, U64 a, U64 b, U64 c) {
    register U64 r10 __asm__("r10") = a;
    register U64 r8 __asm__("r8") = c;
    U64 r = 0x02000000 + id;
    __asm__ volatile("sub $0x60, %%rsp\n syscall\n add $0x60, %%rsp" : "+a"(r), "+r"(r10), "+r"(r8), "+d"(b) : : "rcx", "r9", "r11", "memory", "cc");
    return (U32)r;
}
#define DENIED 0xC0000022
static int left_alone(H theirs) {
    static const int place[4] = {7, 7, 70, 70};
    int alone = raw(40, (U64)theirs, (U64)place, 3) == DENIED;
    for (int how = 0; how < 10; how++) alone &= raw(38, (U64)theirs, how, 0) == DENIED;
    return alone;
}

// Is there a sound device? (VEIL_SOUND, op 4.)
static U32 sound(U32 device[2]) { return raw(88, 4, (U64)device, 0); }

static void child(W kind, H theirs) {
    U32 device[2] = {0};
    int r[4] = {0}, before[4] = {0};
    if (kind == 'u') { // Untrusted, as renderers are: nothing of the desktop.
        who = "untrusted";
        check("no other window", !GetWindowRect(theirs, r), 0);
        check("no window", !CreateWindowExW(0, L"STATIC", L"u", 0, 0, 0, 50, 50, 0, 0, 0, 0), 0);
        check("no keys", !sees_key(), 0);
        U32 not = sound(device);
        check("no sound", not == DENIED, not);
        ExitProcess(failed);
    }
    who = kind == 'l' ? "low" : "the user's other";
    check("the screen's size", GetSystemMetrics(0) > 0, GetSystemMetrics(0));
    check("where it is", GetWindowRect(theirs, before) && before[2] > before[0], before[2]);
    H own = CreateWindowExW(0, L"STATIC", L"desk1: own", 0x00CF0000, 500, 300, 200, 100, 0, 0, 0, 0);
    check("a window of its own", own && GetWindowRect(own, r) && r[2] > r[0], GetLastError());
    // Browsers play from a process of low integrity.
    U32 may = sound(device);
    check("sound", !may && device[0], may);
    if (kind == 'l') {
        SetWindowPos(theirs, 0, 5, 5, 60, 60, 0x14);
        SetWindowTextW(theirs, L"taken");
        ShowWindow(theirs, 0);
        DestroyWindow(theirs);
        check("move, size or show it by the system calls", left_alone(theirs), 0);
        check("close it", !PostMessageW(theirs, 0x10, 0, 0), 0);
        check("the clipboard", !(OpenClipboard(own) && EmptyClipboard()), 0);
        CloseClipboard();
        Sleep(200);
        check("it's as it was", GetWindowRect(theirs, r) && r[0] == before[0] && r[2] == before[2] && IsWindowVisible(theirs), r[0]);
        check("what's typed into it", !sees_key(), 0);
        check("not by a hidden window of its own", GetForegroundWindow() != own, 0);
    } else {
        check("what's typed", sees_key(), 0);
        // In a job that keeps to its own windows (JOB_OBJECT_UILIMIT_HANDLES).
        H job = CreateJobObjectW(0, 0); U32 limit = 1;
        check("a job", SetInformationJobObject(job, 4, &limit, 4) && AssignProcessToJobObject(job, ME), GetLastError());
        check("move, size or show it from a job", left_alone(theirs), 0);
        int place[4] = {510, 310, 210, 110};
        check("but its own", !raw(40, (U64)own, (U64)place, 3) && !raw(38, (U64)own, 1, 0), 0);
    }
    DestroyWindow(own);
    ExitProcess(failed);
}

static void start_child(H token, U32 level, W kind, H window) {
    static W self[300], line[] = L"desk1 ? 00000000";
    U64 startup[13], s[3]; U32 code = ~0u; H t;
    struct { U8 b[12]; } sid = {{1, 1, 0, 0, 0, 0, 0, 16, (U8)level, (U8)(level >> 8), 0, 0}};
    U64 label[2] = {(U64)&sid, 0x20};
    GetModuleFileNameW(0, self, 300);
    line[6] = kind;
    for (int i = 0; i < 8; i++) line[8 + i] = L"0123456789abcdef"[(U64)window >> (28 - 4 * i) & 15];
    memset(startup, 0, sizeof startup);
    *(U32 *)startup = 104;
    check("a token", DuplicateTokenEx(token, 0xF01FF, 0, 2, 1, &t) && (level == 0x2000 || SetTokenInformation(t, 25, label, 28)), GetLastError());
    check("start one with it", CreateProcessAsUserW(t, self, line, 0, 0, 0, 0, 0, 0, startup, s), GetLastError());
    out("desk1: press\n");
    for (int i = 0; i < 300 && WaitForSingleObject((H)s[0], 100); i++) pump();
    if (WaitForSingleObject((H)s[0], 0)) TerminateProcess((H)s[0], 99);
    GetExitCodeProcess((H)s[0], &code);
    out("desk1: enough\n");
    check(kind == 'l' ? "the low one" : kind == 'u' ? "the untrusted one" : "the user's other", code == 0, code);
}

void start(void) {
    const W *c = GetCommandLineW();
    while (*c && *c != ' ') c++;
    while (*c == ' ') c++;
    if (*c) {
        U64 theirs = 0;
        for (int i = 2; i < 10; i++) theirs = theirs << 4 | (c[i] <= '9' ? c[i] - '0' : c[i] - 'a' + 10);
        child(*c, (H)theirs);
    }
    H token;
    H w = CreateWindowExW(0, L"STATIC", TITLE, 0x10CF0000, 100, 100, 300, 200, 0, 0, 0, 0);
    SetForegroundWindow(w);
    for (int i = 0; i < 50 && GetForegroundWindow() != w; i++) { pump(); Sleep(20); }
    check("in front", GetForegroundWindow() == w, GetForegroundWindow());
    OpenProcessToken(ME, 0xF01FF, &token);
    int was[4], is[4];
    GetWindowRect(w, was);
    start_child(token, 0x2000, 'm', w); // (Medium: the user's own. The rig's keys do arrive.)
    pump();
    check("it's as it was", GetWindowRect(w, is) && is[0] == was[0] && is[1] == was[1] && is[2] == was[2] && is[3] == was[3] && IsWindowVisible(w), is[0]);
    start_child(token, 0x1000, 'l', w);
    start_child(token, 0, 'u', w);
    W title[40];
    check("its title's as it was", GetWindowTextW(w, title, 40) == sizeof TITLE / 2 - 1 && title[7] == 't', title[7]);
    out(failed ? "desk1: FAILED\n" : "desk1: all passed\n");
    ExitProcess(failed != 0);
}
