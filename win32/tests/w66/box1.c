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
IMP U64 accept(U64, void *, int *);
IMP int ioctlsocket(U64, int, U32 *);
IMP int WSADuplicateSocketW(U64, U32, void *);
IMP U64 WSASocketW(int, int, int, const void *, U32, U32);
IMP int SetEvent(H);
IMP H CreateFileMappingW(H, void *, U32, U32, U32, const W *);
IMP H OpenFileMappingW(U32, int, const W *);
IMP void *MapViewOfFile(H, U32, U32, U32, U64);
IMP int CopyFileW(const W *, const W *, int);
IMP int SetFileSecurityW(const W *, U32, void *);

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
#define ITS_PORT 4712 // a server in a container has this one
#define NATIVE L"C:\\home\\rig\\box1-native.exe"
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

// What connecting to 127.0.0.1 (or `ip`) says.
static U32 reach(U64 s, U32 ip, int port) {
    U8 to[16] = {2, 0, port >> 8, port & 255, ip >> 24, ip >> 16, ip >> 8, ip};
    return connect(s, to, 16) ? WSAGetLastError() : 0;
}
#define HOME 0x7F000001
static U32 reach_new(U32 ip, int port) {
    U64 s = socket(2, 1, 6); U32 e = reach(s, ip, port);
    closesocket(s);
    return e;
}
static U32 wait_for(const W *name) {
    H h = OpenEventW(0x100002, 0, name);
    return h ? WaitForSingleObject(h, 30000) : GetLastError();
}

