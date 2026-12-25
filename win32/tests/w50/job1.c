// Job objects as Windows keeps them (BROWSER_DESIGN.md, B5): what a browser,
// Node and the build tools hold their child processes with.
// job1: every check, with copies of itself as the children. No C runtime and
// no SDK, so it builds anywhere with clang (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef unsigned short W;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)
typedef struct { U64 status, bytes; U32 off, offhi; H event; } OV;
typedef struct { H process, thread; U32 pid, tid; } PI;


IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP H CreateJobObjectW(void *, const W *);
IMP H OpenJobObjectW(U32, int, const W *);
IMP int AssignProcessToJobObject(H, H);
IMP int TerminateJobObject(H, U32);
IMP int SetInformationJobObject(H, U32, const void *, U32);
IMP int QueryInformationJobObject(H, U32, void *, U32, U32 *);
IMP int IsProcessInJob(H, H, int *);
IMP int InitializeProcThreadAttributeList(void *, U32, U32, U64 *);
IMP int UpdateProcThreadAttribute(void *, U32, U64, void *, U64, void *, U64 *);
IMP H GetCurrentProcess(void);
IMP int CloseHandle(H);
IMP int SetHandleInformation(H, U32, U32);
IMP int GetHandleInformation(H, U32 *);
IMP H CreateIoCompletionPort(H, H, U64, U32);
IMP int GetQueuedCompletionStatus(H, U32 *, U64 *, OV **, U32);
IMP H CreateEventW(void *, int, int, const W *);
IMP U32 WaitForSingleObject(H, U32);
IMP U32 ResumeThread(H);
IMP int GetExitCodeProcess(H, U32 *);
IMP int TerminateProcess(H, U32);
IMP int CreateProcessW(const W *, W *, void *, void *, int, U32, void *, const W *, void *, PI *);
IMP U32 GetModuleFileNameW(H, W *, U32);
IMP W *GetCommandLineW(void);
IMP void Sleep(U32);
IMP void *VirtualAlloc(void *, U64, U32, U32);
IMP int VirtualFree(void *, U64, U32);
IMP H CreateDesktopW(const W *, void *, void *, U32, U32, void *);
IMP U32 GetLastError(void);
IMP void SetLastError(U32);
IMP void ExitProcess(U32);

#define SUSPENDED 4
#define BREAKAWAY 0x01000000
#define EXTENDED 0x00080000
#define FOREVER 0xFFFFFFFFu
#define BASIC 2
#define LIMITS 9
#define PORT 7
typedef struct { U64 user, job; U32 flags, pad; U64 least, most; U32 active, pad2; U64 affinity; U32 priority, scheduling; U64 io[6], memory[4]; } LIMIT;
typedef struct { U64 user, kernel, period[2]; U32 faults, total, active, ended; } ACCOUNT;

static int failed;
int _fltused;
void *memset(void *d, int c, U64 n) { U8 *p = d; while (n--) *p++ = c; return d; }

static void out(const char *s) {
    U32 n = 0, w;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &w, 0);
}
static char *dec(char *p, U64 v) {
    char t[24];
    int n = 0;
    do t[n++] = '0' + v % 10; while (v /= 10);
    while (n) *p++ = t[--n];
    return p;
}
static void check(const char *what, int ok, U64 got) {
    char b[200], *p = b;
    if (ok) return;
    failed++;
    for (const char *s = "FAILED: "; *s;) *p++ = *s++;
    while (*what) *p++ = *what++;
    for (const char *s = " (got "; *s;) *p++ = *s++;
    p = dec(p, got);
    *p++ = ')', *p++ = '\n', *p = 0;
    out(b);
}
#define OK(what, call) do { SetLastError(0); int ok_ = (call) != 0; check(what, ok_, GetLastError()); } while (0)
#define FAILS(what, call, err) do { SetLastError(0); int ok_ = (call) != 0; U32 e_ = GetLastError(); check(what, !ok_ && e_ == (err), ok_ ? 0 : e_); } while (0)
#define IS(what, value, want) do { U64 v_ = (U64)(value); check(what, v_ == (U64)(want), v_); } while (0)


