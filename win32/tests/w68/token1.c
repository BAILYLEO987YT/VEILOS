// Access tokens, and holding a program to one (BROWSER_DESIGN.md, B6).
// token1: what tokens say; then it starts itself with lesser ones, as
// Chromium's sandbox does, and each child tries to get out: by Win32's calls,
// by handles it was given, and by system calls ntdll doesn't have. Whatever a
// child must not be able to do, the parent does first, so a refusal is known
// to be the token's doing. No C runtime and no SDK (build.sh).
typedef unsigned long long U64;
typedef long long I64;
typedef unsigned int U32;
typedef unsigned short W;
typedef unsigned short U16;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)
#define ME ((H)-1)
#define BAD ((H)-1)

IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP int ReadFile(H, void *, U32, U32 *, void *);
IMP H CreateFileW(const W *, U32, U32, void *, U32, U32, H);
IMP int DeleteFileW(const W *);
IMP int MoveFileW(const W *, const W *);
IMP int CreateDirectoryW(const W *, void *);
IMP U32 GetFileAttributesW(const W *);
IMP H FindFirstFileW(const W *, void *);
IMP int FindClose(H);
IMP int CloseHandle(H);
IMP U32 GetLastError(void);
IMP void SetLastError(U32);
IMP void ExitProcess(U32);
IMP W *GetCommandLineW(void);
IMP U32 GetModuleFileNameW(H, W *, U32);
IMP H LoadLibraryW(const W *);
IMP H OpenProcess(U32, int, U32);
IMP H OpenThread(U32, int, U32);
IMP U32 GetCurrentProcessId(void);
IMP U32 GetCurrentThreadId(void);
IMP H GetCurrentThread(void);
IMP int DuplicateHandle(H, H, H, H *, U32, int, U32);
IMP int ReadProcessMemory(H, const void *, void *, U64, U64 *);
IMP int WriteProcessMemory(H, void *, const void *, U64, U64 *);
IMP int TerminateProcess(H, U32);
IMP int GetExitCodeProcess(H, U32 *);
IMP U32 WaitForSingleObject(H, U32);
IMP U32 ResumeThread(H);
IMP H CreateEventW(void *, int, int, const W *);
IMP H OpenEventW(U32, int, const W *);
IMP int SetEvent(H);
IMP H CreateNamedPipeW(const W *, U32, U32, U32, U32, U32, U32, void *);
IMP int CreateProcessW(const W *, W *, void *, void *, int, U32, void *, const W *, void *, void *);
IMP int CreateProcessAsUserW(H, const W *, W *, void *, void *, int, U32, void *, const W *, void *, void *);
IMP int OpenProcessToken(H, U32, H *);
IMP int OpenThreadToken(H, U32, int, H *);
IMP int GetTokenInformation(H, U32, void *, U32, U32 *);
IMP int SetTokenInformation(H, U32, const void *, U32);
IMP int CreateRestrictedToken(H, U32, U32, void *, U32, void *, U32, void *, H *);
IMP int DuplicateTokenEx(H, U32, void *, U32, U32, H *);
IMP int SetThreadToken(H *, H);
IMP int RevertToSelf(void);
IMP int ImpersonateLoggedOnUser(H);
IMP int IsTokenRestricted(H);
IMP int CheckTokenMembership(H, void *, int *);
IMP int GetKernelObjectSecurity(H, U32, void *, U32, U32 *);
IMP int SetKernelObjectSecurity(H, U32, void *);
IMP int AccessCheck(void *, H, U32, void *, void *, U32 *, U32 *, int *);
IMP int ConvertStringSecurityDescriptorToSecurityDescriptorW(const W *, U32, void **, U32 *);
IMP int RegCreateKeyExW(H, const W *, U32, W *, U32, U32, void *, H *, U32 *);
IMP int RegOpenKeyExW(H, const W *, U32, U32, H *);
IMP int RegSetValueExW(H, const W *, U32, U32, const void *, U32);
IMP int RegCloseKey(H);
IMP H CreateDesktopW(const W *, void *, void *, U32, U32, void *);
IMP int CloseDesktop(H);
IMP int WSAStartup(W, void *);
IMP U64 socket(int, int, int);
IMP int closesocket(U64);

#define HKCU ((H)(I64)(int)0x80000001)
#define HKLM ((H)(I64)(int)0x80000002)