// This machine's ports, to programs in containers that may go near: 's' has a
// server, 't' is in the same container, 'm' in another, and 'h' was given a
// socket that the user's own program made.
static void ports(W kind) {
    static U8 wsa[512]; U32 e;
    WSAStartup(0x202, wsa);
    who = kind == 's' ? "a server" : kind == 't' ? "its like" : kind == 'm' ? "another container" : "given a socket";
    if (kind == 's') {
        U8 at[16] = {2, 0, ITS_PORT >> 8, ITS_PORT & 255, 127, 0, 0, 1};
        U64 l = socket(2, 1, 6);
        check("a server", !bind(l, at, 16) && !listen(l, 5), WSAGetLastError());
        check("reach itself", !(e = reach_new(HOME, ITS_PORT)), e);
        check("and hear it", accept(l, 0, 0) != ~0ull, WSAGetLastError());
        SetEvent(OpenEventW(2, 0, L"Global\\box1-ready"));
        check("the others are done", !(e = wait_for(L"Global\\box1-done")), e);
    } else if (kind == 'h') {
        check("it's given", !(e = wait_for(L"Global\\box1-given")), e);
        U8 *info = MapViewOfFile(OpenFileMappingW(4, 0, L"Global\\box1-info"), 4, 0, 0, 0);
        check("what it's told", info != 0, GetLastError());
        if (info) {
            U64 s = WSASocketW(-1, -1, -1, info, 0, 1);
            check("the socket", s != ~0ull, WSAGetLastError());
            check("... reaches the user's server", !(e = reach(s, HOME, PORT)), e);
        }
        check("its own doesn't", (e = reach_new(HOME, PORT)) == 10013, e);
    } else {
        e = reach_new(HOME, ITS_PORT);
        check("the server", e == (kind == 't' ? 0 : 10013), e);
        check("the user's", (e = reach_new(HOME, PORT)) == 10013, e);
    }
    ExitProcess(failed ? 1 : 0x42);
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

    // A native app isn't held by tokens, so a container can't start one.
    U64 si[14] = {112}, pi[3];
    static W native[] = L"native";
    check("read a native app", !(e = opens(NATIVE, 0x80000000)), e);
    int ran = CreateProcessW(NATIVE, native, 0, 0, 0, 0, 0, 0, si, pi);
    check("start it", !ran && GetLastError() == 5, ran ? 0 : GetLastError());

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
        check("not this machine", r && w == 10013, w);
        U32 one = 1, own_ip = 0x0A00020F; // 10.0.2.15, QEMU's for it
        ioctlsocket(s, 0x8004667E, &one);
        check("... nor by not waiting for it", (e = reach(s, HOME, PORT)) == 10013, e);
        check("... and it can't tell what's there", (e = reach_new(HOME, 4)) == 10013, e);
        check("... nor by its address on the network", (e = reach_new(own_ip, PORT)) == 10013, e);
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

// This program again, in the container `sid` with `n` capabilities.
static H again(U8 *sid, U64 *caps, U32 n, W kind, U32 *pid) {
    static W self[300], line[] = L"box1 ?";
    U64 attributes[32], size = sizeof attributes, startup[14], s[3] = {0}, what[3] = {(U64)sid, (U64)caps, n};
    GetModuleFileNameW(0, self, 300);
    InitializeProcThreadAttributeList(attributes, 1, 0, &size);
    UpdateProcThreadAttribute(attributes, 0, 0x20009, what, 24, 0, 0);
    memset(startup, 0, sizeof startup);
    *(U32 *)startup = 112; startup[13] = (U64)attributes;
    line[5] = kind;
    check("another program", CreateProcessW(self, line, 0, 0, 0, 0x80000, 0, 0, startup, s), GetLastError());
    if (pid) *pid = (U32)s[2];
    return (H)s[0];
}
static void ended(const char *what, H p) {
    U32 code = 0;
    if (WaitForSingleObject(p, 30000)) TerminateProcess(p, 99);
    GetExitCodeProcess(p, &code);
    check(what, code == 0x42, code);
}

// This machine's ports: who meets whom.
static void meetings(U8 *own, U64 *near) {
    static const W ALL[] = L"D:(A;;GA;;;WD)(A;;GA;;;S-1-15-2-1)";
    static U8 room[628]; U8 *other; void *sd; U32 pid, e;
    DeriveAppContainerSidFromAppContainerName(L"veilos.box2", &other);
    H ready = named(L"box1-ready", ALL), done = named(L"box1-done", ALL), given = named(L"box1-given", ALL);
    H server = again(own, near, 1, 's', 0);
    check("its server", !WaitForSingleObject(ready, 30000), 0);
    check("not for the user's programs", (e = reach_new(HOME, ITS_PORT)) == 10061, e);
    ended("in the same container", again(own, near, 1, 't', 0));
    ended("in another", again(other, near, 1, 'm', 0));
    SetEvent(done);
    ended("the server", server);

    // A socket for another program, and for this one.
    ConvertStringSecurityDescriptorToSecurityDescriptorW(ALL, 1, &sd, 0);
    U64 sa[3] = {24, (U64)sd, 0};
    U8 *info = MapViewOfFile(CreateFileMappingW((H)-1, sa, 4, 0, 4096, L"box1-info"), 2, 0, 0, 0);
    U64 s = socket(2, 1, 6), t = 0;
    H h = again(own, near, 1, 'h', &pid);
    check("give it a socket", info && !WSADuplicateSocketW(s, pid, info), WSAGetLastError());
    SetEvent(given);
    ended("one given a socket", h);
    check("give itself one", !WSADuplicateSocketW(s, GetCurrentProcessId(), room) && (t = WSASocketW(-1, -1, -1, room, 0, 1)) != ~0ull && t != s, WSAGetLastError());
    closesocket(s);
    check("... that goes on by itself", closesocket(t) == 0, WSAGetLastError());
    check("... and is gone", closesocket(t) && WSAGetLastError() == 10038, WSAGetLastError());
    check("no socket", WSADuplicateSocketW(0x7770, pid, room) && WSAGetLastError() == 10038, WSAGetLastError());
    s = socket(2, 2, 17);
    check("nowhere to say it", WSADuplicateSocketW(s, GetCurrentProcessId(), 0) && WSAGetLastError() == 10014, WSAGetLastError());
    check("nobody there", WSADuplicateSocketW(s, 0x7FFFFFF0, room) && WSAGetLastError() == 10022, WSAGetLastError());
    closesocket(s);
}

void start(void) {
    const W *c = GetCommandLineW();
    while (*c && *c != ' ') c++;
    while (*c == ' ') c++;
    if (*c == 's' || *c == 't' || *c == 'm' || *c == 'h') ports(*c);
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

    // A native app that containers may read and run.
    void *anyone;
    check("a native app", CopyFileW(L"C:\\tests\\hello_native_c.exe", NATIVE, 0), GetLastError());
    ConvertStringSecurityDescriptorToSecurityDescriptorW(L"D:(A;;GA;;;WD)(A;;GRGX;;;S-1-15-2-1)(A;;GRGX;;;S-1-15-2-2)", 1, &anyone, 0);
    check("... for containers", SetFileSecurityW(NATIVE, 4, anyone), GetLastError());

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
    meetings(own, (U64[2]){(U64)cap[1], 4});
    closesocket(l);
    DeleteFileW(NATIVE);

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
