// Stopping threads, and their registers (BROWSER_DESIGN.md, B6 and #13), and
// ntdll's system call stubs as Windows encodes them (#14).
// thread1: a stopped thread runs nothing; its registers are the ones it had,
// in a loop, in a wait and before it starts, and can be changed; and threads
// that are stopped thousands of times, wherever they are, lose nothing. No C
// runtime and no SDK (build.sh).
typedef unsigned long long U64;
typedef long long I64;
typedef unsigned int U32;
typedef unsigned short W;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)

IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP void ExitThread(U32);
IMP void Sleep(U32);
IMP U32 GetTickCount(void);
IMP U32 GetLastError(void);
IMP W *GetCommandLineW(void);
IMP U32 GetModuleFileNameW(H, W *, U32);
IMP H GetModuleHandleW(const W *);
IMP void *GetProcAddress(H, const char *);
IMP H CreateThread(void *, U64, U32 (*)(void *), void *, U32, U32 *);
IMP H OpenThread(U32, int, U32);
IMP H GetCurrentThread(void);
IMP int CloseHandle(H);
IMP int TerminateThread(H, U32);
IMP int GetExitCodeThread(H, U32 *);
IMP int TerminateProcess(H, U32);
IMP U32 SuspendThread(H);
IMP U32 ResumeThread(H);
IMP int GetThreadContext(H, void *);
IMP int SetThreadContext(H, const void *);
IMP H CreateEventW(void *, int, int, const W *);
IMP int SetEvent(H);
IMP U32 WaitForSingleObject(H, U32);
IMP int CreateProcessW(const W *, W *, void *, void *, int, U32, void *, const W *, void *, void *);
IMP int NtSuspendProcess(H);
IMP int NtResumeProcess(H);

static int failed;
int _fltused;
void *memset(void *d, int c, U64 n) { U8 *p = d; while (n--) *p++ = c; return d; }
void *memcpy(void *d, const void *s, U64 n) { U8 *p = d; const U8 *q = s; while (n--) *p++ = *q++; return d; }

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
    out("FAIL "); out(what); out(" (got 0x"); hex(got); out(")\n");
}
#define check(what, ok, got) do { int ok_ = !!(ok); check_(what, ok_, (U64)(got)); } while (0)

// -----| CONTEXT |-----

typedef struct { _Alignas(16) U8 b[1232]; } Context;
enum { FLAGS = 0x30, EFLAGS = 0x44, RAX = 0x78, RCX = 0x80, RDX = 0x88, RBX = 0x90, RSP = 0x98, RBP = 0xA0, RSI = 0xA8, RDI = 0xB0, R12 = 0xD8, R15 = 0xF0, RIP = 0xF8, XMM0 = 0x1A0 };
#define FULL 0x10000B
static U64 *reg(Context *c, int at) { return (U64 *)(c->b + at); }
static int get(H t, Context *c, U32 flags) {
    memset(c, 0x5A, sizeof *c);
    *(U32 *)(c->b + FLAGS) = flags;
    return GetThreadContext(t, c);
}

// A loop with something known in its registers, until they're changed: it
// counts in RAX's place in memory, and leaves when RBX isn't what it was.
static volatile U64 spins, left_with, left_xmm;
extern char loop_start[], loop_end[], loop_exit[];
__asm__(".text\n.globl loop_run\nloop_run:\n"
        "pushq %rbx\npushq %rsi\npushq %rdi\npushq %r12\npushq %r15\nsubq $32, %rsp\nmovups %xmm6, (%rsp)\nmovups %xmm7, 16(%rsp)\n"
        "movabsq $0x1111222233334444, %rbx\nmovabsq $0x5555666677778888, %rsi\nmovabsq $0x9999aaaabbbbcccc, %rdi\n"
        "movabsq $0x0123456789abcdef, %r12\nmovq %rcx, %r15\n"
        "movq %rbx, %xmm1\nmovq %r12, %xmm6\nmovq %rsi, %xmm7\nmovq %rbx, %rdx\n"
        ".globl loop_start\nloop_start:\nincq (%r15)\ncmpq %rbx, %rdx\nje loop_start\n.globl loop_end\nloop_end:\n"
        "movq %rbx, %rax\njmp 1f\n"
        ".globl loop_exit\nloop_exit:\nmovq %rsi, %rax\n"
        "1: movq %xmm6, (%r8)\nmovups (%rsp), %xmm6\nmovups 16(%rsp), %xmm7\naddq $32, %rsp\npopq %r15\npopq %r12\npopq %rdi\npopq %rsi\npopq %rbx\nret\n");
