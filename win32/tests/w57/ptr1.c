// Addresses no program can use, given to the kernel every way a program can:
// non-canonical ones, the kernel's half, and ranges that wrap round. Each
// call must fail and the program (and the kernel) live. Then one is read
// directly, which must arrive as an access violation.
// ptr1 [N]: only case N (what VEILOS did with each before it checked them).
// No C runtime and no SDK, so it builds anywhere with clang (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef void *H;
#define IMP __declspec(dllimport)
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP char *GetCommandLineA(void);
IMP H GetModuleHandleA(const char *);
IMP void *GetProcAddress(H, const char *);
IMP H AddVectoredExceptionHandler(U32, long (*)(void ***));
IMP int NtAllocateVirtualMemory(H, U64 *, U64, U64 *, U32, U32);
IMP int NtFreeVirtualMemory(H, U64 *, U64 *, U32);
IMP int NtProtectVirtualMemory(H, U64 *, U64 *, U32, U32 *);
IMP int NtReadVirtualMemory(H, U64, void *, U64, U64 *);
IMP int NtWriteVirtualMemory(H, U64, const void *, U64, U64 *);
IMP int NtCreateSection(H *, U32, void *, U64 *, U32, U32, H);
IMP int NtMapViewOfSection(H, H, U64 *, U64, U64, U64 *, U64 *, U32, U32, U32);
IMP int NtUnmapViewOfSection(H, U64);
IMP int NtCreateEvent(void *, U32, void *, U32, U32);
IMP int NtSetEvent(H, void *);
IMP int NtQueryInformationProcess(H, U32, void *, U32, void *);
IMP int NtOpenProcess(void *, U32, void *, void *);
IMP int NtClose(H);
IMP H CreateFileW(const unsigned short *, U32, U32, void *, U32, U32, H);

#define SELF ((H)-1)
#define COMMIT 0x1000
#define RESERVE 0x2000
#define DECOMMIT 0x4000

static const U64 bad[] = {
    0x0000800000000000, // the first non-canonical address
    0xAAAAAAAAAAAAA000, // what V8 and PartitionAlloc fill freed memory with
    0xFFFF7FFFFFFFF000, // the last non-canonical page
    0xFFFF800000000000, // the kernel's half
    0xFFFFFFFFFFFFF000, // the last page: adding a size to it wraps
};
#define NBAD (sizeof bad / sizeof *bad)

static int failed, only;
int _fltused;

static void out(const char *s) {
    U32 n = 0, w;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &w, 0);
}
static void check(const char *what, U64 at, int ok) {
    char b[128], *p = b;
    if (ok) return;
    failed++;
    for (const char *s = "FAIL "; *s;) *p++ = *s++;
    while (*what) *p++ = *what++;
    *p++ = ' ';
    for (int i = 60; i >= 0; i -= 4) *p++ = "0123456789abcdef"[at >> i & 15];
    *p++ = '\n', *p = 0;
    out(b);
}
static int run(int n, const char *what) {
    if (only && only != n) return 0;
    out(what);
    return 1;
}
static void finish(void) {
    out(failed ? "ptr1: FAIL\n" : "ptr1: pass\n");
    ExitProcess(failed);
}
static long on_fault(void ***info) {
    U32 *rec = (U32 *)info[0];
    // The address: as touched, or -1 when the CPU raised #GP for it.
    U64 at = *(U64 *)((char *)rec + 0x28);
    check("fault", at, rec[0] == 0xC0000005 && (at == 0xAAAAAAAAAAAAAAAA || at == ~0ull));
    finish();
    return 0;
}