static W self[300];
// `list`: an attribute list, or 0.
static int start_child(W what, U32 flags, int inherit, void *list, H extra, PI *pi) {
    W cmd[40] = L"x child ? ", *p = cmd + 10;
    static U64 si[14];
    char n[24], *e = dec(n, (U64)extra);
    si[0] = list ? 112 : 104, si[13] = (U64)list;
    cmd[8] = what;
    for (char *c = n; c < e;) *p++ = *c++;
    *p = 0;
    GetModuleFileNameW(0, self, 300);
    return CreateProcessW(self, cmd, 0, 0, inherit, flags | (list ? EXTENDED : 0), 0, 0, si, pi);
}
static PI child(W what, U32 flags) {
    PI pi = {0};
    OK("CreateProcess", start_child(what, flags, 0, 0, 0, &pi));
    return pi;
}
static void done(PI *p) { CloseHandle(p->process), CloseHandle(p->thread); }
static int in(H process, H job) {
    int is = 9;
    OK("IsProcessInJob", IsProcessInJob(process, job, &is));
    return is;
}
static int limit(H job, U32 flags, U32 active) {
    LIMIT l = {.flags = flags, .active = active};
    return SetInformationJobObject(job, LIMITS, &l, sizeof l);
}
static U32 code(H process) {
    U32 c = 9999;
    IS("it ended", WaitForSingleObject(process, 20000), 0);
    GetExitCodeProcess(process, &c);
    return c;
}
static void says(const char *what, H port, U32 message, U32 pid) {
    U32 n = 0;
    U64 key = 0;
    OV *who = 0;
    OK(what, GetQueuedCompletionStatus(port, &n, &key, &who, 20000) && key == 77);
    IS(what, n, message);
    IS(what, who, pid);
}

// What a child does.
static int play(W what, H handle) {
    U32 flags;
    int is = 0;
    PI pi;
    switch (what) {
    case 'q': return 5;                                       // stops
    case 'w': Sleep(60000); return 1;                         // waits to be ended
    case 'n': return IsProcessInJob(GetCurrentProcess(), 0, &is), is;
    case 'c':                                                 // starts one that waits
        return start_child('w', 0, 0, 0, 0, &pi) ? (Sleep(60000), 1) : GetLastError();
    case 'b': return start_child('q', BREAKAWAY, 0, 0, 0, &pi) ? 0 : GetLastError();
    case 'm': {                                               // commits 4 MiB at a time: how many
        int n = 0;
        while (n < 100 && VirtualAlloc(0, 4 << 20, 0x3000, 4)) n++;
        // More room again, once some is let go of.
        void *p = VirtualAlloc(0, 64 << 20, 0x2000, 4);
        return p ? n : 1000;
    }
    case 'd': return CreateDesktopW(L"job1", 0, 0, 0, 0x1FF, 0) != 0;
    case 'h': return GetHandleInformation(handle, &flags) ? 1 : GetLastError();
    }
    return 99;
}

