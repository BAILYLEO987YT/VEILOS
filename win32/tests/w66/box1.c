// AppContainers (BROWSER_DESIGN.md, B6): what a program in one can reach. box1
// starts itself in containers with different capabilities, one of them a less
// privileged one, and each tries to get at what isn't for it. Chrome's network
// process is in one. No C runtime and no SDK (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef unsigned short W;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)
#define ME ((H)-1)
#define HKCU ((H)(U64)0xFFFFFFFF80000001)
#define HKLM ((H)(U64)0xFFFFFFFF80000002)

IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP U32 GetLastError(void);

IMP W *GetCommandLineW(void);
IMP U32 GetModuleFileNameW(H, W *, U32);
IMP H LoadLibraryW(const W *);
IMP H CreateFileW(const W *, U32, U32, void *, U32, U32, H);
IMP int DeleteFileW(const W *);
IMP U32 GetFileAttributesW(const W *);
IMP int CloseHandle(H);
IMP U32 WaitForSingleObject(H, U32);
IMP int GetExitCodeProcess(H, U32 *);
IMP int TerminateProcess(H, U32);
IMP U32 GetCurrentProcessId(void);
IMP H OpenProcess(U32, int, U32);
IMP H CreateEventW(void *, int, int, const W *);
IMP H OpenEventW(U32, int, const W *);
IMP int CreateProcessW(const W *, W *, void *, void *, int, U32, void *, const W *, void *, void *);
IMP int InitializeProcThreadAttributeList(void *, U32, U32, U64 *);
IMP int UpdateProcThreadAttribute(void *, U32, U64, const void *, U64, void *, U64 *);
IMP H CreateWindowExW(U32, const W *, const W *, U32, int, int, int, int, H, H, H, void *);
IMP int RegOpenKeyExW(H, const W *, U32, U32, H *);
IMP int RegCreateKeyExW(H, const W *, U32, W *, U32, U32, void *, H *, U32 *);
IMP int DeriveAppContainerSidFromAppContainerName(const W *, U8 **);
IMP int CreateAppContainerToken(H, void *, H *);
IMP int ConvertStringSidToSidW(const W *, U8 **);
IMP int ConvertSidToStringSidW(const U8 *, W **);
IMP int ConvertStringSecurityDescriptorToSecurityDescriptorW(const W *, U32, void **, U32 *);
IMP int EqualSid(const void *, const void *);
IMP int OpenProcessToken(H, U32, H *);
IMP int GetTokenInformation(H, U32, void *, U32, U32 *);
IMP int DuplicateTokenEx(H, U32, void *, U32, U32, H *);
IMP int ImpersonateLoggedOnUser(H);
IMP int RevertToSelf(void);
IMP int AccessCheck(void *, H, U32, void *, void *, U32 *, U32 *, int *);
IMP int WSAStartup(W, void *);
IMP int WSAGetLastError(void);
IMP U64 socket(int, int, int);
IMP int bind(U64, const void *, int);
IMP int listen(U64, int);
IMP int connect(U64, const void *, int);
IMP int closesocket(U64);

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

#define NAME L"veilos.box1"
#define SECRET L"C:\\home\\rig\\box1-secret.txt"
#define PORT 4711
enum { SOCKET_NONE, SOCKET_OUT, SOCKET_NEAR };

static U32 opens(const W *path, U32 access) {
    H h = CreateFileW(path, access, 7, 0, access & 0x40000000 ? 4 : 3, 0, 0);
    if (h == (H)-1) return GetLastError();
    CloseHandle(h);
    return 0;
}
static U32 event(const W *name) {
    H h = OpenEventW(2, 0, name);
    if (!h) return GetLastError();
    CloseHandle(h);
    return 0;
}
static int number(U32 class) {
    H t; U32 v = ~0u, n;
    OpenProcessToken(ME, 8, &t);
    if (!GetTokenInformation(t, class, &v, 4, &n)) v = ~0u;
    CloseHandle(t);
    return (int)v;
}

