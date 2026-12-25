// What Chromium needs from Windows to show a page (BROWSER_DESIGN.md, B3):
// DirectWrite's fonts, what a handle is and may do, security descriptors from
// text, regions, versions, and where a user's files are.
// page1: every check. No C runtime and no SDK, so it builds anywhere with
// clang (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef int I32;
typedef unsigned short W;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)

IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP U32 GetLastError(void);
IMP void SetLastError(U32);
IMP int CloseHandle(H);
IMP H LoadLibraryW(const W *);
IMP H GetProcAddress(H, const char *);
IMP H LocalFree(H);
IMP U32 GetFileAttributesW(const W *);
IMP U32 GetEnvironmentVariableW(const W *, W *, U32);

typedef struct { U32 length, pad; void *sd; int inherit, pad2; } SA;
IMP H CreateFileMappingW(H, SA *, U32, U32, U32, const W *);
IMP void *MapViewOfFile(H, U32, U32, U32, U64);
IMP int UnmapViewOfFile(const void *);
IMP int DuplicateHandle(H, H, H, H *, U32, int, U32);
IMP H CreateFileW(const W *, U32, U32, void *, U32, U32, H);
IMP int ReadFile(H, void *, U32, U32 *, void *);
IMP U32 SetFilePointer(H, I32, I32 *, U32);
IMP int SetEndOfFile(H);
IMP int SetFileInformationByHandle(H, U32, void *, U32);
IMP H CreateEventW(void *, int, int, const W *);
IMP H CreateNamedPipeW(const W *, U32, U32, U32, U32, U32, U32, void *);
IMP int GetFileInformationByHandleEx(H, U32, void *, U32);
IMP int NtQueryObject(H, U32, void *, U32, U32 *);

IMP int InitializeSecurityDescriptor(void *, U32);
IMP int SetSecurityDescriptorDacl(void *, int, void *, int);
IMP int InitializeAcl(void *, U32, U32);
IMP int ConvertStringSecurityDescriptorToSecurityDescriptorW(const W *, U32, void **, U32 *);
IMP int GetSecurityDescriptorDacl(void *, int *, void **, int *);
IMP int GetSecurityDescriptorOwner(void *, void **, int *);
IMP int ConvertStringSidToSidW(const W *, void **);
IMP int ConvertSidToStringSidW(void *, W **);

IMP U32 GetFileVersionInfoSizeW(const W *, U32 *);
IMP int GetFileVersionInfoW(const W *, U32, U32, void *);
IMP int VerQueryValueW(void *, const W *, void **, U32 *);

typedef struct { I32 l, t, r, b; } RC;
IMP H CreateRectRgn(int, int, int, int);
IMP int CombineRgn(H, H, H, int);
IMP int PtInRegion(H, int, int);
IMP int GetRgnBox(H, RC *);
IMP int EqualRgn(H, H);
IMP int DeleteObject(H);
IMP H CreateCompatibleDC(H);
IMP H SelectObject(H, H);
IMP H CreateFontW(int, int, int, int, int, U32, U32, U32, U32, U32, U32, U32, U32, const W *);
IMP int GetTextExtentPoint32W(H, const W *, int, I32 *);

IMP H SafeArrayCreateVector(W, I32, U32);
IMP int SafeArrayAccessData(H, void **);
IMP int SafeArrayUnaccessData(H);
IMP int SafeArrayGetUBound(H, U32, I32 *);
IMP int SafeArrayDestroy(H);
IMP U32 GetAdaptersAddresses(U32, U32, void *, void *, U32 *);
IMP int SHGetFolderPathW(H, int, H, U32, W *);
IMP int DWriteCreateFactory(U32, const void *, void ***);

#define SELF ((H)-1)
#define NOFILE ((H)-1)

static int failed;
int _fltused;
void *memset(void *d, int c, U64 n) { U8 *p = d; while (n--) *p++ = c; return d; }
static U8 big[65536];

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
static int same(const W *a, const W *b, U32 n) {
    for (U32 i = 0; i < n; i++) if (a[i] != b[i]) return 0;
    return 1;
}
static U32 len(const W *s) { U32 n = 0; while (s[n]) n++; return n; }

// -----| handles |-----

static int is_a(H h, const W *type) {
    U64 b[21];
    U32 need = 0;
    if (NtQueryObject(h, 2, b, sizeof b, &need)) return 0;
    U32 n = *(W *)b;
    return n == len(type) * 2 && same((W *)b[1], type, n / 2);
}

