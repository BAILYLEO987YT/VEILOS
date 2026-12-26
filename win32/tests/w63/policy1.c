// Mitigation policies (BROWSER_DESIGN.md, B6): what a program gives up for
// good. policy1: each is tried before it's on and after, in a child of its own,
// or in one that's started with it; one that isn't kept is refused. And a
// program lists its own handles. No C runtime and no SDK (build.sh).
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
IMP U32 GetLastError(void);
IMP void SetLastError(U32);
IMP W *GetCommandLineW(void);
IMP U32 GetModuleFileNameW(H, W *, U32);
IMP H LoadLibraryW(const W *);
IMP H LoadLibraryExW(const W *, H, U32);
IMP H GetModuleHandleW(const W *);
IMP int SetDefaultDllDirectories(U32);
IMP int CopyFileW(const W *, const W *, int);
IMP int DeleteFileW(const W *);
IMP void *VirtualAlloc(void *, U64, U32, U32);
IMP int VirtualProtect(void *, U64, U32, U32 *);
IMP H CreateFileMappingW(H, void *, U32, U32, U32, const W *);
IMP void *MapViewOfFile(H, U32, U32, U32, U64);
IMP int CloseHandle(H);
IMP H CreateEventW(void *, int, int, const W *);
IMP int SetEvent(H);
IMP U32 WaitForSingleObject(H, U32);
IMP int GetExitCodeProcess(H, U32 *);
IMP int TerminateProcess(H, U32);
IMP int CreateProcessW(const W *, W *, void *, void *, int, U32, void *, const W *, void *, void *);
IMP int InitializeProcThreadAttributeList(void *, U32, U32, U64 *);
IMP int UpdateProcThreadAttribute(void *, U32, U64, const void *, U64, void *, U64 *);
IMP int SetProcessMitigationPolicy(U32, const void *, U64);
IMP int GetProcessMitigationPolicy(H, U32, void *, U64);
IMP void *AddVectoredExceptionHandler(U32, long (*)(void **));
IMP H GetProcessHeap(void);
IMP void *HeapAlloc(H, U32, U64);
IMP int HeapFree(H, U32, void *);
IMP int HeapSetInformation(H, U32, void *, U64);
IMP H CreateDesktopW(const W *, void *, void *, U32, U32, void *);
IMP H GetProcessWindowStation(void);
IMP H CreateFileW(const W *, U32, U32, void *, U32, U32, H);
IMP int DuplicateHandle(H, H, H, H *, U32, int, U32);
IMP int WriteProcessMemory(H, void *, const void *, U64, U64 *);
IMP void *GetProcAddress(H, const char *);
IMP int NtCreateSection(H *, U32, void *, void *, U32, U32, H);
IMP int NtMapViewOfSection(H, H, void **, U64, U64, void *, U64 *, U32, U32, U32);
IMP int NtQuerySection(H, U32, void *, U64, U64 *);
IMP int NtQueryInformationProcess(H, U32, void *, U32, U32 *);
IMP int AddFontResourceExW(const W *, U32, void *);

static int failed;
int _fltused;
void *memset(void *d, int c, U64 n) { U8 *p = d; while (n--) *p++ = c; return d; }
static const char *who = "parent";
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

enum { DEP, ASLR, DYNAMIC, HANDLES, CALLS, EXTENSIONS = 6, FLOW, SIGNATURES, FONTS, IMAGES, CHILDREN = 13, BRANCHES };
static int set(U32 policy, U32 flags) { SetLastError(0); return SetProcessMitigationPolicy(policy, &flags, 4); }
static U32 is(U32 policy) { U32 f[2] = {0x55, 0}; return GetProcessMitigationPolicy(ME, policy, f, policy ? 4 : 8) ? f[0] : ~0u; }

static W self[300];
static U32 run(W mode, U32 flags, void *list, U32 *error) {
    static W line[] = L"policy1 ?";
    U64 startup[14], s[3]; U32 code = ~0u;
    line[8] = mode;
    memset(startup, 0, sizeof startup);
    *(U32 *)startup = list ? 112 : 104; startup[13] = (U64)list;
    if (!CreateProcessW(self, line, 0, 0, 1, flags | (list ? 0x80000 : 0), 0, 0, startup, s)) { if (error) *error = GetLastError(); return ~0u; }
    if (error) *error = 0;
    if (WaitForSingleObject((H)s[0], 30000)) TerminateProcess((H)s[0], 99);
    GetExitCodeProcess((H)s[0], &code);
    CloseHandle((H)s[0]); CloseHandle((H)s[1]);
    return code;
}