// In the container: `kind` 'p' plain, 'o' may go out to the internet, 'n' and
// to what's near, 'l' less privileged.
static void child(W kind, U32 parent) {
    static U8 wsa[512]; static U64 b[64]; U32 n; U32 e; H k, h, t;
    who = kind == 'p' ? "plain" : kind == 'o' ? "out" : kind == 'n' ? "near" : "less";
    int less = kind == 'l';
    U8 *own; W *text;
    check("it's told", number(29) == 1, number(29));
    check("how privileged", number(46) == less, number(46));
    DeriveAppContainerSidFromAppContainerName(NAME, &own);
    OpenProcessToken(ME, 0xA, &t);
    check("its container", GetTokenInformation(t, 31, b, sizeof b, &n) && EqualSid((void *)b[0], own), GetLastError());
    check("its capabilities", GetTokenInformation(t, 30, b, sizeof b, &n) && (U32)b[0] == (kind == 'n' ? 2 : kind == 'o'), b[0]);
    check("low integrity", GetTokenInformation(t, 25, b, sizeof b, &n) && *(U32 *)(b[0] + 8) == 0x1000, 0);

    check("read the user's file", (e = opens(SECRET, 0x80000000)) == 5, e);
    check("look at it", GetFileAttributesW(SECRET) == ~0u, 0);
    check("write it", (e = opens(SECRET, 0x40000000)) == 5, e);
    check("delete it", !DeleteFileW(SECRET), 0);
    check("a file for everybody", (e = opens(L"C:\\tmp\\box1.txt", 0x40000000)) == 5, e);
    check("another program's folder", (e = opens(L"C:\\tests\\w1test.exe", 0x80000000)) == 5, e);
    check("the system's", !(e = opens(L"C:\\system\\ntdll.dll", 0x80000000)), e);
    check("to write", (e = opens(L"C:\\system\\ntdll.dll", 0x40000000)) != 0, e);
    check("its DLLs", LoadLibraryW(L"winspool.drv") != 0, GetLastError());

    h = CreateEventW(0, 1, 0, L"box1-own"); // (Not the user's by that name.)
    check("an event of its own", h && GetLastError() != 183, GetLastError());
    check("... by its name", !(e = event(L"box1-own")), e);
    check("the parent's isn't there", (e = event(L"box1-parent")) == 2, e);
    check("... nor by its whole name", (e = event(L"Global\\box1-parent")) == 5, e);
    check("one with no list", (e = event(L"Global\\box1-open")) == 5, e);
    check("one for every container", (e = event(L"Global\\box1-all")) == (less ? 5 : 0), e);
    check("one for less privileged ones too", !(e = event(L"Global\\box1-less")), e);
    check("one for this container", !(e = event(L"Global\\box1-this")), e);
    check("one for the container but not the user", (e = event(L"Global\\box1-only")) == 5, e);
    check("one for a capability", (e = event(L"Global\\box1-out")) == (kind == 'o' || kind == 'n' ? 0 : 5), e);

    check("the parent", !OpenProcess(0x10, 0, parent), 0);
    check("to look at", !OpenProcess(0x1000, 0, parent), 0);
    check("write the registry", RegCreateKeyExW(HKCU, L"Software\\box1", 0, 0, 0, 6, 0, &k, 0) == 5, 0);
    e = RegOpenKeyExW(HKLM, L"SOFTWARE", 0, 0x20019, &k);
    check("read the machine's", e == (less ? 5 : 0), e);
    check("a window", !CreateWindowExW(0, L"STATIC", L"x", 0, 0, 0, 9, 9, 0, 0, 0, 0), 0);

    // A container in a container, with more: no.
    U8 *near; ConvertStringSidToSidW(L"S-1-15-3-3", &near);
    U64 caps[2] = {(U64)near, 4}, what[3] = {(U64)own, (U64)caps, 1};
    check("more capabilities", !CreateAppContainerToken(t, what, &h), 0);

    WSAStartup(0x202, wsa);
    U64 s = socket(2, 1, 6);
    if (kind == 'p' || less) {
        check("no socket", s == ~0ull && WSAGetLastError() == 10013, WSAGetLastError());
    } else {
        U8 to[16] = {2, 0, PORT >> 8, PORT & 255, 127, 0, 0, 1};
        check("a socket", s != ~0ull, WSAGetLastError());
        int r = connect(s, to, 16), w = WSAGetLastError();
        if (kind == 'o') check("not this machine", r && w == 10013, w); else check("this machine", !r, w);
        U64 l = socket(2, 1, 6);
        bind(l, (U8[16]){2, 0, 0, 0, 127, 0, 0, 1}, 16);
        r = listen(l, 1), w = WSAGetLastError();
        if (kind == 'o') check("not to be a server", r && w == 10013, w); else check("to be one", !r, w);
        closesocket(l); closesocket(s);
    }
    ConvertSidToStringSidW(own, &text);
    ExitProcess(failed ? 1 : 0x42);
}

static H named(const W *name, const W *sddl) {
    U64 sa[3] = {24, 0, 0};
    if (sddl) {
        void *sd;
        check("a list", ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl, 1, &sd, 0), GetLastError());
        sa[1] = (U64)sd;
    }
    return CreateEventW(sddl ? sa : 0, 1, 0, name);
}