// Its name is `prefix` and then `name`.
static int is_named(H h, const W *prefix, const W *name) {
    static U64 b[200];
    U32 need = 0, n = len(prefix), m = len(name);
    if (NtQueryObject(h, 1, b, sizeof b, &need)) return 0;
    return *(W *)b == (n + m) * 2 && need == 16 + (n + m + 1) * 2 && same((W *)b[1], prefix, n) && same((W *)b[1] + n, name, m);
}

static U32 access_of(H h) {
    U32 b[14];
    return NtQueryObject(h, 0, b, sizeof b, 0) ? 0 : b[1];
}

static void handles(void) {
    H event = CreateEventW(0, 1, 0, 0), pipe = CreateNamedPipeW(L"\\\\.\\pipe\\page1", 3, 0, 1, 512, 512, 0, 0);
    H section = CreateFileMappingW(NOFILE, 0, 4, 0, 8192, 0), copy = 0;
    U32 need = 0, small[2];
    check("an event's type", is_a(event, L"Event"), 0);
    check("a pipe's type", is_a(pipe, L"File"), 0);
    check("a section's type", is_a(section, L"Section"), 0);
    U64 none[2] = {1, 1};
    check("no name", !NtQueryObject(section, 1, none, 16, &need) && need == 16 && !none[0] && !none[1], need);
    check("a pipe's name", is_named(pipe, L"\\Device\\NamedPipe\\", L"page1"), 0);
    H named = CreateEventW(0, 1, 0, L"Local\\page1 event");
    check("an event's name", is_named(named, L"\\Sessions\\1\\BaseNamedObjects\\", L"page1 event"), 0);
    CloseHandle(named);
    int s = NtQueryObject(section, 2, small, 8, &need);
    check("a type with no room for it", s == (int)0xC0000004 && need == 104 + 16, (U32)s);
    check("a type of no handle", NtQueryObject((H)0x7ffc, 2, big, 200, 0) == (int)0xC0000008, 0);

    // Chromium won't pass on a file it means to be read only if the handle
    // says it can write (0x116: data, more at the end, attributes).
    H file = CreateFileW(L"C:\\tests\\page1.exe", 0x80000000, 7, 0, 3, 0x80, 0);
    check("a file opened to read", (access_of(file) & 0x117) == 1, access_of(file));
    check("and is no good for writing by a view", !CreateFileMappingW(file, 0, 4, 0, 0, 0) && GetLastError() == 5, GetLastError());
    check("its name", is_named(file, L"\\Device\\HarddiskVolume0\\", L"tests\\page1.exe"), 0);
    check("a name with no room for it", NtQueryObject(file, 1, none, 16, &need) == (int)0xC0000004 && need > 60, need);
    H view = CreateFileMappingW(file, 0, 2, 0, 0, 0);
    check("but is for reading by one", view != 0, GetLastError());
    CloseHandle(view);
    CloseHandle(file);

    // A handle may be passed on with less than it has, which is then all
    // it's good for. (Chromium gives its other processes files so.)
    W temp[300];
    U32 at = GetEnvironmentVariableW(L"TEMP", temp, 280);
    const W *leaf = L"\\page1.tmp";
    for (U32 k = 0; k <= 10; k++) temp[at + k] = leaf[k];
    char text[4] = {0};
    U32 did = 0;
    H less = 0, more = 0;
    file = CreateFileW(temp, 0xC0010000, 7, 0, 2, 0x80, 0); // read, write, DELETE
    WriteFile(file, "abc", 3, &did, 0);
    check("a file to read from", did == 3 && DuplicateHandle(SELF, file, SELF, &less, 0x80000000, 0, 0), GetLastError());
    check("only reads", access_of(less) == 0x120089, access_of(less));
    SetFilePointer(less, 0, 0, 0);
    check("reads", ReadFile(less, text, 3, &did, 0) && did == 3 && text[2] == 'c', did);
    check("doesn't write", !WriteFile(less, "x", 1, &did, 0) && GetLastError() == 5, GetLastError());
    SetFilePointer(less, 1, 0, 0);
    check("isn't cut short", !SetEndOfFile(less) && GetLastError() == 5, GetLastError());
    char gone = 1;
    check("isn't deleted", !SetFileInformationByHandle(less, 4, &gone, 1) && GetLastError() == 5, GetLastError());
    check("doesn't get back what it lost", !DuplicateHandle(SELF, less, SELF, &more, 0xC0000000, 0, 0) && GetLastError() == 5, GetLastError());
    check("the first still writes", WriteFile(file, "de", 2, &did, 0) && did == 2, GetLastError());
    CloseHandle(less);
    check("and one with write alone", DuplicateHandle(SELF, file, SELF, &less, 0x40000000, 0, 0) && !ReadFile(less, text, 1, &did, 0) && GetLastError() == 5, GetLastError());
    CloseHandle(less);
    check("a pipe to read from", DuplicateHandle(SELF, pipe, SELF, &less, 0x80000000, 0, 0) && !WriteFile(less, "x", 1, &did, 0) && GetLastError() == 5, GetLastError());
    CloseHandle(less);
    check("deleted by one that may", SetFileInformationByHandle(file, 4, &gone, 1), GetLastError());
    CloseHandle(file);
    check("and gone", GetFileAttributesW(temp) == 0xFFFFFFFF, 0);
    check("a pipe that goes both ways", (access_of(pipe) & 3) == 3, access_of(pipe));

    struct { U32 bytes; W name[40]; } n;
    check("a pipe's name", GetFileInformationByHandleEx(pipe, 2, &n, sizeof n) && n.bytes == 12 && same(n.name, L"\\page1", 6), n.bytes);

    // A section nobody may open: a handle to it gives no more than it has.
    U64 sd[5] = {0}, acl[1];
    InitializeAcl(acl, 8, 2);
    InitializeSecurityDescriptor(sd, 1);
    SetSecurityDescriptorDacl(sd, 1, acl, 0);
    SA sa = {24, 0, sd, 0, 0};
    H shut = CreateFileMappingW(NOFILE, &sa, 4, 0, 4096, 0), reader = 0;
    check("a handle that only reads", DuplicateHandle(SELF, shut, SELF, &reader, 4, 0, 0) && access_of(reader) == 4, access_of(reader));
    SetLastError(0);
    check("writing isn't had from it", !DuplicateHandle(SELF, reader, SELF, &copy, 6, 0, 0) && GetLastError() == 5, GetLastError());
    check("nor by the same access", DuplicateHandle(SELF, reader, SELF, &copy, 0, 0, 2) && access_of(copy) == 4, access_of(copy));
    void *w = MapViewOfFile(shut, 6, 0, 0, 0), *r = MapViewOfFile(reader, 4, 0, 0, 0);
    check("both see the same pages", w && r && (*(U32 *)w = 0xB3, *(U32 *)r == 0xB3), 0);
    check("a view to write through it is refused", !MapViewOfFile(reader, 6, 0, 0, 0) && GetLastError() == 5, GetLastError());
    UnmapViewOfFile(w);
    UnmapViewOfFile(r);
    H all[] = {event, pipe, section, shut, reader, copy};
    for (int i = 0; i < 6; i++) CloseHandle(all[i]);
}

