// Views of files (BROWSER_DESIGN.md, B4): what's written by a view, by a
// handle or by another view is there for all of them at once, as SQLite and
// LevelDB need; and a picture whose pixels are in a file mapping, which is how
// Chromium's processes hand each other what a window shows.
// view1: every check. "view1 child NAME" is the other process.
typedef unsigned long long U64;
typedef unsigned int U32;
typedef int I32;
typedef unsigned short W;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)

IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP int ReadFile(H, void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP U32 GetLastError(void);
IMP void SetLastError(U32);
IMP int CloseHandle(H);
IMP H CreateFileW(const W *, U32, U32, void *, U32, U32, H);
IMP int DeleteFileW(const W *);
IMP U32 SetFilePointer(H, I32, I32 *, U32);
IMP int SetEndOfFile(H);
IMP U32 GetFileSize(H, U32 *);
IMP H CreateFileMappingW(H, void *, U32, U32, U32, const W *);
IMP H OpenFileMappingW(U32, int, const W *);
IMP U8 *MapViewOfFile(H, U32, U32, U32, U64);
IMP int FlushViewOfFile(const void *, U64);
IMP int UnmapViewOfFile(const void *);
IMP int VirtualProtect(void *, U64, U32, U32 *);
IMP int WriteProcessMemory(H, void *, const void *, U64, U64 *);
IMP int ReadProcessMemory(H, const void *, void *, U64, U64 *);
IMP H GetModuleHandleW(const W *);
IMP void *GetProcAddress(H, const char *);
IMP U32 GetEnvironmentVariableW(const W *, W *, U32);
IMP U32 GetModuleFileNameW(H, W *, U32);
IMP W *GetCommandLineW(void);
IMP int CreateProcessW(const W *, W *, void *, void *, int, U32, void *, const W *, void *, void *);
IMP U32 WaitForSingleObject(H, U32);
IMP int GetExitCodeProcess(H, U32 *);

IMP H CreateDIBSection(H, const void *, U32, void **, H, U32);
IMP H CreateCompatibleDC(H);
IMP H SelectObject(H, H);
IMP int DeleteObject(H);
IMP U32 SetPixel(H, int, int, U32);
IMP int GdiFlush(void);

#define NOFILE ((H)-1)
#define READ 4
#define WRITE 2
#define COPY 1

static int failed;
void *memset(void *d, int c, U64 n) { U8 *p = d; while (n--) *p++ = c; return d; }

static void out(const char *s) {
    U32 n = 0, w;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &w, 0);
}
static char *hex(char *p, U64 v) {
    for (int i = 60; i >= 0; i -= 4) if (v >> i || !i) *p++ = "0123456789abcdef"[v >> i & 15];
    return p;
}
static void check(const char *what, int ok, U64 got) {
    char b[160], *p = b;
    if (ok) return;
    failed++;
    for (const char *s = "FAIL "; *s;) *p++ = *s++;
    while (*what) *p++ = *what++;
    for (const char *s = ": got 0x"; *s;) *p++ = *s++;
    p = hex(p, got);
    *p++ = '\n';
    *p = 0;
    out(b);
}
static W *join(W *d, const W *s) { while (*s) *d++ = *s++; *d = 0; return d; }

static U8 page[5000];
static W path[300];

static void put(H f, U32 at, const char *s, U32 n) {
    U32 did = 0;
    SetFilePointer(f, at, 0, 0);
    check("a write", WriteFile(f, s, n, &did, 0) && did == n, GetLastError());
}
static int at(H f, U32 where, U8 c) {
    U32 did = 0;
    U8 b = 0;
    SetFilePointer(f, where, 0, 0);
    return ReadFile(f, &b, 1, &did, 0) && did == 1 && b == c;
}