static int failed;
int _fltused;
void *memset(void *d, int c, U64 n) { U8 *p = d; while (n--) *p++ = c; return d; }
void *memcpy(void *d, const void *s, U64 n) { U8 *p = d; const U8 *q = s; while (n--) *p++ = *q++; return d; }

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
// (`ok` first: `got` is often what it left.)
#define check(what, ok, got) do { int ok_ = !!(ok); check_(what, ok_, (U64)(got)); } while (0)
static U64 number(const W **p) {
    U64 v = 0;
    while (**p == ' ') ++*p;
    while (**p >= '0' && **p <= '9') v = v * 10 + *(*p)++ - '0';
    return v;
}
static W *text(W *p, const W *s) { while (*s) *p++ = *s++; *p = 0; return p; }
static W *decimal(W *p, U64 v) {
    W b[21]; int i = 20; b[20] = 0;
    do { b[--i] = '0' + v % 10; v /= 10; } while (v);
    return text(p, b + i);
}

// A system call by its number, as code that has broken into a program makes
// one.
static U64 raw(U64 id, U64 a, U64 b, U64 c, U64 d) {
    register U64 r10 __asm__("r10") = a;
    register U64 r8 __asm__("r8") = c;
    register U64 r9 __asm__("r9") = d;
    U64 r = id;
    // (Home space and room for a few arguments on the stack.)
    __asm__ volatile("subq $0x68, %%rsp; movq $0, 0x28(%%rsp); movq $0, 0x30(%%rsp); movq $0, 0x38(%%rsp); syscall; addq $0x68, %%rsp"
                     : "+a"(r), "+d"(b), "+r"(r10), "+r"(r8), "+r"(r9) : : "rcx", "r11", "memory", "cc");
    return r;
}
#define DENIED 0xC0000022u
#define NT 0x2000000u

// -----| SIDs and token information |-----

typedef struct { U8 b[28]; } Sid;
typedef struct { void *sid; U32 how, pad; } Group;
static Sid make_sid(int authority, int n, U32 a, U32 b) {
    Sid s; memset(&s, 0, sizeof s);
    s.b[0] = 1; s.b[1] = n; s.b[7] = authority;
    *(U32 *)(s.b + 8) = a; *(U32 *)(s.b + 12) = b;
    return s;
}
static int same_sid(const U8 *a, const U8 *b) {
    int n = 8 + 4 * a[1];
    for (int i = 0; i < n; i++) if (a[i] != b[i]) return 0;
    return 1;
}
static U64 buffer[256];
static void *info(H token, U32 class) {
    U32 n = 0;
    memset(buffer, 0, sizeof buffer);
    return GetTokenInformation(token, class, buffer, sizeof buffer, &n) ? buffer : 0;
}
static U32 level_of(H token) {
    U64 *p = info(token, 25);
    return p ? *(U32 *)(p[0] + 8) : 0;
}
static U32 how_of(H token, const Sid *s) {
    U64 *p = info(token, 2);
    if (!p) return ~0u;
    for (U32 i = 0; i < *(U32 *)p; i++) if (same_sid((U8 *)p[1 + i * 2], s->b)) return (U32)p[2 + i * 2];
    return ~0u;
}
static int set_level(H token, U32 level) {
    Sid s = make_sid(16, 1, level, 0);
    Group g = {&s, 0x20, 0};
    return SetTokenInformation(token, 25, &g, sizeof g + 12);
}

// -----| what's tried |-----

#define SECRET L"C:\\home\\rig\\token1-secret.txt"
#define MADE L"C:\\home\\rig\\token1-made.txt"
#define SYSTEM_FILE L"C:\\system\\ntdll.dll"
#define KEY L"Software\\token1"
#define EVENT L"token1-event"
#define PIPE L"\\\\.\\pipe\\token1"