#define LIB L"C:\\home\\rig\\w1lib.dll"
#define DEP_DLL L"C:\\home\\rig\\w1dep.dll"
#define DLL L"C:\\home\\rig\\policy1.dll"
static int executable(void) { return VirtualAlloc(0, 4096, 0x3000, 0x20) != 0; }
static volatile U32 raised;
static long handler(void **p) {
    U32 code = *(U32 *)p[0];
    if (code != 0xC0000008) return 0;
    raised++;
    return -1; // go on
}

// An image's section of `path`, as Windows' loader (and Chromium) makes one.
static int image_section(const W *path, U32 file_access, H *section) {
    H file = CreateFileW(path, file_access, 5, 0, 3, 0, 0);
    *section = 0;
    if (file == (H)-1) return -1;
    int s = NtCreateSection(section, 0xD, 0, 0, 0x10, 0x1000000, file);
    CloseHandle(file);
    return s;
}
// What NtCreateSection is made to do: give the one there is, as Chromium's
// sandbox does with one the browser made.
static H given;
static int gives_section(H *out, U32 access, void *attrs, void *size, U32 protect, U32 kind, H file) {
    if (kind != 0x1000000 || protect != 0x10 || attrs || size || !(access & 8)) return 0xC00000BB;
    return DuplicateHandle(ME, given, ME, out, 0, 0, 2) ? 0 : 0xC0000022; // as it is
}
static void signatures(void) {
    H section, other; U64 basic[3] = {0}, size = 0; U32 n; void *view = 0;
    check("an image's section", !image_section(DLL, 0x20, &given), 0);
    check("... is one", !NtQuerySection(given, 0, basic, 24, 0) && basic[1] >> 24 & 1 && basic[2] >= 4096, basic[1]);
    n = NtMapViewOfSection(given, ME, &view, 0, 0, 0, &size, 1, 0, 2);
    check("... and has views", n == 0x40000003 && size == basic[2] && ((char *)view)[0] == 'M', n); // STATUS_IMAGE_NOT_AT_BASE
    check("not from a file opened to read", (U32)image_section(DLL, 0x80000000, &section) == 0xC0000022, 0);
    check("nor of what's no image", (U32)image_section(L"C:\\FONTS\\PDF\\LiberationSans-Regular.ttf", 0x20, &section) == 0xC000007B, 0);
    H file = CreateFileW(DLL, 0x40000000, 7, 0, 3, 0, 0);
    check("its file stays as it is", file == (H)-1 || !WriteFile(file, "x", 1, &n, 0), GetLastError());
    CloseHandle(file);
    check("turn it on", set(SIGNATURES, 1), GetLastError());
    check("not the user's DLL", !LoadLibraryW(DLL) && GetLastError() == 577, GetLastError());
    check("nor its section", (U32)image_section(DLL, 0x20, &section) == 0xC0000428, 0);
    check("the system's", LoadLibraryW(L"winspool.drv") != 0 && !image_section(L"C:\\system\\version.dll", 0x20, &section), GetLastError());
    // Loading by a section that was given.
    U8 jump[12] = {0x48, 0xB8}; U64 to = (U64)gives_section, wrote = 0;
    for (int i = 0; i < 8; i++) jump[2 + i] = (U8)(to >> 8 * i);
    jump[10] = 0xFF; jump[11] = 0xE0; // mov rax, to; jmp rax
    check("write to the stub", WriteProcessMemory(ME, GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "NtCreateSection"), jump, 12, &wrote) && wrote == 12, GetLastError());
    DuplicateHandle(ME, given, ME, &other, 5, 0, 0);
    section = given; given = other;
    check("not by one that doesn't let it run", !LoadLibraryW(DLL), 0);
    given = CreateEventW(0, 1, 0, 0);
    check("nor by something else", !LoadLibraryW(DLL), 0);
    given = section;
    check("the user's, by its section", LoadLibraryW(DLL) != 0, GetLastError());
    check("... there it is", GetModuleHandleW(L"policy1.dll") != 0, GetLastError());
    check("another isn't by that", LoadLibraryW(LIB) == GetModuleHandleW(L"policy1.dll") && !GetModuleHandleW(L"w1lib.dll"), 0);
}

static void dynamic(int already) {
    U32 old; void *data = VirtualAlloc(0, 4096, 0x3000, 4);
    H mapping = CreateFileMappingW(ME, 0, 0x40, 0, 4096, 0);
    if (!already) {
        check("code before", executable(), GetLastError());
        check("turn it on", set(DYNAMIC, 1), GetLastError());
    }
    check("it's on", is(DYNAMIC) == 1, is(DYNAMIC));
    check("no code allocated", !executable() && GetLastError() == 1655, GetLastError());
    check("... writable or not", !VirtualAlloc(0, 4096, 0x3000, 0x40), 0);
    check("no data made code", !VirtualProtect(data, 4096, 0x20, &old) && GetLastError() == 1655, GetLastError());
    check("no code changed", !VirtualProtect((void *)((U64)dynamic & ~0xFFFull), 4096, 0x40, &old), 0);
    check("no code mapped", !mapping || !MapViewOfFile(mapping, 0x24, 0, 0, 0), 0);
    check("data as before", VirtualAlloc(0, 4096, 0x3000, 4) != 0, GetLastError());
    check("DLLs as before", LoadLibraryW(L"version.dll") != 0, GetLastError());
    check("not off again", !set(DYNAMIC, 0) && GetLastError() == 5, GetLastError());
    check("... it isn't", is(DYNAMIC) == 1, is(DYNAMIC));
}

