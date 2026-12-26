// Views as Windows 10 has them (BROWSER_DESIGN.md, B6): of images
// (SEC_IMAGE), in place of placeholders (VirtualAlloc2, MapViewOfFile3,
// UnmapViewOfFile2), which V8 keeps its address space with, and hearing of
// DLLs as they're loaded (LdrRegisterDllNotification), as Chrome does.
// No C runtime and no SDK (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef int I32;
typedef unsigned short W;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)
#define ME ((H)-1)
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP int ReadFile(H, void *, U32, U32 *, void *);
IMP U32 SetFilePointer(H, I32, I32 *, U32);
IMP void ExitProcess(U32);
IMP U32 GetLastError(void);
IMP void SetLastError(U32);
IMP int CloseHandle(H);
IMP H CreateFileW(const W *, U32, U32, void *, U32, U32, H);
IMP H CreateFileMappingW(H, void *, U32, U32, U32, const W *);
IMP U8 *MapViewOfFile(H, U32, U32, U32, U64);
IMP int UnmapViewOfFile(const void *);
IMP U8 *MapViewOfFile3(H, H, void *, U64, U64, U32, U32, void *, U32);
IMP U8 *MapViewOfFileNuma2(H, H, U64, void *, U64, U32, U32, U32);
IMP int UnmapViewOfFile2(H, const void *, U32);
IMP U8 *VirtualAlloc(void *, U64, U32, U32);
IMP U8 *VirtualAlloc2(H, void *, U64, U32, U32, void *, U32);
IMP int VirtualFree(void *, U64, U32);
IMP int VirtualProtect(void *, U64, U32, U32 *);
IMP U64 VirtualQuery(const void *, void *, U64);
IMP H GetModuleHandleW(const W *);
IMP H LoadLibraryW(const W *);
IMP void *GetProcAddress(H, const char *);
IMP U32 GetModuleFileNameW(H, W *, U32);
IMP int CreateProcessW(const W *, W *, void *, void *, int, U32, void *, const W *, void *, void *);
IMP int ReadProcessMemory(H, const void *, void *, U64, U64 *);
IMP int TerminateProcess(H, U32);
IMP int SetProcessMitigationPolicy(int, const void *, U64);
IMP I32 NtQueryVirtualMemory(H, const void *, int, void *, U64, U64 *);
IMP I32 LdrRegisterDllNotification(U32, void *, void *, U64 *);
IMP I32 LdrUnregisterDllNotification(U64);

#define RESERVE 0x2000
#define COMMIT 0x1000
#define RELEASE 0x8000
#define HOLD 0x40000    // MEM_RESERVE_PLACEHOLDER
#define REPLACE 0x4000  // MEM_REPLACE_PLACEHOLDER
#define COALESCE 1
#define PRESERVE 2
#define IMAGE 0x1000000
#define IMAGE_DATA 0x11000000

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

typedef struct { U64 base, allocation; U32 made, partition; U64 size; U32 state, protect, kind, rest; } Info;
static Info at(const void *p) { Info i; memset(&i, 0, sizeof i); VirtualQuery(p, &i, sizeof i); return i; }
static U32 u32(const U8 *p) { return *(const U32 *)p; }
static U64 u64(const U8 *p) { return *(const U64 *)p; }
static int same(const W *a, const W *b, int n) { for (int i = 0; i < n; i++) if ((a[i] | 32) != (b[i] | 32)) return 0; return 1; }

// -----| images |-----

#define DLL L"C:\\system\\opengl32.dll"
typedef struct { U32 va, size, raw, flags; } Part;
// The section with all of `want` and none of `not`.
static Part part(const U8 *v, U32 want, U32 not) {
    const U8 *pe = v + u32(v + 60), *s = pe + 24 + *(W *)(pe + 20);
    for (int i = 0; i < *(W *)(pe + 6); i++, s += 40)
        if ((u32(s + 36) & want) == want && !(u32(s + 36) & not)) return (Part){u32(s + 12), u32(s + 16), u32(s + 20), u32(s + 36)};
    return (Part){0};
}
static U64 in_file(H f, U32 where) { U64 v = 0; U32 n; SetFilePointer(f, (I32)where, 0, 0); ReadFile(f, &v, 8, &n, 0); return v; }