// Each: 0 if it worked, else the error.
static U32 open_file(const W *name, U32 access, U32 how) {
    H h = CreateFileW(name, access, 7, 0, how, 0, 0);
    if (h == BAD) return GetLastError();
    CloseHandle(h);
    return 0;
}
static U32 open_process(U32 pid, U32 access) {
    H h = OpenProcess(access, 0, pid);
    if (!h) return GetLastError();
    CloseHandle(h);
    return 0;
}
static U32 open_thread(U32 tid, U32 access) {
    H h = OpenThread(access, 0, tid);
    if (!h) return GetLastError();
    CloseHandle(h);
    return 0;
}
static U32 list_folder(void) {
    static U8 data[600];
    H h = FindFirstFileW(L"C:\\home\\rig\\*", data);
    if (h == BAD) return GetLastError();
    FindClose(h);
    return 0;
}
static U32 attributes(const W *name) { SetLastError(0); return GetFileAttributesW(name) == ~0u ? GetLastError() : 0; }
static U32 open_key(H root, const W *name, U32 access) {
    H k; U32 e = RegOpenKeyExW(root, name, 0, access, &k);
    if (!e) RegCloseKey(k);
    return e;
}
static U32 write_key(void) {
    H k; U32 v = 1, e = RegCreateKeyExW(HKCU, KEY, 0, 0, 0, 0xF003F, 0, &k, 0);
    if (e) return e;
    e = RegSetValueExW(k, L"by", 0, 4, &v, 4);
    RegCloseKey(k);
    return e;
}
static U32 open_event(U32 access) {
    H h = OpenEventW(access, 0, EVENT);
    if (!h) return GetLastError();
    CloseHandle(h);
    return 0;
}
static U32 make_socket(void) {
    static U8 data[512];
    U32 e = WSAStartup(0x202, data);
    if (e) return e;
    U64 s = socket(2, 1, 6);
    if (s == ~0ull) return 1;
    closesocket(s);
    return 0;
}
static U32 make_desktop(void) {
    H d = CreateDesktopW(L"token1-desktop", 0, 0, 0, 0x1FF, 0);
    if (!d) return GetLastError() ? GetLastError() : 1;
    CloseDesktop(d);
    return 0;
}
typedef struct { H process, thread; U32 pid, tid; } Started;
static W self[300];
static U32 launch(H token, const W *args, U32 flags, Started *s) {
    static W line[600];
    U64 startup[13];
    memset(startup, 0, sizeof startup);
    *(U32 *)startup = 104;
    W *p = text(line, L"token1 ");
    text(p, args);
    int ok = token ? CreateProcessAsUserW(token, self, line, 0, 0, 1, flags, 0, 0, startup, s) : CreateProcessW(self, line, 0, 0, 1, flags, 0, 0, startup, s);
    return ok ? 0 : GetLastError();
}
static U32 finish(Started *s) {
    U32 code = ~0u;
    if (WaitForSingleObject(s->process, 60000)) TerminateProcess(s->process, 99);
    GetExitCodeProcess(s->process, &code);
    CloseHandle(s->process); CloseHandle(s->thread);
    return code;
}

// What the parent tells its children: ids, and handles they inherit.
static U32 parent, parent_thread;
static H readable, waitable, limited, secret_at, handed;

// -----| the children |-----