void start(void) {
    const W *c = GetCommandLineW();
    while (*c && *c != ' ') c++;
    while (*c == ' ') c++;
    if (*c) child(*c, (c[2] - '0') * 10 + c[3] - '0');
    U8 *own, *sid, *cap[2]; U32 n;
    static U8 wsa[512];

    // Windows' own names for these.
    DeriveAppContainerSidFromAppContainerName(L"Microsoft.WindowsCalculator_8wekyb3d8bbwe", &sid);
    ConvertStringSidToSidW(L"S-1-15-2-466767348-3739614953-2700836392-1801644223-4227750657-1087833535-2488631167", &own);
    check("a container's SID", EqualSid(sid, own), *(U32 *)(sid + 12));
    check("no name", DeriveAppContainerSidFromAppContainerName(L"", &sid) < 0, 0);
    DeriveAppContainerSidFromAppContainerName(NAME, &own);
    ConvertStringSidToSidW(L"S-1-15-3-1", &cap[0]);
    ConvertStringSidToSidW(L"S-1-15-3-3", &cap[1]);

    H f = CreateFileW(SECRET, 0x40000000, 0, 0, 2, 0, 0);
    WriteFile(f, "secret", 6, &n, 0); CloseHandle(f);
    named(L"box1-parent", 0);
    named(L"box1-open", L"D:NO_ACCESS_CONTROL");
    named(L"box1-all", L"D:(A;;GA;;;WD)(A;;GA;;;S-1-15-2-1)");
    named(L"box1-less", L"D:(A;;GA;;;WD)(A;;GA;;;S-1-15-2-2)");
    named(L"box1-out", L"D:(A;;GA;;;WD)(A;;GA;;;S-1-15-3-1)");
    static W list[300]; W *text, *p = list;
    ConvertSidToStringSidW(own, &text);
    for (const W *q = L"D:(A;;GA;;;WD)(A;;GA;;;"; *q;) *p++ = *q++;
    for (const W *q = text; *q;) *p++ = *q++;
    *p++ = ')'; *p = 0;
    named(L"box1-this", list);
    p = list;
    for (const W *q = L"D:(A;;GA;;;"; *q;) *p++ = *q++;
    for (const W *q = text; *q;) *p++ = *q++;
    *p++ = ')'; *p = 0;
    named(L"box1-only", list);
    WSAStartup(0x202, wsa);
    U64 l = socket(2, 1, 6);
    U8 at[16] = {2, 0, PORT >> 8, PORT & 255, 127, 0, 0, 1};
    check("a server", !bind(l, at, 16) && !listen(l, 5), WSAGetLastError());

    static W self[300], line[] = L"box1 ? 00";
    GetModuleFileNameW(0, self, 300);
    U32 me = GetCurrentProcessId();
    line[7] = '0' + me / 10; line[8] = '0' + me % 10;
    static const char *names[] = {"a plain one", "one that may go out", "one that may go near too", "a less privileged one"};
    for (int i = 0; i < 4; i++) {
        U64 caps[4] = {(U64)cap[0], 4, (U64)cap[1], 4}, what[3] = {(U64)own, (U64)caps, i == 1 ? 1 : i == 2 ? 2 : 0};
        U64 attributes[32], size = sizeof attributes, startup[14], s[3]; U32 out_ = 1, code = 0;
        InitializeProcThreadAttributeList(attributes, 2, 0, &size);
        check("say which", UpdateProcThreadAttribute(attributes, 0, 0x20009, what, 24, 0, 0), GetLastError());
        if (i == 3) check("less", UpdateProcThreadAttribute(attributes, 0, 0x2000F, &out_, 4, 0, 0), GetLastError());
        memset(startup, 0, sizeof startup);
        *(U32 *)startup = 112; startup[13] = (U64)attributes;
        line[5] = "ponl"[i];
        if (!CreateProcessW(self, line, 0, 0, 0, 0x80000, 0, 0, startup, s)) { check(names[i], 0, GetLastError()); continue; }
        if (WaitForSingleObject((H)s[0], 30000)) TerminateProcess((H)s[0], 99);
        GetExitCodeProcess((H)s[0], &code);
        check(names[i], code == 0x42, code);
        CloseHandle((H)s[0]); CloseHandle((H)s[1]);
    }
    closesocket(l);

    // A token for one, to ask by and to act by.
    U64 what[3] = {(U64)own, 0, 0}; H me_, box, thread;
    OpenProcessToken(ME, 0xF01FF, &me_);
    check("not a user's SID", ({ U64 bad[3] = {(U64)cap[0], 0, 0}; !CreateAppContainerToken(me_, bad, &box); }), 0);
    check("a token", CreateAppContainerToken(me_, what, &box) && DuplicateTokenEx(box, 0xE, 0, 2, 2, &thread), GetLastError());
    static const W *LISTS[] = {L"O:WDG:WDD:(A;;0x1;;;WD)", L"O:WDG:WDD:(A;;0x1;;;WD)(A;;0x1;;;S-1-15-2-1)"};
    for (int i = 0; i < 2; i++) {
        void *sd; U32 map[4] = {1, 2, 4, 7}, set[8], length = sizeof set, granted = 0; int yes = -1;
        ConvertStringSecurityDescriptorToSecurityDescriptorW(LISTS[i], 1, &sd, 0);
        check("AccessCheck", AccessCheck(sd, thread, 1, map, set, &length, &granted, &yes) && yes == i, GetLastError());
    }
    check("act by it", ImpersonateLoggedOnUser(thread), GetLastError());
    U32 e = opens(SECRET, 0x80000000);
    RevertToSelf();
    check("... and not read the file", e == 5, e);
    check("the user can", !opens(SECRET, 0x80000000), GetLastError());
    DeleteFileW(SECRET);
    out(failed ? "box1: FAILED\n" : "box1: all passed\n");
    ExitProcess(failed != 0);
}