static void images(void) {
    U32 was; H f = CreateFileW(DLL, 0xA0000000, 5, 0, 3, 0, 0);
    H s = CreateFileMappingW(f, 0, 0x02 | IMAGE, 0, 0, 0);
    check("an image's section", s != 0, GetLastError());
    U8 *a = MapViewOfFile(s, 4, 0, 0, 0), *b = MapViewOfFile3(s, 0, 0, 0, 0, 0, 2, 0, 0);
    check("two views of it", a && b && a != b, GetLastError());
    if (!a || !b) return;
    U32 size = u32(a + u32(a + 60) + 24 + 56);
    Part code = part(a, 0x20000000, 0x80000000), data = part(a, 0xC0000000, 0x20000000);
    check("it has code and data", code.va && data.va, code.va);
    check("the code is where it goes", u64(a + code.va + 64) == in_file(f, code.raw + 64) || u64(a + code.va + 128) == in_file(f, code.raw + 128), u64(a + code.va + 64));
    // Relocated: the first address the relocations name.
    const U8 *pe = a + u32(a + 60), *r = a + u32(pe + 24 + 112 + 5 * 8);
    U32 page = u32(r); W e = *(W *)(r + 8);
    const U8 *spot = a + page + (e & 0xFFF); U64 home = in_file(f, u32(a + 60) + 24 + 24), moved = 0;
    const U8 *sec = pe + 24 + *(W *)(pe + 20);
    for (int i = 0; i < *(W *)(pe + 6); i++, sec += 40)
        if (page - u32(sec + 12) < u32(sec + 16)) moved = in_file(f, page + (e & 0xFFF) - u32(sec + 12) + u32(sec + 20));
    check("and relocated", e >> 12 == 10 && u64(spot) - (U64)a == moved - home, u64(spot));
    check("each where it is", u64(b + (spot - a)) - (U64)b == moved - home, u64(b + (spot - a)));

    Info i = at(a + code.va);
    check("it's image memory", i.kind == 0x1000000 && i.allocation == (U64)a && i.made == 0x80 && i.state == COMMIT, i.kind);
    check("its code can be run and not written", i.protect == 0x20, i.protect);
    check("its headers only read", at(a).protect == 2, at(a).protect);
    check("its data written", at(a + data.va).protect == 4 || at(a + data.va).protect == 8, at(a + data.va).protect);
    check("all of it is there", at(a + size - 1).allocation == (U64)a && at(a + size + 0xFFF).allocation != (U64)a, size);

    // Its file, as Chromium's sandbox asks.
    static U64 name[70]; U64 needed = 0; static const W PATH[] = L"\\system\\opengl32.dll";
    I32 st = NtQueryVirtualMemory(ME, a + code.va, 2, name, 40, &needed);
    check("its name is longer", st == (I32)0x80000005 && needed > 40, st);
    st = NtQueryVirtualMemory(ME, a + code.va, 2, name, sizeof name, &needed);
    U32 chars = (W)name[0] / 2;
    check("its name", !st && name[1] == (U64)(name + 2) && chars > 30 && ((W *)name[1])[0] == '\\' && same((W *)name[1] + chars - 20, PATH, 20), st);
    U8 *none = VirtualAlloc(0, 0x1000, RESERVE | COMMIT, 4);
    check("no file's", NtQueryVirtualMemory(ME, none, 2, name, sizeof name, &needed) == (I32)0xC0000141, 0);

    // What's written is this view's alone, code too.
    U8 old = b[data.va], first = b[code.va];
    a[data.va] = (U8)(old + 1);
    check("data written is its own", b[data.va] == old && a[data.va] == (U8)(old + 1), b[data.va]);
    check("code made writable", VirtualProtect(a + code.va, 1, 0x04, &was) && was == 0x20, was);
    a[code.va] = (U8)(first + 1);
    check("... is its own", b[code.va] == first && a[code.va] == (U8)(first + 1), b[code.va]);
    U8 *c = MapViewOfFile(s, 4, 0, 0, 0);
    check("... and not the next one's", c && c[code.va] == first && c[data.va] == old, c ? c[code.va] : 0);
    U8 *real = (U8 *)LoadLibraryW(DLL);
    check("... nor the loader's", real && real != a && real != b && real[code.va] == first, real ? real[code.va] : 0);

    check("gone", UnmapViewOfFile(a) && at(a).state == 0x10000, at(a).state);
    check("... once", !UnmapViewOfFile(a) && GetLastError() == 487, GetLastError());
    check("the other stays", b[0] == 'M' && b[code.va] == first, b[0]);
    check("a loaded DLL isn't a view", !UnmapViewOfFile(real) && real[0] == 'M', 0);
    UnmapViewOfFile(b); UnmapViewOfFile(c);
    check("more than there is", !MapViewOfFile(s, 4, 0, 0, size + 0x10000), 0);
    check("a part", !MapViewOfFile(s, 4, 0, 0, 0x1000) && GetLastError() == 50, GetLastError());
    CloseHandle(s);

    // Only to be read.
    H g = CreateFileW(DLL, 0x80000000, 7, 0, 3, 0, 0);
    s = CreateFileMappingW(g, 0, 0x02 | IMAGE_DATA, 0, 0, 0);
    a = MapViewOfFile(s, 4, 0, 0, 0);
    check("an image to read", a && a[0] == 'M' && a[code.va] == first, GetLastError());
    if (a) {
        check("... no page can be run", at(a + code.va).protect == 2, at(a + code.va).protect);
        check("... nor be made to", !VirtualProtect(a + code.va, 1, 0x20, &was) && at(a + code.va).protect == 2, at(a + code.va).protect);
        check("... it can be written", VirtualProtect(a + code.va, 1, 0x04, &was), GetLastError());
        UnmapViewOfFile(a);
    }
    CloseHandle(s); CloseHandle(g); CloseHandle(f);
    f = CreateFileW(L"C:\\config.vsh", 0x80000000, 7, 0, 3, 0, 0);
    check("not an image", f != ME && !CreateFileMappingW(f, 0, 0x02 | IMAGE, 0, 0, 0) && GetLastError() == 193, GetLastError());
    CloseHandle(f);

    // Its code runs: a system call of another ntdll's.
    f = CreateFileW(L"C:\\system\\ntdll.dll", 0xA0000000, 5, 0, 3, 0, 0);
    s = CreateFileMappingW(f, 0, 0x02 | IMAGE, 0, 0, 0);
    a = MapViewOfFile(s, 4, 0, 0, 0);
    U8 *nt = (U8 *)GetModuleHandleW(L"ntdll.dll"), *call = GetProcAddress((H)nt, "NtClose");
    st = a ? ((I32(*)(H))(a + (call - nt)))((H)0x7770) : 0;
    check("its code runs", st == (I32)0xC0000008, st);

    // In another process.
    static W self[300], line[] = L"view2 wait"; static U8 si[104]; U64 pi[3] = {0}, n = 0; U8 mz[2] = {0};
    GetModuleFileNameW(0, self, 300); *(U32 *)si = 104;
    check("another process", CreateProcessW(self, line, 0, 0, 0, 4, 0, 0, si, pi), GetLastError());
    b = MapViewOfFileNuma2(s, (H)pi[0], 0, 0, 0, 0, 2, ~0u);
    check("a view there", b && ReadProcessMemory((H)pi[0], b, mz, 2, &n) && mz[0] == 'M' && mz[1] == 'Z', GetLastError());
    check("... goes", UnmapViewOfFile2((H)pi[0], b, 0) && !ReadProcessMemory((H)pi[0], b, mz, 2, &n), GetLastError());
    TerminateProcess((H)pi[0], 0); CloseHandle((H)pi[0]); CloseHandle((H)pi[1]);
    UnmapViewOfFile(a); CloseHandle(s); CloseHandle(f);
    out("images: done\n");
}