static void files(void) {
    for (int i = 0; i < 5000; i++) page[i] = 'a';
    H f = CreateFileW(path, 0xC0000000, 7, 0, 2, 0x80, 0);
    H g = CreateFileW(path, 0x80000000, 7, 0, 3, 0x80, 0);
    H empty = CreateFileMappingW(f, 0, 2, 0, 0, 0);
    check("an empty file has nothing to map", !empty && GetLastError() == 1006, GetLastError());
    U32 did;
    WriteFile(f, page, 5000, &did, 0);

    H ro = CreateFileMappingW(g, 0, 2, 0, 0, 0), rw = CreateFileMappingW(f, 0, 4, 0, 0, 0);
    volatile U8 *r = MapViewOfFile(ro, READ, 0, 0, 0), *w = MapViewOfFile(rw, WRITE, 0, 0, 0), *c = MapViewOfFile(ro, COPY, 0, 0, 0);
    check("three views", r && w && c, GetLastError());
    if (!r || !w || !c) return;
    check("the file's bytes, then zeros", r[0] == 'a' && r[4999] == 'a' && r[5000] == 0, r[5000]);

    put(f, 10, "B", 1);
    check("a write shows in a view that has the page", r[10] == 'B' && w[10] == 'B', r[10]);
    put(f, 4094, "CDEF", 4);
    check("and over a page's edge", r[4095] == 'D' && r[4096] == 'E' && r[4097] == 'F', r[4096]);
    w[20] = 'G';
    check("a view's write shows in another", r[20] == 'G', r[20]);
    check("and to who reads the file, by either handle", at(f, 20, 'G') && at(g, 20, 'G'), 0);
    c[30] = 'H';
    check("a copy is its own", c[30] == 'H' && r[30] == 'a' && at(f, 30, 'a'), r[30]);

    check("no writing by a mapping to read", !MapViewOfFile(ro, WRITE, 0, 0, 0) && GetLastError() == 5, GetLastError());
    U64 n;
    check("nor by writing to this process", !WriteProcessMemory((H)-1, (void *)(r + 50), "x", 1, &n) && r[50] == 'a' && at(f, 50, 'a'), r[50]);
    check("one to write takes that", WriteProcessMemory((H)-1, (void *)(w + 60), "x", 1, &n) && r[60] == 'x', r[60]);
    check("a copy keeps it", WriteProcessMemory((H)-1, (void *)(c + 70), "x", 1, &n) && c[70] == 'x' && r[70] == 'a', r[70]);
    U32 old;
    check("nor by changing the view", !VirtualProtect((void *)r, 1, 4, &old), 0);
    check("a mapping to read isn't longer than its file", !CreateFileMappingW(g, 0, 2, 0, 9000, 0) && GetLastError() == 8, GetLastError());
    SetFilePointer(f, 100, 0, 0);
    check("a mapped file isn't cut short", !SetEndOfFile(f) && GetLastError() == 1224, GetLastError());
    check("nor emptied", CreateFileW(path, 0xC0000000, 7, 0, 5, 0x80, 0) == NOFILE && GetLastError() == 1224, GetLastError());
    put(f, 5000, "IJ", 2);
    check("one can get longer", GetFileSize(f, 0) == 5002 && r[5001] == 'J', r[5001]);
    H more = CreateFileMappingW(f, 0, 4, 0, 70000, 0);
    check("which a larger mapping does", more && GetFileSize(f, 0) == 70000, GetFileSize(f, 0));
    volatile U8 *m = MapViewOfFile(more, WRITE, 0, 65536, 10);
    check("a view from 64 KiB on", m && m[0] == 0, GetLastError());
    if (m) m[5] = 'K';
    check("in the right place", at(g, 65541, 'K'), 0);
    check("flushed", m && FlushViewOfFile((void *)m, 0), GetLastError());
    check("only a view is", !FlushViewOfFile(page, 0) && GetLastError() == 487, GetLastError());

    // Views outlive their mappings and handles.
    CloseHandle(ro), CloseHandle(rw), CloseHandle(more), CloseHandle(f);
    w[40] = 'L';
    check("a view with its handles closed", r[40] == 'L' && at(g, 40, 'L'), r[40]);
    UnmapViewOfFile((void *)w), UnmapViewOfFile((void *)r), UnmapViewOfFile((void *)c), UnmapViewOfFile((void *)m);
    check("the file with no views left", at(g, 40, 'L') && at(g, 20, 'G') && at(g, 65541, 'K') && at(g, 30, 'a'), 0);
    check("no view twice", !UnmapViewOfFile((void *)w) && GetLastError() == 487, GetLastError());
    CloseHandle(g);
    f = CreateFileW(path, 0xC0000000, 7, 0, 3, 0x80, 0);
    check("and opened again", at(f, 40, 'L') && at(f, 5001, 'J'), 0);
    SetFilePointer(f, 100, 0, 0);
    check("cut short once it isn't mapped", SetEndOfFile(f) && GetFileSize(f, 0) == 100, GetLastError());
    CloseHandle(f);
}