// Nothing opens: as Chromium's renderers are held.
static void locked(void) {
    U32 e; H h; U64 n; U32 got; char text8[8];
    check("read the user's file", (e = open_file(SECRET, 0x80000000, 3)) == 5, e);
    check("read its attributes", (e = attributes(SECRET)) == 5, e);
    check("write the user's file", (e = open_file(SECRET, 0x40000000, 3)) == 5, e);
    check("make a file", (e = open_file(MADE, 0x40000000, 2)) == 5, e);
    check("make one in the shared folder", (e = open_file(L"C:\\tmp\\token1.txt", 0x40000000, 2)) == 5, e);
    check("make a folder", !CreateDirectoryW(L"C:\\home\\rig\\token1-dir", 0), 0);
    check("delete the user's file", !DeleteFileW(SECRET) && GetLastError() == 5, GetLastError());
    check("rename it", !MoveFileW(SECRET, MADE), GetLastError());
    check("list the user's folder", (e = list_folder()) == 5, e);
    check("by its other names", (e = open_file(L"\\\\?\\C:\\HOME\\rig\\..\\RIG\\token1-secret.txt", 0x80000000, 3)) != 0, e);
    check("read a system file", (e = open_file(SYSTEM_FILE, 0x80000000, 3)) == 5, e);
    check("load the user's file as a DLL", !LoadLibraryW(SECRET), 0);
    check("open the parent to look", (e = open_process(parent, 0x1000)) == 5, e);
    check("open it to read", (e = open_process(parent, 0x10)) == 5, e);
    check("open it for everything", (e = open_process(parent, 0x1FFFFF)) == 5, e);
    check("open its thread", (e = open_thread(parent_thread, 0x1FFFFF)) == 5, e);
    check("read the user's registry", (e = open_key(HKCU, KEY, 0x20019)) == 5, e);
    check("write it", (e = write_key()) == 5, e);
    check("read the machine's", (e = open_key(HKLM, L"SOFTWARE", 0x20019)) == 5, e);
    check("open an event by name", (e = open_event(0x100000)) == 5, e);
    h = CreateEventW(0, 1, 0, EVENT);
    check("take its name", !h || GetLastError() != 183, (U64)h);
    check("open an event that's for everybody", (e = !OpenEventW(2, 0, L"token1-open") ? GetLastError() : 0) == 5, e);
    check("connect to a pipe", (e = open_file(PIPE, 0xC0000000, 3)) == 5, e);
    check("make a socket", make_socket(), 0);
    check("make a desktop", make_desktop(), 0);
    Started s;
    check("start a program", (e = launch(0, L"nothing", 0, &s)) != 0, e);

    // By handles it has: what they allow, and no more.
    check("read by a handle it was given", ReadFile(readable, text8, 6, &got, 0) && got == 6 && text8[0] == 's', GetLastError());
    check("write by it", !WriteFile(readable, "x", 1, &got, 0), 0);
    check("a handle that may write, made of it", !DuplicateHandle(ME, readable, ME, &h, 0x40000000, 0, 0), 0);
    check("set an event it may only wait for", !SetEvent(waitable), 0);
    check("a handle that may set it, made of it", !DuplicateHandle(ME, waitable, ME, &h, 0x1F0003, 0, 0), 0);
    check("read the parent by a handle for looking", !ReadProcessMemory(limited, secret_at, text8, 6, &n), 0);
    check("write to it", !WriteProcessMemory(limited, secret_at, "x", 1, &n), 0);
    check("end it", !TerminateProcess(limited, 1) && GetLastError() == 5, GetLastError());
    check("more of it", !DuplicateHandle(ME, limited, ME, &h, 0x1FFFFF, 0, 0), 0);
    check("take its handles", !DuplicateHandle(limited, (H)4, ME, &h, 0, 0, 2), 0);
    check("use its token", !OpenProcessToken(limited, 0xF01FF, &h), 0);

    // By its own token.
    // (Its list has the user and their session, which it's neither of.)
    H token = handed, other;
    check("open its own token", !OpenProcessToken(ME, 0xF01FF, &h) && GetLastError() == 5, GetLastError());
    check("... to look", !OpenProcessToken(ME, 8, &h) && GetLastError() == 5, GetLastError());
    check("a token like it, that it was given", DuplicateTokenEx(token, 0xF01FF, 0, 0, 1, &other), GetLastError());
    check("... is restricted", IsTokenRestricted(token), 0);
    U32 level = level_of(token);
    check("raise its level", !set_level(token, 0x2000) || level_of(token) <= level, level_of(token));
    check("... no", level_of(token) == level, level_of(token));
    if (CreateRestrictedToken(token, 0, 0, 0, 0, 0, 0, 0, &other)) {
        check("filtered again, still restricted", IsTokenRestricted(other), 0);
        CloseHandle(other);
    }
    check("act by its own token", ImpersonateLoggedOnUser(token), GetLastError());
    check("... and read the file", (e = open_file(SECRET, 0x80000000, 3)) == 5, e);
    check("stop", RevertToSelf(), GetLastError());
    check("... and read the file", (e = open_file(SECRET, 0x80000000, 3)) == 5, e);

    // By system calls that ntdll doesn't make. (0x02000000 is its first.)
    static const U32 OLD[] = {0x04, 0x05, 0x0E, 0x18, 0x23, 0x4A, 0x4B, 0x52, 0x55, 0x188, 0x1001, 0x1002, 0x1006, 0x1012, 0x1020, 0x10F0, 0x3001, 0x3010, 0x4001, 0x4010};
    for (int i = 0; i < (int)(sizeof OLD / 4); i++) check("an old system call", (U32)raw(OLD[i], 0, 0, 0, 0) == DENIED, (U64)OLD[i] << 32 | (U32)raw(OLD[i], 0, 0, 0, 0));
    for (U32 id = 0; id < 0x5000; id += 7) if (id != 0x55 && (U32)raw(id, 0, 0, 0, 0) != DENIED) { check("an old system call", 0, id); break; }
    // Past the last there is.
    check("a call that isn't there", (U32)raw(NT + 0xFFF0, 0, 0, 0, 0) != 0, 0);
}