void start(void) {
    for (W *c = GetCommandLineW(); *c; c++)
        if (c[0] == 'c' && c[1] == 'h' && c[2] == 'i' && c[3] == 'l' && c[4] == 'd' && c[5] == ' ') {
            U64 h = 0;
            for (W *d = c + 8; *d >= '0' && *d <= '9'; d++) h = h * 10 + (*d - '0');
            ExitProcess(play(c[6], (H)h));
        }

    out("members\n");
    H job, port, other;
    PI a, b;
    OK("CreateJobObject", job = CreateJobObjectW(0, 0));
    IS("this one isn't in it", in(GetCurrentProcess(), job), 0);
    OK("a port", port = CreateIoCompletionPort((H)-1ll, 0, 0, 1));
    struct { U64 key; H port; } told = {77, port};
    OK("tell the port", SetInformationJobObject(job, PORT, &told, sizeof told));
    a = child('w', SUSPENDED);
    OK("assign", AssignProcessToJobObject(job, a.process));
    says("a new one", port, 6, a.pid);
    IS("it's in", in(a.process, job), 1);
    IS("and in some job", in(a.process, 0), 1);
    FAILS("not twice", AssignProcessToJobObject(job, a.process), 5);
    ResumeThread(a.thread);
    ACCOUNT acc;
    OK("accounting", QueryInformationJobObject(job, 1, &acc, sizeof acc, 0));
    IS("total", acc.total, 1);
    IS("active", acc.active, 1);
    struct { U32 assigned, listed; U64 pid[4]; } list;
    OK("list", QueryInformationJobObject(job, 3, &list, sizeof list, 0));
    IS("one in it", list.assigned == 1 && list.listed == 1 && list.pid[0] == a.pid, 1);
    TerminateProcess(a.process, 3);
    IS("ended", code(a.process), 3);
    says("it went", port, 7, a.pid);
    says("none left", port, 4, 0);
    done(&a);
    OK("accounting again", QueryInformationJobObject(job, 1, &acc, sizeof acc, 0));
    IS("total after", acc.total, 1);
    IS("active after", acc.active, 0);

    out("children\n");
    a = child('c', SUSPENDED);
    OK("assign its parent", AssignProcessToJobObject(job, a.process));
    says("the parent", port, 6, a.pid);
    ResumeThread(a.thread);
    U32 n;
    U64 key;
    OV *who;
    OK("its child too", GetQueuedCompletionStatus(port, &n, &key, &who, 20000) && n == 6);
    OK("both listed", QueryInformationJobObject(job, 3, &list, sizeof list, 0));
    IS("two in it", list.assigned, 2);
    FAILS("a list too short", QueryInformationJobObject(job, 3, &list, 16, 0), 234);
    IS("says how many", list.assigned == 2 && list.listed == 1, 1);
    OK("TerminateJobObject", TerminateJobObject(job, 42));
    IS("the parent ended", code(a.process), 42);
    done(&a);
    int zero = 0;
    for (int i = 0; i < 3 && !zero; i++) OK("told", GetQueuedCompletionStatus(port, &n, &key, &who, 20000) && ((zero = n == 4), 1));
    OK("both have gone", zero);

    out("limits\n");
    a = child('w', SUSPENDED);
    OK("assign one never run", AssignProcessToJobObject(job, a.process));
    TerminateJobObject(job, 8);
    IS("it ends too", code(a.process), 8);
    done(&a);
    OK("one at most", limit(job, 8, 1));
    LIMIT got = {0};
    OK("ask", QueryInformationJobObject(job, LIMITS, &got, sizeof got, &n));
    IS("as set", got.flags == 8 && got.active == 1 && n == 144, 1);
    a = child('w', SUSPENDED), b = child('w', SUSPENDED);
    OK("the first", AssignProcessToJobObject(job, a.process));
    FAILS("not the second", AssignProcessToJobObject(job, b.process), 1816);
    code(b.process), done(&b);
    TerminateJobObject(job, 0), code(a.process), done(&a);
    a = child('b', SUSPENDED);
    OK("one that starts another", AssignProcessToJobObject(job, a.process));
    ResumeThread(a.thread);
    IS("may not leave", code(a.process), 5);
    done(&a);
    FAILS("a limit that isn't kept", limit(job, 0x200, 0), 50);
    FAILS("the wrong size", SetInformationJobObject(job, LIMITS, &got, 8), 24);
    // Out of the job: asked for, and by itself.
    OK("may leave", limit(job, 0x808, 1));
    a = child('b', SUSPENDED);
    OK("one that starts one outside", AssignProcessToJobObject(job, a.process));
    ResumeThread(a.thread);
    IS("leaves", code(a.process), 0);
    done(&a);
    CloseHandle(job), CloseHandle(port);

    out("closing\n");
    job = CreateJobObjectW(0, L"job1-test");
    OK("ends with its handle", limit(job, 0x2000, 0));
    H second = CreateJobObjectW(0, L"job1-test");
    IS("the same job", GetLastError(), 183);
    a = child('c', SUSPENDED);
    OK("assign to the second", AssignProcessToJobObject(second, a.process));
    ResumeThread(a.thread);
    for (int i = 0; i < 1000; i++) {
        QueryInformationJobObject(job, 3, &list, sizeof list, 0);
        if (list.assigned == 2) break;
        Sleep(10);
    }
    IS("its child started", list.assigned, 2);
    CloseHandle(second);
    IS("it goes on", WaitForSingleObject(a.process, 100), 258);
    OK("by its name", other = OpenJobObjectW(4, 0, L"job1-test"));
    FAILS("not with that handle", TerminateJobObject(other, 1), 5);
    CloseHandle(other), CloseHandle(job);
    IS("the last handle ended it", code(a.process), 0);
    done(&a);
    FAILS("its name went", OpenJobObjectW(4, 0, L"job1-test"), 2);

    out("jobs in jobs\n");
    job = CreateJobObjectW(0, 0), other = CreateJobObjectW(0, 0);
    a = child('w', SUSPENDED);
    OK("outer", AssignProcessToJobObject(job, a.process));
    OK("inner", AssignProcessToJobObject(other, a.process));
    IS("in both", in(a.process, job) && in(a.process, other), 1);
    b = child('w', SUSPENDED);
    OK("another, in the outer", AssignProcessToJobObject(job, b.process));
    H third = CreateJobObjectW(0, 0);
    PI c = child('w', SUSPENDED);
    OK("a third, elsewhere", AssignProcessToJobObject(third, c.process));
    FAILS("which can't come in", AssignProcessToJobObject(other, c.process), 5);
    TerminateJobObject(other, 6);
    IS("ending the inner", code(a.process), 6);
    IS("leaves the rest", WaitForSingleObject(b.process, 50), 258);
    TerminateJobObject(job, 6), TerminateJobObject(third, 6);
    code(b.process), code(c.process), done(&a), done(&b), done(&c), CloseHandle(third), CloseHandle(other);

    out("started in\n");
    U64 attrs[16], size = sizeof attrs;
    H which[1] = {job};
    OK("a list", InitializeProcThreadAttributeList(attrs, 1, 0, &size));
    OK("a job in it", UpdateProcThreadAttribute(attrs, 0, 0x2000D, which, 8, 0, 0));
    OK("start in a job", start_child('n', 0, 0, attrs, 0, &a));
    IS("it was in one", code(a.process), 1);
    done(&a);
    a = child('n', 0);
    IS("others aren't", code(a.process), 0);
    done(&a);
    // Only the handles listed.
    H e1 = CreateEventW(0, 1, 0, 0), e2 = CreateEventW(0, 1, 0, 0);
    SetHandleInformation(e1, 1, 1), SetHandleInformation(e2, 1, 1);
    which[0] = e1, size = sizeof attrs;
    InitializeProcThreadAttributeList(attrs, 1, 0, &size);
    OK("handles in it", UpdateProcThreadAttribute(attrs, 0, 0x20002, which, 8, 0, 0));
    OK("start with one", start_child('h', 0, 1, attrs, e1, &a));
    IS("it has that", code(a.process), 1);
    done(&a);
    OK("start with one again", start_child('h', 0, 1, attrs, e2, &a));
    IS("not the other", code(a.process), 6);
    done(&a);
    SetHandleInformation(e1, 1, 0);
    FAILS("not one that's for nobody", start_child('h', 0, 1, attrs, e1, &a), 87);

    // What a program in it may commit, and do on the screen.
    out("memory and the screen\n");
    LIMIT l = {.flags = 0x100, .memory = {40 << 20}};
    job = CreateJobObjectW(0, 0);
    OK("a memory limit", SetInformationJobObject(job, LIMITS, &l, sizeof l));
    memset(&l, 0, sizeof l);
    OK("... it's kept", QueryInformationJobObject(job, LIMITS, &l, sizeof l, 0) && l.flags == 0x100 && l.memory[0] == 40 << 20);
    a = child('m', 0);
    IS("without one, a program has more", code(a.process), 100);
    done(&a);
    a = child('m', SUSPENDED);
    OK("one that's held to it", AssignProcessToJobObject(job, a.process));
    ResumeThread(a.thread);
    U32 had = code(a.process);
    check("... commits that much and no more", had >= 5 && had <= 10, had);
    done(&a);
    U32 ui = 0xFF;
    a = child('d', SUSPENDED);
    AssignProcessToJobObject(job, a.process), ResumeThread(a.thread);
    IS("a desktop of its own", code(a.process), 1);
    done(&a);
    OK("off the screen", SetInformationJobObject(job, 4, &ui, 4));
    a = child('d', SUSPENDED);
    AssignProcessToJobObject(job, a.process), ResumeThread(a.thread);
    IS("no desktops", code(a.process), 0);
    done(&a);

    out(failed ? "FAILED\n" : "job1: all passed\n");
    ExitProcess(failed != 0);
}
