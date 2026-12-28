// Another process's memory once it has ended, while there's still a handle to
// it: every call that works in another's memory says it can't, and VEILOS goes
// on. (Its page tables are gone; using them stopped the machine.)
// "gone1 wait" is the other process, "gone1 race" ends some while they're
// being read. No C runtime and no SDK (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef unsigned short W;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP U32 GetLastError(void);
IMP int CloseHandle(H);
IMP W *GetCommandLineW(void);
IMP U32 GetModuleFileNameW(H, W *, U32);
IMP H GetModuleHandleW(const W *);
IMP int CreateProcessW(const W *, W *, void *, void *, int, U32, void *, const W *, void *, void *);
IMP U32 WaitForSingleObject(H, U32);
IMP int TerminateProcess(H, U32);
IMP H CreateThread(void *, U64, U32 (*)(void *), void *, U32, U32 *);
IMP H CreateRemoteThread(H, void *, U64, void *, void *, U32, U32 *);
IMP H CreateFileMappingW(H, void *, U32, U32, U32, const W *);
IMP int ReadProcessMemory(H, const void *, void *, U64, U64 *);
IMP int WriteProcessMemory(H, void *, const void *, U64, U64 *);
IMP void *VirtualAllocEx(H, void *, U64, U32, U32);
IMP int VirtualFreeEx(H, void *, U64, U32);
IMP int VirtualProtectEx(H, void *, U64, U32, U32 *);
IMP U64 VirtualQueryEx(H, const void *, void *, U64);
IMP void *MapViewOfFile3(H, H, void *, U64, U64, U32, U32, void *, U32);
IMP int UnmapViewOfFile2(H, const void *, U32);
IMP int K32QueryWorkingSetEx(H, void *, U32);
IMP U32 K32GetMappedFileNameW(H, void *, W *, U32);
IMP void Sleep(U32);

static int failed;
void *memset(void *d, int c, U64 n) { U8 *p = d; while (n--) *p++ = c; return d; }
static void out(const char *s) { U32 n = 0, w; while (s[n]) n++; WriteFile(GetStdHandle((U32)-11), s, n, &w, 0); }
static void hex(U64 v) { char b[17]; int i = 16; b[16] = 0; do { b[--i] = "0123456789abcdef"[v & 15]; v >>= 4; } while (v); out(b + i); }
static void check_(const char *what, int ok, U64 got) {
    if (ok) return;
    failed++;
    out("FAIL "); out(what); out(" (got 0x"); hex(got); out(")\n");
}
#define check(what, ok, got) do { int ok_ = !!(ok); check_(what, ok_, (U64)(got)); } while (0)

static H another(H *thread) {
    static W self[300], line[] = L"gone1 wait"; static U8 si[104]; U64 pi[3] = {0};
    GetModuleFileNameW(0, self, 300); *(U32 *)si = 104;
    check("another process", CreateProcessW(self, line, 0, 0, 0, 0, 0, 0, si, pi), GetLastError());
    CloseHandle((H)pi[1]);
    return (H)pi[0];
}

static volatile H target; static volatile int over; static volatile U32 done;
static U32 reader(void *base) {
    U64 b[6], n;
    while (!over) {
        H p = target;
        if (p) ReadProcessMemory(p, base, b, 8, &n), VirtualQueryEx(p, base, b, 48), done++;
    }
    return 0;
}

void start(void) {
    const W *c = GetCommandLineW();
    while (*c && *c != ' ') c++;
    if (*c && c[1] == 'w') Sleep(60000), ExitProcess(0);

    U8 *base = (U8 *)GetModuleHandleW(L"ntdll.dll"); U8 mz[2] = {0}; U64 n, b[6]; U32 was; W name[100];
    H p = another(0), s = CreateFileMappingW((H)-1, 0, 4, 0, 0x1000, 0);
    void *its = VirtualAllocEx(p, 0, 0x1000, 0x3000, 4);
    check("read while it's there", ReadProcessMemory(p, base, mz, 2, &n) && mz[0] == 'M' && its, GetLastError());
    TerminateProcess(p, 7);
    WaitForSingleObject(p, 10000);
    Sleep(300); // all of it has gone
    out("ended\n");
    check("read", !ReadProcessMemory(p, base, mz, 2, &n), 0);
    check("write", !WriteProcessMemory(p, its, mz, 2, &n), 0);
    check("query", !VirtualQueryEx(p, base, b, 48), 0);
    check("allocate", !VirtualAllocEx(p, 0, 0x1000, 0x3000, 4), 0);
    check("protect", !VirtualProtectEx(p, its, 0x1000, 2, &was), 0);
    check("free", !VirtualFreeEx(p, its, 0, 0x8000), 0);
    check("map", !MapViewOfFile3(s, p, 0, 0, 0, 0, 4, 0, 0), 0);
    check("unmap", !UnmapViewOfFile2(p, its, 0), 0);
    b[0] = (U64)base, b[1] = 0;
    check("its working set", !K32QueryWorkingSetEx(p, b, 16) || !(b[1] & 1), b[1]);
    check("its files", !K32GetMappedFileNameW(p, base, name, 100), 0);
    check("a thread", !CreateRemoteThread(p, 0, 0, base, 0, 0, 0), 0);
    CloseHandle(p);

    // And as they end.
    H t = CreateThread(0, 0, reader, base, 0, 0), u = CreateThread(0, 0, reader, base, 0, 0);
    for (int i = 0; i < 20; i++) {
        H q = another(0);
        target = q;
        Sleep(20 + i);
        TerminateProcess(q, 0);
        WaitForSingleObject(q, 10000);
        Sleep(50);
        target = 0;
        Sleep(20);
        CloseHandle(q);
    }
    over = 1;
    WaitForSingleObject(t, 5000), WaitForSingleObject(u, 5000);
    check("read all along", done > 100, done);
    out(failed ? "gone1: FAILED\n" : "gone1: all passed\n");
    ExitProcess(failed != 0);
}