// -----| text to security descriptors, and back |-----

static void sddl(void) {
    static const W *whole = L"O:SYG:BAD:P(A;;GA;;;SY)(D;OICI;GR;;;WD)(A;;0x120089;;;S-1-15-2-1)";
    void *sd = 0, *sid = 0;
    W *text = 0;
    U32 n = 0;
    check("a descriptor from text", ConvertStringSecurityDescriptorToSecurityDescriptorW(whole, 1, &sd, &n) && n >= 20, GetLastError());
    int there = 0, defaulted;
    U8 *acl = 0, *user = 0;
    check("its entries", sd && GetSecurityDescriptorDacl(sd, &there, (void **)&acl, &defaulted) && there && acl && *(W *)(acl + 4) == 3, there);
    if (acl) {
        // Each: type, flags, size, mask, SID.
        U8 *a = acl + 8, *b = a + *(W *)(a + 2), *c = b + *(W *)(b + 2);
        check("the first lets the system do anything", a[0] == 0 && a[1] == 0 && *(U32 *)(a + 4) == 0x10000000, *(U32 *)a);
        check("whose SID that is", ConvertSidToStringSidW(a + 8, &text) && same(text, L"S-1-5-18", 9), 0);
        LocalFree(text);
        check("the next keeps everyone from reading", b[0] == 1 && b[1] == 3 && *(U32 *)(b + 4) == 0x80000000, *(U32 *)b);
        check("the last is in numbers", c[0] == 0 && *(U32 *)(c + 4) == 0x120089 && ConvertSidToStringSidW(c + 8, &text) && same(text, L"S-1-15-2-1", 11), *(U32 *)c);
        LocalFree(text);
    }
    check("its owner", sd && GetSecurityDescriptorOwner(sd, (void **)&user, &defaulted) && ConvertSidToStringSidW(user, &text) && same(text, L"S-1-5-18", 9), 0);
    LocalFree(text);
    LocalFree(sd);
    check("text that isn't one", !ConvertStringSecurityDescriptorToSecurityDescriptorW(L"D:(A;;GA;;;", 1, &sd, 0), 0);
    check("a SID from text", ConvertStringSidToSidW(L"S-1-5-32-544", &sid) && ConvertSidToStringSidW(sid, &text) && same(text, L"S-1-5-32-544", 13), GetLastError());
    LocalFree(sid);
}