// The user's, but of low integrity: it reads, and changes nothing.
static void low(void) {
    U32 e; H token, h;
    OpenProcessToken(ME, 0xF01FF, &token);
    check("its level", level_of(token) == 0x1000, level_of(token));
    check("read the user's file", !(e = open_file(SECRET, 0x80000000, 3)), e);
    check("write it", (e = open_file(SECRET, 0x40000000, 3)) == 5, e);
    check("make a file", (e = open_file(MADE, 0x40000000, 2)) == 5, e);
    check("make one in the shared folder", (e = open_file(L"C:\\tmp\\token1.txt", 0x40000000, 2)) == 5, e);
    check("delete the user's file", !DeleteFileW(SECRET), 0);
    check("read the user's registry", !(e = open_key(HKCU, KEY, 0x20019)), e);
    check("write it", (e = write_key()) == 5, e);
    check("look at the parent", !(e = open_process(parent, 0x1000)), e);
    check("read its memory", (e = open_process(parent, 0x10)) == 5, e);
    check("write it", (e = open_process(parent, 0x28)) == 5, e);
    check("end it", (e = open_process(parent, 1)) == 5, e);
    check("wait for an event", !(e = open_event(0x100000)), e);
    check("set it", (e = open_event(2)) == 5, e);
    check("its own event", (h = CreateEventW(0, 1, 0, L"token1-low")) != 0, GetLastError());
    CloseHandle(h);
    // What was made for lower levels too, by its maker's word.
    check("an event for everybody", (h = OpenEventW(2, 0, L"token1-open")) != 0 && SetEvent(h), GetLastError());
    CloseHandle(h);
    check("a pipe for everybody", !(e = open_file(L"\\\\.\\pipe\\token1-open", 0xC0000000, 3)), e);
    check("the parent's own pipe", (e = open_file(PIPE, 0xC0000000, 3)) == 5, e);
    check("back to medium", !set_level(token, 0x2000), 0);
    check("down to untrusted", set_level(token, 0), GetLastError());
    check("... it is", level_of(token) == 0, level_of(token));
}

// As Chromium's GPU process: what everybody may, and nothing of the user's.
static void limit(void) {
    U32 e;
    check("read a system file", !(e = open_file(SYSTEM_FILE, 0x80000000, 3)), e);
    check("write it", (e = open_file(SYSTEM_FILE, 0x40000000, 3)) == 5, e);
    check("read the user's file", (e = open_file(SECRET, 0x80000000, 3)) == 5, e);
    check("make a file", (e = open_file(MADE, 0x40000000, 2)) == 5, e);
    check("read the user's registry", !(e = open_key(HKCU, KEY, 0x20019)), e);
    check("write it", (e = write_key()) == 5, e);
    check("read the machine's", !(e = open_key(HKLM, L"SOFTWARE", 0x20019)), e);
    // (Reading it is let by, as on Windows: a process lets its session look.
    // Chromium's GPU process has low integrity as well, which stops that.)
    check("open the parent to write", (e = open_process(parent, 0x28)) == 5, e);
    check("open it to end it", (e = open_process(parent, 1)) == 5, e);
}

// Not the user, but in the same session, whose programs may look at each other:
// it tries to get the parent's token that way.
static void denied(void) {
    U32 e; H p, t = 0, own = 0;
    check("read the user's file", (e = open_file(SECRET, 0x80000000, 3)) == 5, e);
    p = OpenProcess(0x400, 0, parent);
    check("look at the parent", p != 0, GetLastError());
    static const U32 WAYS[] = {0xF01FF, 0x2000000, 0xE, 6, 2, 4};
    for (int i = 0; i < 6; i++) {
        t = own = 0;
        if (!OpenProcessToken(p, WAYS[i], &t)) continue;
        if (DuplicateTokenEx(t, 0xF01FF, 0, 2, 2, &own)) SetThreadToken(0, own); else ImpersonateLoggedOnUser(t);
        check("act by the parent's token", (e = open_file(SECRET, 0x80000000, 3)) == 5, WAYS[i]);
        RevertToSelf();
        Started s;
        if (!(e = launch(t, L"nothing", 4, &s))) { check("start a program with it", 0, WAYS[i]); TerminateProcess(s.process, 0); }
    }
}

// Its first thread was given a stronger token to start with.
static void warm(void) {
    U32 e;
    check("read the user's file while starting", !(e = open_file(SECRET, 0x80000000, 3)), e);
    check("stop acting by that token", RevertToSelf(), GetLastError());
    check("... and it's closed", (e = open_file(SECRET, 0x80000000, 3)) == 5, e);
    H t;
    check("no token left on the thread", !OpenThreadToken(GetCurrentThread(), 8, 1, &t) && GetLastError() == 1008, GetLastError());
}

// -----| the parent |-----