int start(void) {
    U64 b, s, n, good = 0;
    U32 w, old;
    const char *c = GetCommandLineA();
    while (*c) c++;
    while (c[-1] == ' ') c--;
    if (c[-1] >= '0' && c[-1] <= '9' && c[-2] == ' ') only = c[-1] - '0';

    s = 0x4000;
    check("setup", 0, NtAllocateVirtualMemory(SELF, &good, 0, &s, RESERVE | COMMIT, 4) == 0);

    if (run(1, "1 buffers\n"))
        for (int i = 0; i < NBAD; i++) {
            check("WriteFile", bad[i], !WriteFile(GetStdHandle((U32)-11), (void *)bad[i], 16, &w, 0));
            check("read", bad[i], NtReadVirtualMemory(SELF, bad[i], &n, 8, 0) < 0);
            check("write", bad[i], NtWriteVirtualMemory(SELF, bad[i], &s, 8, 0) < 0);
        }
    if (run(2, "2 commit\n"))
        for (int i = 0; i < NBAD; i++) {
            b = bad[i], s = 0x2000;
            check("commit", bad[i], NtAllocateVirtualMemory(SELF, &b, 0, &s, COMMIT, 4) < 0);
        }
    if (run(3, "3 reserve\n"))
        for (int i = 0; i < NBAD; i++) {
            b = bad[i], s = 0x20000;
            // VEILOS may answer with room somewhere else, but only the program's.
            check("reserve", bad[i], NtAllocateVirtualMemory(SELF, &b, 0, &s, RESERVE | COMMIT, 4) < 0 || b < 0x7FFFFFFF0000);
        }
    if (!only || only == 3) {
        b = 0, s = ~0ull;
        check("reserve size", s, NtAllocateVirtualMemory(SELF, &b, 0, &s, RESERVE, 4) < 0);
        b = good, s = ~0ull;
        check("commit size", s, NtAllocateVirtualMemory(SELF, &b, 0, &s, COMMIT, 4) < 0);
        b = good, s = ~0ull;
        check("decommit size", s, NtFreeVirtualMemory(SELF, &b, &s, DECOMMIT) < 0);
        b = good + 0x800, s = 0x1000;
        check("size good", s, NtAllocateVirtualMemory(SELF, &b, 0, &s, COMMIT, 4) == 0 && b == good && s == 0x2000);
    }
    if (run(4, "4 decommit\n"))
        for (int i = 0; i < NBAD; i++) {
            b = bad[i], s = 0x2000;
            check("decommit", bad[i], NtFreeVirtualMemory(SELF, &b, &s, DECOMMIT) < 0);
        }
    if (run(5, "5 protect\n")) {
        for (int i = 0; i < NBAD; i++) {
            b = bad[i], s = 0x2000;
            check("protect", bad[i], NtProtectVirtualMemory(SELF, &b, &s, 2, &old) < 0);
        }
        // From good memory to far past the end of the address space.
        b = good, s = 0xFFFF000000000000;
        check("protect size", s, NtProtectVirtualMemory(SELF, &b, &s, 2, &old) < 0);
        b = good, s = 0x4000;
        check("protect good", b, NtProtectVirtualMemory(SELF, &b, &s, 2, &old) == 0 && old == 4);
    }
    if (run(6, "6 views\n")) {
        H sec = 0;
        U64 max = 0x10000;
        check("section", 0, NtCreateSection(&sec, 0xF001F, 0, &max, 4, 0x8000000, 0) == 0);
        for (int i = 0; i < NBAD; i++) {
            b = bad[i], s = 0x2000;
            check("map", bad[i], NtMapViewOfSection(sec, SELF, &b, 0, 0, 0, &s, 2, 0, 4) < 0);
            check("unmap", bad[i], NtUnmapViewOfSection(SELF, bad[i]) < 0);
        }
        U64 off = 0x10000 - 0x1000;
        b = 0, s = 0xFFFFFFFFFFFFF000;
        check("map size", s, NtMapViewOfSection(sec, SELF, &b, 0, 0, &off, &s, 2, 0, 4) < 0);
        b = 0, s = 0;
        check("map good", 0, NtMapViewOfSection(sec, SELF, &b, 0, 0, 0, &s, 2, 0, 4) == 0);
        *(volatile U32 *)b = 1;
        check("unmap good", b, NtUnmapViewOfSection(SELF, b) == 0);
    }
    // VEILOS keeps the kernel's own memory in the low 4 GiB, and has an old
    // VirtualAlloc call by number: neither is a test on Windows.
    if (GetProcAddress(GetModuleHandleA("ntdll.dll"), "VeilDebugPrint") || only >= 7) {
        if (run(7, "7 low kernel memory\n")) {
            b = 0x200000, s = 0x2000;
            check("low commit", b, NtAllocateVirtualMemory(SELF, &b, 0, &s, COMMIT, 4) < 0);
            b = 0x200000, s = 0x2000;
            check("low decommit", b, NtFreeVirtualMemory(SELF, &b, &s, DECOMMIT) < 0);
        }
        if (run(8, "8 call 0x1010\n"))
            for (int i = 0; i < NBAD; i++) {
                register U64 r10 __asm__("r10") = bad[i];
                register U64 r8 __asm__("r8") = 0x1000;
                register U64 r9 __asm__("r9") = 4;
                U64 r = 0x1010;
                __asm__ volatile("syscall" : "+a"(r), "+r"(r10), "+r"(r8), "+r"(r9) : "d"(0x2000ull) : "rcx", "r11", "memory", "cc");
                check("0x1010", bad[i], r == 0 || (int)r < 0);
            }
    }
    // Good memory at odd addresses, and none at all for nothing: x86 has no
    // objection, so neither may the kernel.
    if (run(10, "10 odd addresses\n")) {
        static U64 room[64];
        char *odd = (char *)room + 1;
        U32 wrote = 7;
        H h = 0, f;
        check("event at one", 0, NtCreateEvent(odd, 0x1F0003, 0, 0, 0) == 0);
        for (int i = 0; i < 8; i++) ((char *)&h)[i] = odd[i];
        check("... its handle", (U64)h, NtSetEvent(h, odd + 16) == 0 && NtClose(h) == 0);
        check("answer at one", 0, NtQueryInformationProcess(SELF, 0, odd, 48, odd + 64) == 0);
        check("attributes at one", 0, NtOpenProcess(odd + 8, 0x400, odd + 100, odd + 200) < 0);
        // DELETE_ON_CLOSE.
        f = CreateFileW(L"C:\\home\\rig\\ptr1.tmp", 0x40010000, 0, 0, 2, 0x04000000, 0);
        check("a file", (U64)f, f != (H)-1);
        check("write nothing", 0, WriteFile(f, 0, 0, &wrote, 0) && wrote == 0);
        NtClose(f);
    }
    if (run(9, "9 fault\n")) {
        AddVectoredExceptionHandler(1, on_fault);
        U64 v = *(volatile U64 *)0xAAAAAAAAAAAAAAAA;
        check("no fault", v, 0);
    }
    finish();
    return 0;
}