// -----| placeholders |-----

static void placeholders(void) {
    U8 *p = VirtualAlloc2(0, 0, 0x100000, RESERVE | HOLD, 1, 0, 0);
    check("a placeholder", p != 0, GetLastError());
    if (!p) return;
    Info i = at(p);
    check("is room", i.state == RESERVE && i.size == 0x100000 && i.allocation == (U64)p, i.state);
    check("not to commit in", !VirtualAlloc(p, 0x1000, COMMIT, 4) && GetLastError() == 487, GetLastError());
    check("nor for others", !VirtualAlloc(p, 0x10000, RESERVE, 4) && GetLastError() == 487, GetLastError());
    check("nor to take part of", !VirtualAlloc2(ME, p, 0x10000, RESERVE | COMMIT | REPLACE, 4, 0, 0) && GetLastError() == 487, GetLastError());
    check("VirtualAlloc hasn't them", !VirtualAlloc(0, 0x10000, RESERVE | HOLD, 1) && GetLastError() == 87, GetLastError());
    check("none that's committed", !VirtualAlloc2(ME, 0, 0x10000, RESERVE | COMMIT | HOLD, 1, 0, 0) && GetLastError() == 87, GetLastError());
    check("not split as it is", !VirtualFree(p, 0x100000, RELEASE | PRESERVE), 0);

    // Three of it: memory in the middle, a view after, and one of a page.
    check("split", VirtualFree(p + 0x40000, 0x20000, RELEASE | PRESERVE), GetLastError());
    check("three", at(p).size == 0x40000 && at(p + 0x40000).size == 0x20000 && at(p + 0x60000).size == 0xA0000 && at(p + 0x60000).allocation == (U64)p + 0x60000, at(p).size);
    check("memory in one", VirtualAlloc2(ME, p + 0x40000, 0x20000, RESERVE | COMMIT | REPLACE, 4, 0, 0) == p + 0x40000, GetLastError());
    p[0x40000] = 1, p[0x5FFFF] = 2;
    check("... is there", at(p + 0x40000).state == COMMIT && at(p + 0x40000).protect == 4 && at(p + 0x40000).size == 0x20000, at(p + 0x40000).state);
    H s = CreateFileMappingW(ME, 0, 4, 0, 0x30000, 0);
    U8 *also = MapViewOfFile(s, 2, 0, 0, 0);
    check("a view's size must fit", !MapViewOfFile3(s, 0, p + 0x60000, 0, 0x10000, REPLACE, 4, 0, 0) && GetLastError() == 487, GetLastError());
    check("split again", VirtualFree(p + 0x60000, 0x10000, RELEASE | PRESERVE), GetLastError());
    check("a view in one", MapViewOfFile3(s, 0, p + 0x60000, 0x20000, 0x10000, REPLACE, 4, 0, 0) == p + 0x60000, GetLastError());
    p[0x60005] = 77;
    check("... of the section", also && also[0x20005] == 77, also ? also[0x20005] : 0);
    check("a page of it", VirtualFree(p + 0x1000, 0x1000, RELEASE | PRESERVE) && VirtualAlloc2(ME, p + 0x1000, 0x1000, RESERVE | COMMIT | REPLACE, 4, 0, 0) == p + 0x1000, GetLastError());
    p[0x1000] = 3;

    // And back: each to a placeholder, and all to one.
    check("not all are placeholders", !VirtualFree(p, 0x100000, RELEASE | COALESCE) && GetLastError() == 487, GetLastError());
    check("the view back", UnmapViewOfFile2(ME, p + 0x60000, PRESERVE) && at(p + 0x60000).state == RESERVE && at(p + 0x60000).size == 0x10000, at(p + 0x60000).state);
    check("... what it wrote stays", also && also[0x20005] == 77, 0);
    check("half the memory back", VirtualFree(p + 0x40000, 0x10000, RELEASE | PRESERVE) && at(p + 0x40000).state == RESERVE && p[0x5FFFF] == 2, at(p + 0x40000).state);
    check("the rest", VirtualFree(p + 0x50000, 0x10000, RELEASE | PRESERVE) && VirtualFree(p + 0x1000, 0x1000, RELEASE | PRESERVE), GetLastError());
    check("not past the end", !VirtualFree(p, 0x110000, RELEASE | COALESCE), 0);
    check("one again", VirtualFree(p, 0x100000, RELEASE | COALESCE) && at(p).size == 0x100000, at(p).size);
    check("... which is one already", !VirtualFree(p, 0x100000, RELEASE | COALESCE), 0);
    check("all of it", VirtualAlloc2(ME, p, 0x100000, RESERVE | COMMIT | REPLACE, 4, 0, 0) == p && !p[0x40000] && !p[0x60005] && !p[0x1000], p[0x40000]);
    check("gone", VirtualFree(p, 0, RELEASE) && at(p).state == 0x10000, at(p).state);

    // An image in one, and where parameters say.
    H f = CreateFileW(DLL, 0xA0000000, 5, 0, 3, 0, 0), m = CreateFileMappingW(f, 0, 0x02 | IMAGE, 0, 0, 0);
    U8 *v = MapViewOfFile(m, 4, 0, 0, 0); U64 size = v ? (u32(v + u32(v + 60) + 24 + 56) + 0xFFFull) & ~0xFFFull : 0x1000;
    UnmapViewOfFile(v);
    p = VirtualAlloc2(0, 0, size, RESERVE | HOLD, 1, 0, 0);
    check("an image in one", MapViewOfFile3(m, 0, p, 0, 0, REPLACE, 2, 0, 0) == p && p[0] == 'M' && at(p).kind == 0x1000000, GetLastError());
    check("... leaves one", UnmapViewOfFile2(ME, p, PRESERVE) && at(p).state == RESERVE && at(p).kind == 0x20000 && VirtualFree(p, 0, RELEASE), at(p).state);
    U64 want[3] = {0, 0x3FFFFFFFFFull, 0x1000000}, param[2] = {1, (U64)want};
    p = VirtualAlloc2(0, 0, 0x200000, RESERVE | HOLD, 1, param, 1);
    check("one that's aligned", p && !((U64)p & 0xFFFFFF) && (U64)p + 0x200000 <= want[1] + 1, p);
    VirtualFree(p, 0, RELEASE);
    v = MapViewOfFile3(s, 0, 0, 0, 0, 0, 4, param, 1);
    check("a view that's aligned", v && !((U64)v & 0xFFFFFF) && (U64)v <= want[1], v);
    UnmapViewOfFile(v);
    param[0] = 3, param[1] = 0x1234;
    check("a parameter it hasn't", !MapViewOfFile3(s, 0, 0, 0, 0, 0, 4, param, 1) && GetLastError() == 50, GetLastError());
    check("a flag it hasn't", !MapViewOfFile3(s, 0, 0, 0, 0, 0x800, 4, 0, 0) && GetLastError() == 87, GetLastError());
    check("another way to unmap", !UnmapViewOfFile2(ME, also, 0x10) && GetLastError() == 87 && UnmapViewOfFile2(ME, also, 0), GetLastError());
    CloseHandle(s); CloseHandle(m); CloseHandle(f);
    out("placeholders: done\n");
}