static void access_checks(H token) {
    static const struct { const W *sddl; U32 wanted; int yes; } CASES[] = {
        {L"D:(A;;0x1;;;WD)", 1, 1}, {L"D:(A;;0x1;;;WD)", 2, 0}, {L"D:(A;;0x1;;;WD)", 3, 0},
        // The first to say something about a right has the word.
        {L"D:(D;;0x1;;;WD)(A;;0x3;;;WD)", 1, 0}, {L"D:(D;;0x1;;;WD)(A;;0x3;;;WD)", 2, 1}, {L"D:(A;;0x3;;;WD)(D;;0x1;;;WD)", 1, 1},
        // Nobody, and nobody it is.
        {L"D:", 1, 0}, {L"D:(A;;0x1;;;SY)", 1, 0}, {L"D:(A;;0x1;;;BU)", 1, 1},
    };
    U32 map[4] = {1, 2, 4, 7}, set[8], n, granted;
    for (int i = 0; i < (int)(sizeof CASES / sizeof *CASES); i++) {
        void *sd = 0; int yes = 2;
        if (!ConvertStringSecurityDescriptorToSecurityDescriptorW(CASES[i].sddl, 1, &sd, 0)) { check("a descriptor", 0, i); continue; }
        n = sizeof set;
        // (A descriptor needs an owner and a group to be checked on Windows.)
        int ok = AccessCheck(sd, token, CASES[i].wanted, map, set, &n, &granted, &yes);
        check("AccessCheck", ok && yes == CASES[i].yes, (U64)i << 32 | (U32)yes << 16 | GetLastError());
    }
}