void start(void) {
    const W *c = GetCommandLineW();
    GetModuleFileNameW(0, self, 300);
    while (*c && *c != ' ') c++;
    while (*c == ' ') c++;
    U32 e, code; H h;
    switch (*c) {
    case 'd': who = "code"; dynamic(0); break;
    case 'D': who = "code, from the start"; dynamic(1);
        check("no programs either", run('x', 0, 0, &e) == ~0u && e == 5, e);
        check("... which it's told", is(CHILDREN) == 1, is(CHILDREN)); break;
    case 'h':
        who = "handles";
        AddVectoredExceptionHandler(1, handler);
        check("close nothing", !CloseHandle((H)0x77770) && GetLastError() == 6 && !raised, raised);
        check("turn it on", set(HANDLES, 3), GetLastError());
        CloseHandle((H)0x77770);
        check("closing nothing is an exception", raised == 1, raised);
        SetEvent((H)0x77774);
        check("setting it is", raised == 2, raised);
        h = CreateEventW(0, 1, 0, 0);
        check("a real one isn't", SetEvent(h) && WaitForSingleObject(h, 0) == 0 && CloseHandle(h) && raised == 2, raised);
        CloseHandle(h);
        check("closing it twice is", raised == 3, raised);
        WaitForSingleObject(ME, 0);
        check("this process isn't", raised == 3, raised);
        break;
    case 'c':
        who = "calls";
        check("a desktop before", CreateDesktopW(L"policy1", 0, 0, 0, 0x1FF, 0) != 0, GetLastError());
        check("turn it on", set(CALLS, 1), GetLastError());
        check("no desktop", !CreateDesktopW(L"policy1b", 0, 0, 0, 0x1FF, 0), 0);
        check("no window station", !GetProcessWindowStation(), 0);
        break;
    case 's':
        who = "signatures";
        signatures();
        break;
    case 'S': who = "signatures before"; check("the user's DLL", LoadLibraryW(DLL) != 0, GetLastError()); break;
    case 'p':
        who = "programs";
        check("one before", run('x', 0, 0, &e) == 5, e);
        check("turn it on", set(CHILDREN, 1), GetLastError());
        check("none", run('x', 0, 0, &e) == ~0u && e == 5, e);
        break;
    case 'f':
        who = "fonts";
        check("one before", AddFontResourceExW(L"C:\\FONTS\\PDF\\LiberationSans-Regular.ttf", 0x10, 0) > 0, GetLastError());
        check("turn it on", set(FONTS, 1), GetLastError());
        check("none", AddFontResourceExW(L"C:\\FONTS\\PDF\\LiberationMono-Regular.ttf", 0x10, 0) == 0, 0);
        break;
    case 't': {
        void *p = HeapAlloc(GetProcessHeap(), 0, 100);
        HeapFree(GetProcessHeap(), 0, p);
        check("a block twice, before", !HeapFree(GetProcessHeap(), 0, p), 0);
        HeapSetInformation(0, 1, 0, 0);
        HeapFree(GetProcessHeap(), 0, p);
        ExitProcess(1); // It should have ended there.
    }
    case 'l': { // w1dep.dll is beside this program, and w1lib.dll needs it.
        who = "folders";
        check("the user's folders and the system's", SetDefaultDllDirectories(0xC00), GetLastError());
        check("not from the program's", !LoadLibraryW(L"w1dep.dll") && GetLastError() == 126, GetLastError());
        check("nor by a path where it isn't", !LoadLibraryW(L"C:\\system\\w1dep.dll"), 0);
        check("from the system's", LoadLibraryW(L"winspool.drv") != 0, GetLastError());
        check("unless it's asked for", LoadLibraryExW(L"w1dep.dll", 0, 0x200) != 0, GetLastError());
        break;
    }
    case 'L':
        who = "folders, each time";
        check("the system's only", !LoadLibraryExW(L"w1dep.dll", 0, 0x800) && GetLastError() == 126, GetLastError());
        check("not the system's", !LoadLibraryExW(L"winspool.drv", 0, 0x200) && GetLastError() == 126, GetLastError());
        // What a program made of its own pages stays as other DLLs come in.
        static const volatile U8 constant[1] = {7}; U32 old;
        VirtualProtect((void *)constant, 1, 4, &old);
        check("another DLL", LoadLibraryW(L"winspool.drv") != 0, GetLastError());
        check("... leaves protections be", VirtualProtect((void *)constant, 1, old, &old) && old == 4, old);
        check("its own takes a path", !LoadLibraryExW(L"w1lib.dll", 0, 0x900) && GetLastError() == 87, GetLastError());
        check("its own", LoadLibraryExW(LIB, 0, 0x900) != 0, GetLastError());
        GetModuleFileNameW(GetModuleHandleW(L"w1dep.dll"), self, 300);
        check("what it needs is from there", self[3] == 'h' && self[4] == 'o', self[3]);
        break;
    case 'x': ExitProcess(5);
    }
    if (*c) ExitProcess(failed != 0);

    CopyFileW(L"C:\\system\\winspool.drv", DLL, 0);
    CopyFileW(L"C:\\tests\\w1lib.dll", LIB, 0);
    CopyFileW(L"C:\\tests\\w1dep.dll", DEP_DLL, 0);
    static const struct { W mode; const char *name; } EACH[] = {{'d', "code"}, {'h', "handles"}, {'c', "calls"}, {'S', "signatures before"}, {'s', "signatures"}, {'p', "programs"}, {'f', "fonts"}, {'l', "folders"}, {'L', "folders, each time"}};
    for (int i = 0; i < 9; i++) { code = run(EACH[i].mode, 0, 0, &e); check(EACH[i].name, code == 0, (U64)e << 32 | code); }
    code = run('t', 0, 0, &e);
    check("a damaged heap ends it", code == 0xC0000374, code);
    DeleteFileW(DLL); DeleteFileW(LIB); DeleteFileW(DEP_DLL);

    // From the start: PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY and
    // _CHILD_PROCESS_POLICY.
    U64 list[32], size = sizeof list, bits[2] = {1ull << 36 | 1 << 16 | 1 << 20, 0}; U32 none = 1;
    InitializeProcThreadAttributeList(list, 2, 0, &size);
    check("give policies", UpdateProcThreadAttribute(list, 0, 0x20007, bits, 16, 0, 0) && UpdateProcThreadAttribute(list, 0, 0x2000E, &none, 4, 0, 0), GetLastError());
    code = run('D', 0, list, &e);
    check("a program started with them", code == 0, (U64)e << 32 | code);
    // Control flow guard isn't kept.
    bits[0] = 1ull << 40; size = sizeof list;
    InitializeProcThreadAttributeList(list, 1, 0, &size);
    UpdateProcThreadAttribute(list, 0, 0x20007, bits, 16, 0, 0);
    check("one that isn't kept is refused", run('x', 0, list, &e) == ~0u && e == 50, e);
    U64 mask[2] = {1, 1};
    check("which there are", GetProcessMitigationPolicy(ME, 5, mask, 16) && mask[0] >> 36 & 1 && !(mask[0] >> 40 & 1) && !mask[1], mask[0]);
    size = sizeof list;
    InitializeProcThreadAttributeList(list, 1, 0, &size);
    check("so is an attribute", !UpdateProcThreadAttribute(list, 0, 0x20010, bits, 16, 0, 0) && GetLastError() == 50, GetLastError());
    check("and setting it later", !set(FLOW, 1) && GetLastError() == 50, GetLastError());
    check("or a kind of one", !set(CALLS, 3) && GetLastError() == 50, GetLastError());
    check("data is never code", is(DEP) == 1, is(DEP));
    check("nothing else is on", !is(DYNAMIC) && !is(HANDLES) && !is(CALLS) && !is(BRANCHES), 0);
    check("extension points, which there are none of", set(EXTENSIONS, 1) && is(EXTENSIONS) == 1, GetLastError());
    check("this program still has it all", executable() && run('x', 0, 0, &e) == 5, e);

    // Its handles.
    static U64 info[2048]; static U32 table[2048]; U32 needed = 0, found = 0;
    h = CreateEventW(0, 1, 0, 0);
    check("ProcessHandleInformation", !NtQueryInformationProcess(ME, 51, info, sizeof info, &needed), needed);
    for (U64 i = 0; i < info[0] && i < 400; i++) if (info[2 + i * 5] == (U64)h) found = (U32)info[2 + i * 5 + 3];
    check("... has one, and its access", found == 0x1F0003, found);
    check("... or says how much it takes", (U32)NtQueryInformationProcess(ME, 51, info, 16, &needed) == 0xC0000004 && needed > 56, needed);
    found = 0;
    check("ProcessHandleTable", !NtQueryInformationProcess(ME, 58, table, sizeof table, &needed), needed);
    for (U32 i = 0; i < needed / 4; i++) found += table[i] == (U32)(U64)h;
    check("... has it once", found == 1, found);

    out(failed ? "policy1: FAILED\n" : "policy1: all passed\n");
    ExitProcess(failed != 0);
}