// -----| hearing of DLLs |-----

typedef struct { U32 flags; struct { W size, most; const W *s; } *full, *base; U8 *at; U32 length; } Loaded;
static int heard, named, others, wrong; static U8 *where;
static void listener(U32 why, const Loaded *d, void *context) {
    static const W NAME[] = L"winspool.drv";
    heard++;
    if (why != 1 || context != (void *)0x1234 || d->at[0] != 'M' || d->length != u32(d->at + u32(d->at + 60) + 24 + 56)) wrong++;
    if (d->base->size == 24 && same(d->base->s, NAME, 12)) named++, where = d->at;
    if (d->full->size <= d->base->size || d->full->s[1] != ':') wrong++;
}
static void other(U32 why, const Loaded *d, void *context) { others++; }

static void hearing(void) {
    U64 one = 0, two = 0;
    check("nobody to tell", LdrRegisterDllNotification(0, 0, 0, &one) == (I32)0xC000000D, 0);
    check("flags", LdrRegisterDllNotification(1, listener, 0, &one) == (I32)0xC000000D, 0);
    check("tell me", !LdrRegisterDllNotification(0, listener, (void *)0x1234, &one) && one, one);
    check("and another", !LdrRegisterDllNotification(0, other, 0, &two) && two && two != one, two);
    check("not of what's there", !heard, heard);
    LoadLibraryW(L"kernel32.dll");
    check("nor of what's loaded again", !heard, heard);
    U8 *h = (U8 *)LoadLibraryW(L"winspool.drv");
    check("of one that's loaded", h && named == 1 && where == h, named);
    check("... as it is", !wrong, wrong);
    check("both hear", others == heard && heard, others);
    int before = heard;
    check("no more", !LdrUnregisterDllNotification(one), 0);
    check("... nor twice", LdrUnregisterDllNotification(one) == (I32)0xC0000135, 0);
    check("another DLL", LoadLibraryW(L"dsound.dll") && heard == before && others > before, others);
    LdrUnregisterDllNotification(two);
    out("hearing: done\n");
}