U64 loop_run(volatile U64 *counter, U64 unused, volatile U64 *xmm);
static U32 spinner(void *p) { (void)p; left_with = loop_run(&spins, 0, &left_xmm); return 5; }

static H event;
static volatile U32 woke, given;
static U32 waiter(void *p) { (void)p; WaitForSingleObject(event, ~0u); woke = 1; return 6; }
static U32 caller(void *p) { while (!*(volatile int *)p) Sleep(0); return 0; }
static U32 taker(void *p) { given = (U32)(U64)p; return 7; }
static volatile U32 before, after;
static U32 stopper(void *p) { (void)p; before = 1; after = 1 + SuspendThread(GetCurrentThread()); return 8; }

// -----| threads that check themselves |-----

static volatile int stop;
static volatile U64 rounds[4], broken;
static U32 worker(void *p) {
    U64 me = (U64)p, a = me + 1, b = 0;
    double x = 1.0 + me, y = 0;
    while (!stop) {
        // Sums that come out the same however it's interrupted, in general
        // and SSE registers, with system calls of both sorts between them.
        a = me + 1; b = 0; y = 0;
        for (U32 i = 0; i < 2000; i++) { a = a * 6364136223846793005ull + 1442695040888963407ull; b ^= a >> 7; y += x * i; }
        U64 want = 0, c = me + 1;
        for (U32 i = 0; i < 2000; i++) { c = c * 6364136223846793005ull + 1442695040888963407ull; want ^= c >> 7; }
        if (want != b || y != x * 1999000.0) broken++;
        if (me == 1) Sleep(0);
        if (me == 2) Sleep(1);
        if (me == 3 && !SetEvent(event)) broken++;
        rounds[me]++;
    }
    return 0;
}

static W self[300];
typedef struct { H process, thread; U32 pid, tid; } Started;

// -----| the stubs |-----

static const char *const STUBS[] = {
    "NtClose", "NtReadFile", "NtWriteFile", "NtCreateSection", "NtOpenSection", "NtMapViewOfSection", "NtUnmapViewOfSection", "NtSetInformationFile", "NtQueryAttributesFile",
    "NtOpenProcess", "NtOpenThread", "NtOpenProcessToken", "NtOpenProcessTokenEx", "NtOpenThreadToken", "NtOpenThreadTokenEx", "NtProtectVirtualMemory",
    "NtAllocateVirtualMemory", "NtDuplicateObject", "NtSuspendThread", "NtTerminateThread",
    "NtCreateFile", "NtOpenFile", "NtQueryFullAttributesFile", "NtSetInformationThread",
};
static void stubs(void) {
    // B8's number apart, Windows 10's, to the end of the function.
    static const U8 WANT[24] = {0x4C, 0x8B, 0xD1, 0xB8, 0, 0, 0, 0, 0xF6, 0x04, 0x25, 0x08, 0x03, 0xFE, 0x7F, 0x01, 0x75, 0x03, 0x0F, 0x05, 0xC3, 0xCD, 0x2E, 0xC3};
    H ntdll = GetModuleHandleW(L"ntdll.dll");
    for (int i = 0; i < (int)(sizeof STUBS / sizeof *STUBS); i++) {
        const U8 *p = GetProcAddress(ntdll, STUBS[i]);
        int same = p != 0;
        for (int k = 0; same && k < 24; k++) same = (k >= 4 && k < 8) || p[k] == WANT[k];
        check(STUBS[i], same, p ? *(U64 *)p : 0);
    }
    check("SharedUserData.SystemCall is 0", *(volatile U32 *)0x7FFE0308 == 0, *(volatile U32 *)0x7FFE0308);
}

