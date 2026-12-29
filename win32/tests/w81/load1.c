// Whose turn it is while a program loads a large DLL, starts a program, or
// ends. The first two are one system call each, and a thread in one keeps its
// CPU, as does the last thread of a program that ends: VEILOS used to do all
// of it in one go, and a time-critical thread (one that plays sound) had no
// turn meanwhile. The DLL is made here, as large in memory as Chromium's
// chrome.dll, with as many relocations; a path as argument loads that one
// instead, and "end PATH" only does so in the program that ends.
// (How long things take is no promise of Windows', so it's a test of VEILOS.)
// No C runtime of its own and no SDK, so it builds anywhere with clang (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef unsigned char U8;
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
IMP H CreateFileW(const W *, U32, U32, void *, U32, U32, H);
IMP int CloseHandle(H);
IMP int DeleteFileW(const W *);
IMP U32 GetTempPathW(U32, W *);
IMP H LoadLibraryExW(const W *, H, U32);
IMP H GetModuleHandleA(const char *);
IMP void *GetProcAddress(H, const char *);
IMP int FreeLibrary(H);
IMP void *VirtualAlloc(void *, U64, U32, U32);
IMP W *GetCommandLineW(void);
IMP U32 GetModuleFileNameW(H, W *, U32);
IMP int CreateProcessW(const W *, W *, void *, void *, int, U32, void *, const W *, void *, void *);
IMP int GetExitCodeProcess(H, U32 *);
IMP U32 ResumeThread(H);
IMP H CreateEventW(void *, int, int, const W *);
IMP int SetEvent(H);

static int failed;
static U64 per_ms;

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

// -----| the time-critical thread |-----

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

// Its longest wait since this was last asked.
static U64 waited(void) {
    Sleep(5);
    U64 l = longest;
    longest = 0;
    return l;
}

// -----| a large DLL |-----

#define PAGE 0x1000
#define DATA_PAGES 90000                    // zeros, not in the file
#define ENTRIES 12                          // relocations on each of its pages
#define BLOCK (8 + 2 * ENTRIES)
#define ADDRESSES 0xF00                     // where on the page those are
#define FIRST_DATA (2 * PAGE)
#define RELOC_RVA (FIRST_DATA + DATA_PAGES * (U64)PAGE)
#define RELOC_SIZE ((1 + DATA_PAGES) * BLOCK)
#define UP(x, to) (((x) + (to) - 1) & ~(U64)((to) - 1))
#define BASE 0x180000000ull

static void put(U8 *at, U64 v, int bytes) {
    for (int i = 0; i < bytes; i++) at[i] = (U8)(v >> 8 * i);
}

static void text(U8 *at, const char *s) {
    while (*s) *at++ = (U8)*s++;
}

static void section(U8 *at, const char *name, U64 vsize, U64 rva, U64 raw, U64 from, U32 flags) {
    text(at, name);
    put(at + 8, vsize, 4), put(at + 12, rva, 4), put(at + 16, raw, 4), put(at + 20, from, 4), put(at + 36, flags, 4);
}

// What it imports: a DLL and a function each.
static const char *const wants[][2] = {
    {"kernel32.dll", "Sleep"}, {"user32.dll", "GetMessageW"}, {"gdi32.dll", "CreateDCW"},
    {"advapi32.dll", "RegOpenKeyExW"}, {"ole32.dll", "CoInitializeEx"}, {"shell32.dll", "ShellExecuteW"},
};
#define WANTS (sizeof wants / sizeof *wants)