// The C functions of ntdll's own.
static void c_functions(void) {
    H nt = GetModuleHandleW(L"ntdll.dll"); U8 b[16] = "abcdefgh";
    void *(*move)(void *, const void *, U64) = GetProcAddress(nt, "memmove"), *(*copy)(void *, const void *, U64) = GetProcAddress(nt, "memcpy"), *(*set)(void *, int, U64) = GetProcAddress(nt, "memset");
    int (*compare)(const void *, const void *, U64) = GetProcAddress(nt, "memcmp"), (*letters)(const char *, const char *, U64) = GetProcAddress(nt, "_strnicmp");
    U64 (*length)(const char *) = GetProcAddress(nt, "strlen"), (*wide)(const W *) = GetProcAddress(nt, "wcslen");
    check("they're there", move && copy && set && compare && letters && length && wide, 0);
    if (failed) return;
    check("memmove up", move(b + 2, b, 6) == b + 2 && !compare(b, "ababcdef", 9), b[2]);
    check("memmove down", move(b, b + 2, 6) == b && !compare(b, "abcdefef", 9), b[0]);
    check("memcpy, memset", copy(b, "xyz", 3) == b && set(b + 3, 'q', 2) == b + 3 && !compare(b, "xyzqqfef", 9), b[3]);
    check("memcmp", compare("ab", "ac", 2) < 0 && compare("b", "a", 1) > 0 && !compare("ab", "ac", 1), 0);
    check("lengths", length("four") == 4 && !length("") && wide(L"three") == 5, 0);
    check("_strnicmp", !letters("Kernel32.dll", "KERNEL32.DLL", 13) && letters("a", "B", 2) < 0 && !letters("abX", "ABy", 2) && letters("ab", "a", 5) > 0, 0);
}