// -----| regions |-----

static void regions(void) {
    H a = CreateRectRgn(0, 0, 100, 100), b = CreateRectRgn(50, 50, 150, 150), c = CreateRectRgn(0, 0, 0, 0), d = CreateRectRgn(50, 50, 100, 100);
    RC box;
    int k = CombineRgn(c, a, b, 1);
    check("where both are", k == 2 && EqualRgn(c, d), k);
    k = CombineRgn(c, a, b, 2);
    check("where either is", k == 3 && PtInRegion(c, 120, 120) && PtInRegion(c, 10, 10) && !PtInRegion(c, 120, 10), k);
    check("the box around them", GetRgnBox(c, &box) == 3 && box.l == 0 && box.t == 0 && box.r == 150 && box.b == 150, box.r);
    k = CombineRgn(c, a, b, 4);
    check("one without the other", k == 3 && PtInRegion(c, 99, 49) && !PtInRegion(c, 99, 50), k);
    k = CombineRgn(c, a, a, 3);
    check("one but not itself", k == 1, k);
    DeleteObject(a), DeleteObject(b), DeleteObject(c), DeleteObject(d);
}

// -----| what's on the system |-----

static void files(void) {
    U32 n = GetFileVersionInfoSizeW(L"kernel32.dll", 0), *v = 0, size;
    check("a version by the bare name", n && n < sizeof big && GetFileVersionInfoW(L"kernel32.dll", 0, n, big), GetLastError());
    check("which is Windows 10's", n && VerQueryValueW(big, L"\\", (void **)&v, &size) && v[0] == 0xFEEF04BD && v[2] == 0xA0000 && v[3] >> 16 == 19041, v ? v[2] : 0);
    check("none for what isn't there", !GetFileVersionInfoSizeW(L"nothing-here.dll", 0), 0);

    W **(*split)(const W *, int *) = (void *)GetProcAddress(LoadLibraryW(L"api-ms-win-downlevel-shell32-l1-1-0.dll"), "CommandLineToArgvW");
    int count = 0;
    W **args = split ? split(L"\"C:\\a b\\c.exe\" --one=\"x y\" \\\"q", &count) : 0;
    check("a command line, by the set's name", args && count == 3 && same(args[1], L"--one=x y", 10) && same(args[2], L"\"q", 3), count);

    W path[300], env[300];
    int r = SHGetFolderPathW(0, 0x8000 | 0x1C, 0, 0, path);
    U32 e = GetEnvironmentVariableW(L"LOCALAPPDATA", env, 300);
    check("the user's own folder", !r && e && e < 300 && same(path, env, e + 1), r);
    check("which is there", GetFileAttributesW(path) != ~0u && GetFileAttributesW(path) & 0x10, GetFileAttributesW(path));

    U32 room = 0;
    check("how much there is of adapters", GetAdaptersAddresses(0, 0, 0, 0, &room) == 111 && room, room);
    room = sizeof big;
    r = GetAdaptersAddresses(0, 0, 0, big, &room);
    int addresses = 0;
    for (U8 *a = r ? 0 : big; a; a = *(U8 **)(a + 8))
        for (U8 *u = *(U8 **)(a + 24); u; u = *(U8 **)(u + 8)) addresses++;
    check("adapters, with addresses", !r && addresses, r);

    H array = SafeArrayCreateVector(3, 2, 5);
    U32 *data = 0;
    I32 last = 0;
    check("an array", array && !SafeArrayAccessData(array, (void **)&data) && data && !data[4] && !SafeArrayGetUBound(array, 1, &last) && last == 6, last);
    check("that's in use", SafeArrayDestroy(array) == (int)0x8002000D, 0);
    SafeArrayUnaccessData(array);
    check("and then isn't", !SafeArrayDestroy(array), 0);
}

// -----| type |-----