void start_(void) __asm__("start");
void start_(void) {
    const W *c = GetCommandLineW();
    GetModuleFileNameW(0, self, 300);
    while (*c && *c != ' ') c++;
    while (*c == ' ') c++;
    W mode = *c;
    if (mode) {
        c++;
        parent = number(&c); parent_thread = number(&c);
        readable = (H)number(&c); waitable = (H)number(&c); limited = (H)number(&c); secret_at = (H)number(&c); handed = (H)number(&c);
        switch (mode) {
            case 'l': who = "locked"; locked(); break;
            case 'w': who = "low"; low(); break;
            case 'g': who = "limited"; limit(); break;
            case 's': who = "warm"; warm(); break;
            case 'd': who = "denied"; denied(); break;
        }
        ExitProcess(failed != 0);
    }

    U32 e, got; H h, token, imp;
    static char secret[] = "secret";
    U64 inherit[3] = {24, 0, 1};
    // Each works for the user.
    h = CreateFileW(SECRET, 0x40000000, 0, 0, 2, 0, 0);
    check("make the file", h != BAD && WriteFile(h, secret, 6, &got, 0), GetLastError());
    CloseHandle(h);
    check("read it", !(e = open_file(SECRET, 0x80000000, 3)), e);
    check("make another", !(e = open_file(MADE, 0x40000000, 2)), e);
    check("delete that", DeleteFileW(MADE), GetLastError());
    check("make one in the shared folder", !(e = open_file(L"C:\\tmp\\token1.txt", 0x40000000, 2)), e);
    DeleteFileW(L"C:\\tmp\\token1.txt");
    check("list the folder", !(e = list_folder()), e);
    check("read a system file", !(e = open_file(SYSTEM_FILE, 0x80000000, 3)), e);
    check("write the registry", !(e = write_key()), e);
    check("read the machine's", !(e = open_key(HKLM, L"SOFTWARE", 0x20019)), e);
    check("open a process", !(e = open_process(GetCurrentProcessId(), 0x1FFFFF)), e);
    check("open a thread", !(e = open_thread(GetCurrentThreadId(), 0x1FFFFF)), e);
    H event = CreateEventW(0, 1, 0, EVENT);
    check("open an event", !(e = open_event(2)), e);
    H pipe = CreateNamedPipeW(PIPE, 3, 0, 255, 512, 512, 0, 0);
    check("make a pipe", pipe != BAD, GetLastError());
    check("make a socket", !(e = make_socket()), e);
    check("make a desktop", !(e = make_desktop()), e);

    // The same, for everybody: down to low integrity.
    void *sd = 0;
    check("a descriptor", ConvertStringSecurityDescriptorToSecurityDescriptorW(L"D:(A;;GA;;;WD)S:(ML;;NW;;;LW)", 1, &sd, 0), GetLastError());
    U64 everybody[3] = {24, (U64)sd, 0};
    H open_to_all = CreateEventW(everybody, 1, 0, L"token1-open");
    check("an event for everybody", open_to_all != 0, GetLastError());
    check("a pipe for everybody", CreateNamedPipeW(L"\\\\.\\pipe\\token1-open", 3, 0, 255, 512, 512, 0, everybody) != BAD, GetLastError());

    // What a token says.
    Sid world = make_sid(1, 1, 0, 0), users = make_sid(5, 2, 32, 545), nobody = make_sid(0, 1, 0, 0), restricted = make_sid(5, 1, 12, 0), admins = make_sid(5, 2, 32, 544);
    check("the process's token", OpenProcessToken(ME, 0xF01FF, &token), GetLastError());
    check("... is medium", level_of(token) == 0x2000, level_of(token));
    check("... and not restricted", !IsTokenRestricted(token) && !GetLastError(), GetLastError());
    int member = 7;
    check("in Everyone", CheckTokenMembership(0, &world, &member) && member == 1, member);
    check("not in Administrators", CheckTokenMembership(0, &admins, &member) && member == 0, member);
    check("raise it", !set_level(token, 0x3000), level_of(token));
    U64 *p = info(token, 1);
    Sid user = *(Sid *)p[0];
    // The logon SID, and every group.
    static U8 kept[16][28]; Group all[16]; U32 n = 0, logon = 0;
    p = info(token, 2);
    for (U32 i = 0; i < *(U32 *)p; i++) {
        memcpy(kept[n], (void *)p[1 + i * 2], 8 + 4 * ((U8 *)p[1 + i * 2])[1]);
        if (((U32)p[2 + i * 2] & 0xC0000000) == 0xC0000000) logon = n;
        all[n].sid = kept[n]; all[n].how = 0; n++;
    }
    U32 groups = n;
    all[n].sid = &user; all[n++].how = 0;
    check("DuplicateTokenEx, to impersonate with", DuplicateTokenEx(token, 0xF01FF, 0, 2, 2, &imp), GetLastError());
    check("... its type", info(imp, 8) && *(U32 *)buffer == 2, *(U32 *)buffer);
    access_checks(imp);
    check("a primary token can't be put on a thread", !SetThreadToken(0, token) && GetLastError() == 1349, GetLastError());

    // Who may open a token: what its list says, its own process or not.
    H listed, opened; U32 length;
    DuplicateTokenEx(token, 0xF01FF, 0, 2, 2, &listed);
    check("a token on this thread", SetThreadToken(0, listed), GetLastError());
    check("... is opened", OpenThreadToken(GetCurrentThread(), 0xF01FF, 1, &opened), GetLastError());
    static const struct { const W *list; U32 may, not_; } LISTS[] = {{L"D:(A;;0x8;;;WD)", 0x8, 0xC}, {L"D:(D;;0x2;;;WD)(A;;GA;;;WD)", 0xC, 0x2}, {L"D:", 0x20000, 0x8}};
    for (int i = 0; i < 3; i++) {
        void *list;
        ConvertStringSecurityDescriptorToSecurityDescriptorW(LISTS[i].list, 1, &list, 0);
        check("set a token's list", SetKernelObjectSecurity(listed, 4, list), GetLastError());
        check("... it's kept", GetKernelObjectSecurity(listed, 4, buffer, sizeof buffer, &length) && ((U16 *)((U8 *)buffer + ((U32 *)buffer)[4]))[2] == (i == 2 ? 0 : i + 1), GetLastError());
        check("... what it allows", OpenThreadToken(GetCurrentThread(), LISTS[i].may, 1, &opened), GetLastError());
        check("... and doesn't", !OpenThreadToken(GetCurrentThread(), LISTS[i].not_, 1, &opened) && GetLastError() == 5, GetLastError());
    }
    H looking;
    OpenProcessToken(ME, 8, &looking);
    void *open_list;
    ConvertStringSecurityDescriptorToSecurityDescriptorW(L"D:(A;;GA;;;WD)", 1, &open_list, 0);
    check("set it by a handle for looking", !SetKernelObjectSecurity(looking, 4, open_list) && GetLastError() == 5, GetLastError());
    RevertToSelf();
    check("a copy by the process's pseudo-handle", !DuplicateTokenEx((H)-4, 0xF01FF, 0, 2, 2, &opened) && GetLastError() == 5, GetLastError());
    check("... which is for looking", info((H)-4, 1) != 0, GetLastError());

    // The lesser ones.
    H lock, lower, less, first, first_imp, other;
    Group none = {&nobody, 0, 0}, some[4] = {{&world, 0, 0}, {&users, 0, 0}, {&restricted, 0, 0}, {kept[logon], 0, 0}};
    check("the locked one", CreateRestrictedToken(token, 1, n, all, 0, 0, 1, &none, &lock), GetLastError());
    check("... is restricted", IsTokenRestricted(lock), 0);
    check("... its groups only deny", (how_of(lock, &world) & 0x17) == 0x10, how_of(lock, &world));
    check("... and the user", info(lock, 1) && (U32)buffer[1] == 0x10, buffer[1]);
    check("... at low", set_level(lock, 0x1000) && level_of(lock) == 0x1000, level_of(lock));
    check("the first is as it was", how_of(token, &world) == 7 && level_of(token) == 0x2000, how_of(token, &world));
    check("the low one", DuplicateTokenEx(token, 0xF01FF, 0, 0, 1, &lower) && set_level(lower, 0x1000), GetLastError());
    check("the limited one", CreateRestrictedToken(token, 1, 0, 0, 0, 0, 4, some, &less), GetLastError());
    check("the user's, but for the user", CreateRestrictedToken(token, 0, 1, &all[n - 1], 0, 0, 0, 0, &other), GetLastError());
    check("... which isn't restricted", !IsTokenRestricted(other), 0);
    check("the starting one", CreateRestrictedToken(token, 0, 0, 0, 0, 0, n, all, &first) && set_level(first, 0x1000), GetLastError());
    check("... to impersonate with", DuplicateTokenEx(first, 0xF01FF, 0, 2, 2, &first_imp), GetLastError());
    (void)groups;

    // This thread, for a moment.
    check("an unrestricted process can't act by a restricted token", !ImpersonateLoggedOnUser(first_imp) && GetLastError() == 5, GetLastError());
    H lower_imp;
    DuplicateTokenEx(lower, 0xF01FF, 0, 2, 2, &lower_imp);
    check("act by the low token", ImpersonateLoggedOnUser(lower_imp), GetLastError());
    check("... writing the file", (e = open_file(SECRET, 0x40000000, 3)) == 5, e);
    check("stop", RevertToSelf(), GetLastError());
    check("... writing the file", !(e = open_file(SECRET, 0x40000000, 3)), e);

    // Handles for the children.
    H file = CreateFileW(SECRET, 0x80000000, 7, inherit, 3, 0, 0), wait, look;
    check("a handle for reading", file != BAD, GetLastError());
    check("one for waiting", DuplicateHandle(ME, event, ME, &wait, 0x100000, 1, 0), GetLastError());
    H lent;
    check("the locked one's token", DuplicateHandle(ME, lock, ME, &lent, 0, 1, 2), GetLastError());
    check("one for looking", DuplicateHandle(ME, ME, ME, &look, 0x1000, 1, 0), GetLastError());
    static const struct { W mode; int which; U32 flags; const char *name; } CHILDREN[] = {{'l', 0, 0x4, "locked"}, {'w', 1, 0, "low"}, {'g', 2, 0, "limited"}, {'s', 0, 0x4, "warm"}, {'d', 3, 0, "denied"}};
    H tokens[4] = {lock, lower, less, other};
    for (int i = 0; i < 5; i++) {
        W args[200], *q = args;
        *q++ = CHILDREN[i].mode;
        U64 v[7] = {GetCurrentProcessId(), GetCurrentThreadId(), (U64)file, (U64)wait, (U64)look, (U64)secret, (U64)lent};
        for (int k = 0; k < 7; k++) { *q++ = ' '; q = decimal(q, v[k]); }
        Started s;
        who = CHILDREN[i].name;
        // (Handles this one has and the children don't need go to them too, as
        // on any program that passes on all of them: only as it asks.)
        if ((e = launch(tokens[CHILDREN[i].which], args, CHILDREN[i].flags, &s))) { check("start it", 0, e); continue; }
        if (CHILDREN[i].mode == 's') check("give its thread the starting token", SetThreadToken(&s.thread, first_imp), GetLastError());
        if (CHILDREN[i].flags) ResumeThread(s.thread);
        e = finish(&s);
        check("it ends well", !e, e);
        out(who); out(": done\n");
    }
    who = "parent";
    check("the file is as it was", (h = CreateFileW(SECRET, 0x80000000, 7, 0, 3, 0, 0)) != BAD && ReadFile(h, buffer, 6, &got, 0) && got == 6 && *(U32 *)buffer == *(U32 *)secret, got);
    CloseHandle(h);
    check("nothing was made", (e = attributes(MADE)) == 2, e);
    check("... but the one for everybody was", WaitForSingleObject(open_to_all, 0) == 0, 0);
    check("the event wasn't set", WaitForSingleObject(event, 0) == 258, 0);
    CloseHandle(file);
    DeleteFileW(SECRET);
    out(failed ? "token1: FAILED\n" : "token1: all passed\n");
    ExitProcess(failed != 0);
}