// Under a policy that no code is made (as Chrome's sandbox sets), an image's
// is still what its file says.
static void policy(void) {
    H s = CreateFileMappingW(ME, 0, 0x20, 0, 0x1000, 0), f = CreateFileW(L"C:\\system\\ntdll.dll", 0xA0000000, 5, 0, 3, 0, 0);
    H m = CreateFileMappingW(f, 0, 0x02 | IMAGE, 0, 0, 0);
    U32 none = 1;
    U8 *v = MapViewOfFile3(s, 0, 0, 0, 0, 0, 0x20, 0, 0);
    check("a view to run", v != 0, GetLastError());
    check("no code from now on", SetProcessMitigationPolicy(2, &none, 4), GetLastError());
    check("... in no view", !MapViewOfFile3(s, 0, 0, 0, 0, 0, 0x20, 0, 0) && GetLastError() == 1655, GetLastError());
    check("... by the older call too", !MapViewOfFile(s, 0x24, 0, 0, 0) && GetLastError() == 1655, GetLastError());
    v = MapViewOfFile3(m, 0, 0, 0, 0, 0, 0x20, 0, 0);
    U8 *nt = (U8 *)GetModuleHandleW(L"ntdll.dll"), *call = GetProcAddress((H)nt, "NtClose");
    check("but an image's", v && ((I32(*)(H))(v + (call - nt)))((H)0x7770) == (I32)0xC0000008, GetLastError());
    U32 was;
    check("... as it is", v && !VirtualProtect(v + (call - nt), 1, 0x40, &was), 0);
    out("policy: done\n");
}

void start(void) {
    images();
    placeholders();
    hearing();
    c_functions();
    policy();
    out(failed ? "view2: FAILED\n" : "view2: all passed\n");
    ExitProcess(failed != 0);
}