void start(void) {
    const W *line = GetCommandLineW();
    while (*line && *line != ' ') line++;
    while (*line == ' ') line++;
    // Started by itself, for being stopped as a whole.
    if (*line == 'c') { for (;;) Sleep(1); }
    GetModuleFileNameW(0, self, 300);

    static Context c, d;
    U32 e, code = 0, tid; H t;
    stubs();
    event = CreateEventW(0, 0, 0, 0);

    // A loop in the program.
    t = CreateThread(0, 0, spinner, 0, 0, &tid);
    while (!spins) Sleep(1);
    check("suspend", (e = SuspendThread(t)) == 0, e);
    U64 was = spins;
    Sleep(50);
    check("it runs nothing", spins == was, spins - was);
    check("its registers", get(t, &c, FULL), GetLastError());
    check("... it's in the loop", *reg(&c, RIP) >= (U64)loop_start && *reg(&c, RIP) < (U64)loop_end, *reg(&c, RIP));
    check("... RBX", *reg(&c, RBX) == 0x1111222233334444, *reg(&c, RBX));
    check("... RSI", *reg(&c, RSI) == 0x5555666677778888, *reg(&c, RSI));
    check("... RDI", *reg(&c, RDI) == 0x9999aaaabbbbcccc, *reg(&c, RDI));
    check("... RDX", *reg(&c, RDX) == 0x1111222233334444, *reg(&c, RDX));
    check("... R12", *reg(&c, R12) == 0x0123456789abcdef, *reg(&c, R12));
    check("... R15", *reg(&c, R15) == (U64)&spins, *reg(&c, R15));
    check("... XMM1", *reg(&c, XMM0 + 16) == 0x1111222233334444, *reg(&c, XMM0 + 16));
    check("... XMM6", *reg(&c, XMM0 + 96) == 0x0123456789abcdef, *reg(&c, XMM0 + 96));
    check("only what's asked for", get(t, &d, 0x100001) && *reg(&d, RIP) == *reg(&c, RIP) && *reg(&d, RSP) == *reg(&c, RSP) && *reg(&d, RBX) == 0x5A5A5A5A5A5A5A5A, *reg(&d, RBX));
    check("no parts of AVX", !get(t, &d, 0x100040 | FULL), 0);
    check("suspend again", (e = SuspendThread(t)) == 1, e);
    check("resume once", (e = ResumeThread(t)) == 2, e);
    was = spins; Sleep(20);
    check("still stopped", spins == was, spins - was);
    check("resume", (e = ResumeThread(t)) == 1, e);
    Sleep(20);
    check("it runs", spins != was, 0);
    check("one that isn't suspended", (e = ResumeThread(t)) == 0, e);
    for (int i = 0; i < 127; i++) SuspendThread(t);
    check("as many as there may be", SuspendThread(t) == ~0u && GetLastError() == 156, GetLastError());
    for (int i = 0; i < 127; i++) ResumeThread(t);
    was = spins; Sleep(20);
    check("it runs again", spins != was, 0);
    // Elsewhere, with other registers.
    SuspendThread(t);
    get(t, &c, FULL);
    *reg(&c, RIP) = (U64)loop_exit; *reg(&c, RSI) = 0xFEDCBA9876543210; *reg(&c, XMM0 + 96) = 0x1234;
    check("change them", SetThreadContext(t, &c), GetLastError());
    check("... they're what it has", get(t, &d, FULL) && *reg(&d, RIP) == (U64)loop_exit && *reg(&d, RSI) == 0xFEDCBA9876543210, *reg(&d, RSI));
    d = c; *reg(&d, RIP) = 0xFFFF800000000000;
    check("not into the kernel", !SetThreadContext(t, &d), 0);
    *reg(&d, RIP) = 0x0000900000000000;
    check("not nowhere", !SetThreadContext(t, &d), 0);
    ResumeThread(t);
    check("it goes on from there", WaitForSingleObject(t, 5000) == 0 && left_with == 0xFEDCBA9876543210 && left_xmm == 0x1234, left_with);
    check("one that has ended", SuspendThread(t) == ~0u && GetLastError() == 5, GetLastError());
    CloseHandle(t);
    out("a loop: done\n");

    // In a wait.
    t = CreateThread(0, 0, waiter, 0, 0, 0);
    Sleep(50);
    check("suspend it waiting", (e = SuspendThread(t)) == 0, e);
    check("its registers", get(t, &c, FULL | 0x40000000), GetLastError());
    U8 *at = (U8 *)*reg(&c, RIP);
    check("... after its system call", at[-2] == 0x0F && at[-1] == 0x05 && at[0] == 0xC3, (U64)at);
    check("... it's in one", (*(U32 *)(c.b + FLAGS) & 0x90000000) == 0x90000000, *(U32 *)(c.b + FLAGS));
    SetEvent(event);
    Sleep(50);
    check("woken, it's still stopped", !woke, woke);
    ResumeThread(t);
    check("it goes on", WaitForSingleObject(t, 5000) == 0 && woke, woke);
    CloseHandle(t);

    // Before it starts.
    t = CreateThread(0, 0, taker, (void *)5, 4, &tid);
    check("its registers", get(t, &c, FULL), GetLastError());
    check("... where it's to start", *reg(&c, RCX) == (U64)taker && *reg(&c, RDX) == 5, *reg(&c, RDX));
    *reg(&c, RDX) = 9;
    check("change them", SetThreadContext(t, &c), GetLastError());
    check("suspend it more", (e = SuspendThread(t)) == 1, e);
    ResumeThread(t); Sleep(20);
    check("not started yet", !given, given);
    check("start it", (e = ResumeThread(t)) == 1, e);
    check("with what it was changed to", WaitForSingleObject(t, 5000) == 0 && given == 9, given);
    CloseHandle(t);

    // By itself; and ended while it's stopped.
    t = CreateThread(0, 0, stopper, 0, 0, 0);
    while (!before) Sleep(1);
    Sleep(50);
    check("it stopped itself", !after, after);
    while ((e = ResumeThread(t)) == 0) Sleep(1);
    check("... until resumed", e == 1 && WaitForSingleObject(t, 5000) == 0 && after == 1, after);
    CloseHandle(t);
    t = CreateThread(0, 0, spinner, 0, 0, &tid);
    Sleep(20); SuspendThread(t);
    check("end a stopped thread", TerminateThread(t, 44) && WaitForSingleObject(t, 5000) == 0 && GetExitCodeThread(t, &code) && code == 44, code);
    CloseHandle(t);

    // What a handle is for.
    t = CreateThread(0, 0, waiter, 0, 0, &tid);
    H look = OpenThread(0x48, 0, tid), hold = OpenThread(2, 0, tid);
    check("a handle to look by doesn't stop it", SuspendThread(look) == ~0u && GetLastError() == 5, GetLastError());
    check("... it looks", get(look, &c, FULL), GetLastError());
    check("... and changes nothing", !SetThreadContext(look, &c) && GetLastError() == 5, GetLastError());
    check("a handle to stop it by does", SuspendThread(hold) == 0 && ResumeThread(hold) == 1, GetLastError());
    check("... and doesn't look", !get(hold, &c, FULL) && GetLastError() == 5, GetLastError());
    SetEvent(event); WaitForSingleObject(t, 5000);
    out("a wait, a start, rights: done\n");

    // Another process, whole.
    static W args[] = L"thread1 child";
    U64 startup[13]; Started s;
    memset(startup, 0, sizeof startup); *(U32 *)startup = 104;
    if (CreateProcessW(self, args, 0, 0, 0, 0, 0, 0, startup, &s)) {
        Sleep(300);
        check("NtSuspendProcess", !NtSuspendProcess(s.process), 0);
        check("... its thread is", (e = SuspendThread(s.thread)) == 1, e);
        ResumeThread(s.thread);
        check("... its registers", get(s.thread, &c, FULL) && *reg(&c, RIP) && *reg(&c, RSP), GetLastError());
        check("NtResumeProcess", !NtResumeProcess(s.process), 0);
        check("... it runs", (e = SuspendThread(s.thread)) == 0, e);
        check("end it, stopped", TerminateProcess(s.process, 3) && WaitForSingleObject(s.process, 5000) == 0, GetLastError());
    } else check("start a child", 0, GetLastError());

    // One that's in and out of system calls all the time is never "ending".
    static volatile int enough;
    t = CreateThread(0, 0, caller, (void *)&enough, 0, 0);
    U32 asked = 0, ending = 0;
    for (U32 end = GetTickCount() + 4000; GetTickCount() < end; asked++) if (!get(t, &c, FULL) || !SetThreadContext(t, &c)) ending++;
    enough = 1;
    check("its registers, whenever", !ending, ending);
    check("it ends", WaitForSingleObject(t, 10000) == 0, 0);
    out("asked 0x"); hex(asked); out(" times: done\n");

    // Threads stopped over and over, wherever they are.
    H all[4];
    for (U64 i = 0; i < 4; i++) all[i] = CreateThread(0, 0, worker, (void *)i, 0, 0);
    U32 times = 0, strange = 0, until = GetTickCount() + 8000;
    U64 seen[4] = {0};
    while ((I64)(until - GetTickCount()) > 0 && GetTickCount() < until) {
        for (int i = 0; i < 4; i++) {
            if (SuspendThread(all[i])) strange++;
            U64 now = rounds[i];
            if (!get(all[i], &c, FULL) || *reg(&c, RIP) - 1 >= 0x7FFFFFFFFFFF || !*reg(&c, RSP)) strange++;
            // Its own registers, given back to it.
            if (times % 3 == 0 && !SetThreadContext(all[i], &c)) strange++;
            if (rounds[i] != now) strange++;
            seen[i] = now;
            if (ResumeThread(all[i]) != 1) strange++;
            times++;
        }
    }
    stop = 1;
    for (int i = 0; i < 4; i++) { check("they end", WaitForSingleObject(all[i], 10000) == 0, i); check("they ran", seen[i] > 3, seen[i]); }
    check("stopped as they should be", !strange, strange);
    check("nothing lost", !broken, broken);
    out("stopped 0x"); hex(times); out(" times: done\n");

    out(failed ? "thread1: FAILED\n" : "thread1: all passed\n");
    ExitProcess(failed != 0);
}