// A DLL's code is in memory once for every program: one that writes to it (as
// Chrome's sandbox does, to system calls) gets its own.
static U64 code_at(void) {
    U64 b = 0;
    void *p = GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "NtQueryTimer");
    return ReadProcessMemory((H)-1, p, &b, 8, 0) ? b : 0;
}
static int writes_code(void) {
    U64 n, to = 0xCCCCCCCCCCCCCCCC;
    void *p = GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "NtQueryTimer");
    return WriteProcessMemory((H)-1, p, &to, 8, &n) && code_at() == to;
}

static void processes(void) {
    H f = CreateFileW(path, 0xC0000000, 7, 0, 2, 0x80, 0);
    H map = CreateFileMappingW(f, 0, 4, 0, 8192, L"view1-map");
    volatile U8 *v = MapViewOfFile(map, WRITE, 0, 0, 0);
    v[4096] = 1;
    U64 before = code_at();
    static W line[400], self[300];
    GetModuleFileNameW(0, self, 300);
    W *p = join(join(line, L"view1 child "), path);
    (void)p;
    U64 si[13] = {104}, pi[3];
    U32 code = 99;
    check("the other process", CreateProcessW(self, line, 0, 0, 0, 0, 0, 0, si, pi), GetLastError());
    WaitForSingleObject((H)pi[0], 30000);
    GetExitCodeProcess((H)pi[0], &code);
    check("sees and changes the same pages", code == 0 && v[4096] == 2 && v[1] == 3, (U64)code << 16 | v[4096] << 8 | v[1]);
    check("a DLL it wrote to is as it was here", before && code_at() == before, code_at());
    UnmapViewOfFile((void *)v), CloseHandle(map), CloseHandle(f);
}
static int child(const W *name) {
    H named = OpenFileMappingW(WRITE | READ, 0, L"view1-map");
    volatile U8 *v = named ? MapViewOfFile(named, WRITE, 0, 0, 0) : 0;
    if (!writes_code()) return 3;
    if (!v || v[4096] != 1) return 1;
    v[4096] = 2;
    // And by the file, not the name.
    H f = CreateFileW(name, 0xC0000000, 7, 0, 3, 0x80, 0);
    H map = CreateFileMappingW(f, 0, 4, 0, 0, 0);
    volatile U8 *u = map ? MapViewOfFile(map, WRITE, 0, 0, 0) : 0;
    if (!u || u[4096] != 2) return 2;
    u[1] = 3;
    return 0; // the views go with the process
}

static void pictures(void) {
    H map = CreateFileMappingW(NOFILE, 0, 4, 0, 0x20000, 0);
    U32 *v = (U32 *)MapViewOfFile(map, WRITE, 0, 0, 0);
    struct { U32 size; I32 w, h; unsigned short planes, bits; U32 rest[6]; U32 colours[4]; } bi = {40, 16, -16, 1, 32};
    void *bits = 0;
    v[0x10010 / 4 + 17] = 0x123456;
    H bm = CreateDIBSection(0, &bi, 0, &bits, map, 0x10010);
    check("a picture in a mapping", bm && bits && ((U32 *)bits)[17] == 0x123456, GetLastError());
    H dc = CreateCompatibleDC(0), was = SelectObject(dc, bm);
    SetPixel(dc, 2, 3, 0x0000FF);
    GdiFlush();
    check("drawn on is drawn for all", (v[0x10010 / 4 + 3 * 16 + 2] & 0xFFFFFF) == 0xFF0000, v[0x10010 / 4 + 3 * 16 + 2]);
    SelectObject(dc, was);
    CloseHandle(map);
    ((U32 *)bits)[0] = 7;
    check("with the mapping closed", v[0x10010 / 4] == 7, v[0x10010 / 4]);
    DeleteObject(bm);
    check("the mapping outlives the picture", v[0x10010 / 4] == 7, 0);
    map = CreateFileMappingW(NOFILE, 0, 4, 0, 0x100, 0);
    check("no picture where it doesn't fit", !CreateDIBSection(0, &bi, 0, &bits, map, 0x10000) && !bits, 0);
}

void start(void) {
    const W *line = GetCommandLineW();
    for (; *line; line++) if (line[0] == ' ' && line[1] == 'c' && line[2] == 'h' && line[3] == 'i' && line[4] == 'l' && line[5] == 'd') ExitProcess(child(line + 7));
    U32 n = GetEnvironmentVariableW(L"TEMP", path, 280);
    join(path + n, L"\\view1.tmp");
    files();
    processes();
    pictures();
    check("deleted", DeleteFileW(path), GetLastError());
    out(failed ? "view1: FAILED\n" : "view1: pass\n");
    ExitProcess(failed != 0);
}