static int make(const W *path) {
    U64 size = 2 * PAGE + UP(RELOC_SIZE, 0x200);
    U8 *f = VirtualAlloc(0, size, 0x3000, 4);
    if (!f) return 0;
    text(f, "MZ"), put(f + 0x3C, 0x40, 4);
    U8 *pe = f + 0x40, *opt = pe + 24, *sec = opt + 240;
    text(pe, "PE");
    put(pe + 4, 0x8664, 2), put(pe + 6, 3, 2), put(pe + 20, 240, 2), put(pe + 22, 0x2022, 2);
    put(opt, 0x20B, 2), put(opt + 24, BASE, 8);
    put(opt + 32, PAGE, 4), put(opt + 36, 0x200, 4), put(opt + 40, 6, 2), put(opt + 48, 6, 2);
    put(opt + 56, RELOC_RVA + UP(RELOC_SIZE, PAGE), 4), put(opt + 60, PAGE, 4);
    put(opt + 68, 3, 2), put(opt + 70, 0x160, 2);
    put(opt + 72, 1 << 20, 8), put(opt + 80, PAGE, 8), put(opt + 88, 1 << 20, 8), put(opt + 96, PAGE, 8);
    put(opt + 108, 16, 4);
    put(opt + 112 + 1 * 8, PAGE, 4), put(opt + 116 + 1 * 8, (WANTS + 1) * 20, 4);
    put(opt + 112 + 5 * 8, RELOC_RVA, 4), put(opt + 116 + 5 * 8, RELOC_SIZE, 4);
    section(sec, ".idata", PAGE, PAGE, PAGE, PAGE, 0xC0000040);
    section(sec + 40, ".data", DATA_PAGES * (U64)PAGE, FIRST_DATA, 0, 0, 0xC0000080);
    section(sec + 80, ".reloc", RELOC_SIZE, RELOC_RVA, UP(RELOC_SIZE, 0x200), 2 * PAGE, 0x42000040);
    // Its imports, on a page of their own: for each DLL a list of one, the
    // place its address goes, and the names.
    for (U32 i = 0; i < WANTS; i++) {
        U8 *d = f + PAGE + i * 20;
        U32 at = 0x200 + i * 0x80;
        put(d, PAGE + at, 4), put(d + 12, PAGE + at + 0x20, 4), put(d + 16, PAGE + at + 0x10, 4);
        put(f + PAGE + at, PAGE + at + 0x40, 8), put(f + PAGE + at + 0x10, PAGE + at + 0x40, 8);
        text(f + PAGE + at + 0x20, wants[i][0]), text(f + PAGE + at + 0x42, wants[i][1]);
    }
    // Addresses at the end of that page, to be moved with the image; and
    // relocations for every page after it, as a large program has.
    for (int e = 0; e < ENTRIES; e++) put(f + PAGE + ADDRESSES + e * 8, BASE + e, 8);
    for (U64 i = 0; i <= DATA_PAGES; i++) {
        U8 *b = f + 2 * PAGE + i * BLOCK;
        put(b, PAGE + i * PAGE, 4), put(b + 4, BLOCK, 4);
        for (int e = 0; e < ENTRIES; e++) put(b + 8 + e * 2, 10 << 12 | (ADDRESSES + e * 8), 2);
    }
    H h = CreateFileW(path, 0x40000000, 0, 0, 2, 0x80, 0);
    if (h == (H)-1) return 0;
    U32 done = 0;
    int ok = 1;
    for (U64 at = 0; at < size && ok; at += done) {
        U32 n = size - at < 0x10000 ? (U32)(size - at) : 0x10000;
        ok = WriteFile(h, f + at, n, &done, 0) && done == n;
    }
    CloseHandle(h);
    return ok;
}

// Makes the DLL under this name; its path.
static void make_as(const W *name, W *path) {
    U32 n = GetTempPathW(260, path);
    for (; (path[n] = *name); name++) n++;
    U64 t = now();
    int made = make(path);
    check("a large DLL is made", made, now() - t, " ms");
}

static void load(const W *given) {
    static W path[300];
    if (!given) make_as(L"load1.dll", path), given = path;
    waited();
    U64 t = now();
    H m = LoadLibraryExW(given, 0, 8);
    t = now() - t;
    U64 l = waited();
    check("it's loaded", m != 0, t, " ms");
    if (given == path && m) {
        U8 *b = (U8 *)m;
        int bound = 1;
        for (U32 i = 0; i < WANTS; i++)
            bound &= *(void **)(b + PAGE + 0x210 + i * 0x80) == GetProcAddress(GetModuleHandleA(wants[i][0]), wants[i][1]);
        check("what it imports is there", bound, WANTS, " functions");
        int moved = m != (H)BASE, zeros = 1;
        for (U32 e = 0; e < ENTRIES; e++) moved &= *(U64 *)(b + PAGE + ADDRESSES + e * 8) == (U64)m + e;
        check("its addresses are moved with it", moved, ENTRIES, " addresses");
        for (U64 i = 0; i < DATA_PAGES; i += 999) {
            U64 *p = (U64 *)(b + FIRST_DATA + i * PAGE);
            zeros &= p[0] == 0, p[0] = i, zeros &= p[0] == i;
        }
        check("its data is there, and can be written", zeros, DATA_PAGES, " pages");
        FreeLibrary(m);
        DeleteFileW(path);
    }
    check("a time-critical thread goes on meanwhile", l < 20, l, " ms at the longest without a turn");
}