static I32 wide(H dc, const W *family, const W *text, int n) {
    I32 size[2] = {0};
    H font = CreateFontW(-200, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, family), old = SelectObject(dc, font);
    GetTextExtentPoint32W(dc, text, n, size);
    SelectObject(dc, old);
    DeleteObject(font);
    return size[0];
}
#define NEAR(got, want) ((got) >= (want) - 1 && (got) <= (want) + 1)

#define CALL(o, slot, ...) ((int (*)(void *, ...))(*(void ***)(o))[slot])(o, ##__VA_ARGS__)

static void type(void) {
    // As wide as Windows' own, at 200 pixels to the em.
    H dc = CreateCompatibleDC(0);
    I32 w = wide(dc, L"Arial", L"W", 1), i = wide(dc, L"Arial", L"i", 1);
    check("GDI: Arial's W", NEAR(w, 189), w);
    check("GDI: Arial's i", NEAR(i, 44), i);
    w = wide(dc, L"Times New Roman", L"W", 1);
    check("GDI: Times New Roman's W", NEAR(w, 189), w);
    w = wide(dc, L"Times New Roman", L"a", 1);
    check("GDI: Times New Roman's a", NEAR(w, 89), w);
    w = wide(dc, L"Courier New", L"i", 1);
    check("GDI: Courier New's i", NEAR(w, 120), w);

    static const struct { U32 a; W b, c; U8 d[8]; } iid = {0xb859ee5a, 0xd838, 0x4b5b, {0xa2, 0xe8, 0x1a, 0xdc, 0x7d, 0x93, 0xdb, 0x48}};
    void **factory = 0, *fonts = 0;
    int r = DWriteCreateFactory(0, &iid, &factory);
    check("DirectWrite", !r && factory && !CALL(factory, 3, &fonts, 0) && fonts, r);
    if (!fonts) return;
    static const struct { const W *name; W letter; U32 advance; } want[] = {
        {L"Arial", 'W', 1933}, {L"arial", 'i', 455}, {L"Times New Roman", 'a', 909}, {L"Courier New", 'i', 1229}, {L"Segoe UI", 'n', 0},
    };
    for (int k = 0; k < 5; k++) {
        U32 index = 0, letter = want[k].letter;
        int there = 0;
        void *family = 0, *font = 0, *bold = 0, *face = 0;
        r = CALL(fonts, 5, want[k].name, &index, &there);
        check("a family by name", !r && there, k);
        if (!there) continue;
        CALL(fonts, 4, index, &family);
        CALL(family, 7, 400, 5, 0, &font);
        CALL(family, 7, 700, 5, 2, &bold);
        check("its regular face", font && CALL(font, 4) == 400 && CALL(font, 6) == 0, k);
        check("its bold italic one", bold && CALL(bold, 4) == 700 && CALL(bold, 6) == 2 && CALL(bold, 10) == 0, k);
        CALL(font, 13, &face);
        W glyph = 0, metrics[14] = {0};
        I32 g[7] = {0};
        r = CALL(face, 11, &letter, 1, &glyph);
        check("a letter's glyph", !r && glyph, r);
        CALL(face, 8, metrics);
        r = CALL(face, 10, &glyph, 1, g, 0);
        check("how wide it is", !r && metrics[0] == 2048 && (!want[k].advance || (U32)g[1] == want[k].advance), g[1]);
        // The face has to say it's that family: Chromium looks.
        const U8 *names = 0;
        void *context;
        U32 size = 0, n = len(want[k].name);
        there = 0;
        CALL(face, 12, 0x656D616E, &names, &size, &context, &there);
        int said = 0;
        for (U32 a = 0; there && a + 2 * n <= size; a++) {
            U32 m = 0;
            while (m < n && !names[a + 2 * m] && (names[a + 2 * m + 1] | 32) == (want[k].name[m] | 32)) m++;
            said |= m == n;
        }
        check("the name in the face's own table", said, k);
        void *all[] = {face, bold, font, family};
        for (int j = 0; j < 4; j++) CALL(all[j], 2);
    }
    U32 index;
    int there = 1;
    r = CALL(fonts, 5, L"No Such Family", &index, &there);
    check("a family that isn't there", !r && !there, r);
    CALL(fonts, 2);
    CALL(factory, 2);
}

void start(void) {
    handles();
    sddl();
    regions();
    files();
    type();
    out(failed ? "page1: FAILED\n" : "page1: pass\n");
    ExitProcess(failed ? 1 : 0);
}