// -----| a program |-----

static void start_one(void) {
    static W self[300], line[] = L"x child";
    static U32 info[26] = {104};
    static struct { H process, thread; U32 pid, tid; } p;
    GetModuleFileNameW(0, self, 300);
    U64 most = 0, t = now();
    U32 code = 0;
    int ok = 1;
    for (int i = 0; i < 5 && ok; i++) {
        waited();
        // Suspended, so that neither its run nor its end counts.
        ok = CreateProcessW(self, line, 0, 0, 0, 4, 0, 0, info, &p);
        U64 l = waited();
        if (l > most) most = l;
        if (!ok) break;
        ok = ResumeThread(p.thread) == 1 && !WaitForSingleObject(p.process, 10000) && GetExitCodeProcess(p.process, &code) && code == 7;
        CloseHandle(p.process), CloseHandle(p.thread);
    }
    check("a program runs, five times", ok, now() - t, " ms");
    check("a time-critical thread goes on meanwhile", most < 20, most, " ms at the longest without a turn");
}

// -----| a program that ends |-----

#define USED_PAGES 25600                    // 100 MB of its own
#define LINES 900                           // in a console of its own

static H event(const W *name) {
    return CreateEventW(0, 0, 0, name);
}

// The program: it has a large DLL and memory of its own, and ends when told.
static void end_when_told(const W *path) {
    if (!LoadLibraryExW(path, 0, 8)) ExitProcess(1);
    U8 *m = VirtualAlloc(0, USED_PAGES * (U64)PAGE, 0x3000, 4);
    if (!m) ExitProcess(2);
    for (U64 i = 0; i < USED_PAGES; i++) m[i * PAGE] = 1;
    static char lines[LINES * 2 + 1];
    for (int i = 0; i < LINES; i++) lines[i * 2] = '.', lines[i * 2 + 1] = '\n';
    out(lines);
    SetEvent(event(L"load1-ready"));
    WaitForSingleObject(event(L"load1-end"), 20000);
    ExitProcess(7);
}

static void end_one(const W *given) {
    static W self[300], line[340] = L"x ends ", path[300];
    static U32 info[26] = {104};
    static struct { H process, thread; U32 pid, tid; } p;
    // One of its own, so that what's kept of the DLL goes with the program.
    if (!given) make_as(L"load2.dll", path);
    const W *from = given ? given : path;
    for (int i = 0; (line[7 + i] = from[i]); i++) {}
    H ready = event(L"load1-ready"), end = event(L"load1-end");
    GetModuleFileNameW(0, self, 300);
    int ok = CreateProcessW(self, line, 0, 0, 0, 0x10, 0, 0, info, &p);
    ok = ok && !WaitForSingleObject(ready, 20000);
    waited();
    U64 t = now();
    U32 code = 0;
    SetEvent(end);
    ok = ok && !WaitForSingleObject(p.process, 10000) && GetExitCodeProcess(p.process, &code) && code == 7;
    t = now() - t;
    U64 l = waited();
    check("a program with a large DLL and 100 MB ends", ok, t, " ms");
    check("a time-critical thread goes on meanwhile", l < 20, l, " ms at the longest without a turn");
    if (!given) DeleteFileW(path);
}

// The rest of `a` if it begins with `word`.
static W *after(W *a, const W *word) {
    while (*word) if (*a++ != *word++) return 0;
    return a;
}

void start(void) {
    U64 f;
    QueryPerformanceFrequency(&f);
    per_ms = f / 1000;
    W *a = GetCommandLineW();
    int quoted = 0;
    for (; *a && (*a != ' ' || quoted); a++) quoted ^= *a == '"';
    while (*a == ' ') a++;
    W *rest;
    if ((rest = after(a, L"child")) && !*rest) ExitProcess(7);
    if ((rest = after(a, L"ends "))) end_when_told(rest);
    H t = CreateThread(0, 0, ticks, 0, 0, 0);
    SetThreadPriority(t, 15);
    Sleep(100);
    if ((rest = after(a, L"end "))) {
        end_one(rest);
    } else {
        load(*a ? a : 0);
        start_one();
        if (!*a) end_one(0);
    }
    stop = 1;
    WaitForSingleObject(t, 5000);
    out(failed ? "load1: FAILED\n" : "load1: all passed\n");
    ExitProcess(failed);
}
