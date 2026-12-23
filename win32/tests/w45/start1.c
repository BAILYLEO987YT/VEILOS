// What a Chromium browser needs to start (BROWSER_DESIGN.md, B1): the registry
// through ntdll, the loader lock, window stations and desktops, and the calls
// about processes that chrome.exe imports. Each is checked for its answer and
// for how it fails.
// start1: every check. start1 child: run by it on another desktop.
// No C runtime and no SDK, so it builds anywhere with clang (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef unsigned short W;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)
typedef struct { W len, max; W *buf; } US;
typedef struct { U32 len; H root; US *name; U32 attrs; void *sd, *qos; } OA;

IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP W *GetCommandLineW(void);
IMP U32 GetLastError(void);
IMP void SetLastError(U32);
IMP int CloseHandle(H);
IMP U32 GetCurrentThreadId(void);
IMP U32 GetCurrentProcessId(void);
IMP H GetModuleHandleW(const W *);
IMP U32 GetModuleFileNameW(H, W *, U32);
IMP H CreateThread(void *, U64, U32 (*)(void *), void *, U32, U32 *);
IMP U32 WaitForSingleObject(H, U32);
IMP H CreateEventW(void *, int, int, const W *);
IMP H CreateFileW(const W *, U32, U32, void *, U32, U32, H);
IMP int ReadFile(H, void *, U32, U32 *, void *);
IMP int DeleteFileW(const W *);
IMP H CreateFileMappingW(H, void *, U32, U32, U32, const W *);
IMP int CreateProcessW(const W *, W *, void *, void *, int, U32, void *, const W *, void *, void *);
IMP int GetExitCodeProcess(H, U32 *);
IMP H OpenThread(U32, int, U32);
IMP U32 GetThreadId(H);
IMP int GetProcessHandleCount(H, U32 *);
IMP U32 GetProcessHeaps(U32, H *);
IMP H HeapCreate(U32, U64, U64);
IMP int HeapDestroy(H);
IMP H GetProcessHeap(void);
IMP int GetProductInfo(U32, U32, U32, U32, U32 *);
IMP U32 K32GetMappedFileNameW(H, void *, W *, U32);
IMP U32 K32GetModuleFileNameExA(H, H, char *, U32);
IMP int QueryFullProcessImageNameW(H, U32, W *, U32 *);
IMP U32 QueryDosDeviceW(const W *, W *, U32);
IMP int K32GetPerformanceInfo(void *, U32);
IMP int K32QueryWorkingSetEx(H, void *, U32);
IMP int QueryThreadCycleTime(H, U64 *);
IMP int QueryProcessCycleTime(H, U64 *);
IMP int ReplaceFileW(const W *, const W *, const W *, U32, void *, void *);
IMP int SetDefaultDllDirectories(U32);
IMP int SetProcessShutdownParameters(U32, U32);
IMP int SetThreadInformation(H, U32, void *, U32);
IMP int TerminateJobObject(H, U32);
IMP int Wow64GetThreadContext(H, void *);
IMP int WerRegisterRuntimeExceptionModule(const W *, void *);
IMP void *VirtualAllocEx(H, void *, U64, U32, U32);
IMP int VirtualFreeEx(H, void *, U64, U32);
IMP U32 FlsAlloc(void *);
IMP int FlsSetValue(U32, void *);
IMP void *FlsGetValue2(U32);

IMP int NtOpenKey(H *, U32, OA *);
IMP int NtOpenKeyEx(H *, U32, OA *, U32);
IMP int NtCreateKey(H *, U32, OA *, U32, US *, U32, U32 *);
IMP int NtDeleteKey(H);
IMP int NtQueryValueKey(H, US *, U32, void *, U32, U32 *);
IMP int NtSetValueKey(H, US *, U32, U32, const void *, U32);
IMP int NtClose(H);
IMP int NtQuerySection(H, U32, void *, U64, U64 *);
IMP int NtQueryFullAttributesFile(OA *, void *);
IMP int NtSignalAndWaitForSingleObject(H, H, U8, long long *);
IMP int NtSuspendProcess(H);
IMP int RtlFormatCurrentUserKeyPath(US *);
IMP void RtlInitUnicodeString(US *, const W *);
IMP void RtlFreeUnicodeString(US *);
IMP int RtlAnsiStringToUnicodeString(US *, US *, U8);
IMP int LdrLockLoaderLock(U32, U32 *, U64 *);
IMP int LdrUnlockLoaderLock(U32, U64);

IMP int RegOpenKeyExW(H, const W *, U32, U32, H *);
IMP int RegCreateKeyExW(H, const W *, U32, W *, U32, U32, void *, H *, U32 *);
IMP int RegQueryValueExW(H, const W *, U32 *, U32 *, void *, U32 *);
IMP int RegSetValueExW(H, const W *, U32, U32, const void *, U32);
IMP int RegCloseKey(H);
IMP U32 GetSecurityInfo(H, U32, U32, void **, void **, void **, void **, void **);

IMP void BuildTrusteeWithSidW(void *, void *);
IMP U32 SetEntriesInAclW(U32, void *, void *, void **);
IMP U32 SetSecurityInfo(H, U32, U32, void *, void *, void *, void *);
IMP int InitializeAcl(void *, U32, U32);
IMP int IsValidAcl(void *);
IMP int AddMandatoryAce(void *, U32, U32, U32, void *);
IMP int GetAce(void *, U32, void **);
IMP int GetAclInformation(void *, U32 *, U32, U32);
IMP int InitializeSecurityDescriptor(void *, U32);
IMP int SetSecurityDescriptorDacl(void *, int, void *, int);
IMP int GetSecurityDescriptorDacl(void *, int *, void **, int *);
IMP int GetSecurityDescriptorSacl(void *, int *, void **, int *);
IMP int IsValidSecurityDescriptor(void *);
IMP void *LocalFree(void *);

IMP H GetProcessWindowStation(void);
IMP int SetProcessWindowStation(H);
IMP H CreateWindowStationW(const W *, U32, U32, void *);
IMP int CloseWindowStation(H);
IMP H CreateDesktopW(const W *, const W *, void *, U32, U32, void *);
IMP H OpenDesktopW(const W *, U32, int, U32);
IMP H OpenInputDesktop(U32, int, U32);
IMP int CloseDesktop(H);
IMP H GetThreadDesktop(U32);
IMP int SetThreadDesktop(H);
IMP int SwitchDesktop(H);
IMP int GetUserObjectInformationW(H, int, void *, U32, U32 *);
IMP int EnumDesktopsW(H, int (*)(W *, long long), long long);
IMP H CreateWindowExW(U32, const W *, const W *, U32, int, int, int, int, H, H, H, void *);
IMP int DestroyWindow(H);

IMP U32 timeBeginPeriod(U32);
IMP U32 timeGetTime(void);

#define SELF ((H)-1)
#define THREAD ((H)-2)
#define HKCU ((H)0xFFFFFFFF80000001ull)
#define ALL 0x2000000

static int failed, passed;
int _fltused;
void *memset(void *d, int c, U64 n) { U8 *p = d; while (n--) *p++ = c; return d; }
void *memcpy(void *d, const void *s, U64 n) { U8 *p = d; const U8 *q = s; while (n--) *p++ = *q++; return d; }

static void out(const char *s) {
    U32 n = 0, w;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &w, 0);
}
// `got` is what to show if it isn't so.
static void check(const char *what, int ok, U64 got) {
    char b[160], *p = b;
    if (ok) { passed++; return; }
    failed++;
    for (const char *s = "FAIL "; *s;) *p++ = *s++;
    while (*what) *p++ = *what++;
    for (const char *s = ": got "; *s;) *p++ = *s++;
    for (int i = 60; i >= 0; i -= 4) if (got >> i || !i) *p++ = "0123456789abcdef"[got >> i & 15];
    *p++ = '\n', *p = 0;
    out(b);
}
#define IS(what, v, want) do { U64 v_ = (U64)(v); check(what, v_ == (U64)(want), v_); } while (0)
#define ERR(what, v, want) do { SetLastError(0); U64 v_ = (U64)(v); U32 e_ = GetLastError(); check(what, !v_ && e_ == (want), v_ ? v_ : e_); } while (0)
#define ST(what, v, want) do { U32 v_ = (U32)(v); check(what, v_ == (U32)(want), v_); } while (0)

static int same(const W *a, const W *b) {
    for (; *a && *a == *b; a++, b++);
    return *a == *b;
}
static int ends(const W *a, const W *tail) {
    int n = 0, m = 0;
    while (a[n]) n++;
    while (tail[m]) m++;
    if (m > n) return 0;
    for (int i = 0; i < m; i++) if ((a[n - m + i] | 32) != (tail[i] | 32)) return 0;
    return 1;
}
static OA oa(H root, US *name, const W *text) {
    OA a = { sizeof(OA), root, name, 0x40, 0, 0 };
    RtlInitUnicodeString(name, text);
    return a;
}

// -----| the loader lock |-----

static U64 peb(void) { U64 v; __asm__("movq %%gs:0x60, %0" : "=r"(v)); return v; }
static U64 lock_owner(void) { return *(U64 *)(*(U64 *)(peb() + 0x110) + 0x10); }

static int at_process, at_thread;
static void __stdcall tls_callback(H module, U32 reason, void *reserved) {
    int mine = lock_owner() == GetCurrentThreadId();
    if (reason == 1) at_process = 1 + mine;
    if (reason == 2) at_thread = 1 + mine;
}
// An IMAGE_TLS_DIRECTORY of our own: the linker looks for _tls_used.
U32 _tls_index;
static void *callbacks[] = { (void *)tls_callback, 0 };
static U64 tls_data[2];
const struct { void *start, *end, *index, *callbacks; U32 zero, chars; } _tls_used = { tls_data, tls_data + 1, &_tls_index, callbacks, 0, 0 };

static U64 seen_owner;
static U32 look(void *p) { seen_owner = lock_owner(); return 0; }

static void loader_lock(void) {
    U32 how = 0;
    U64 cookie = 0;
    check("PEB.LoaderLock", *(U64 *)(peb() + 0x110) != 0, 0);
    IS("owned in the startup callbacks", at_process, 2);
    IS("not owned in the program", lock_owner(), 0);
    ST("LdrLockLoaderLock", LdrLockLoaderLock(0, &how, &cookie), 0);
    IS("disposition", how, 1);
    IS("owned once taken", lock_owner(), GetCurrentThreadId());
    ST("LdrUnlockLoaderLock", LdrUnlockLoaderLock(0, cookie), 0);
    IS("let go", lock_owner(), 0);
    H t = CreateThread(0, 0, look, 0, 0, 0);
    WaitForSingleObject(t, 5000);
    CloseHandle(t);
    IS("owned as a thread starts", at_thread, 2);
    IS("not owned in the thread", seen_owner, 0);
}

// -----| the registry |-----

static void registry(void) {
    US path, name;
    H user, key, sub, w32;
    U32 how = 0, n = 0;
    union { U32 w[64]; U8 b[256]; } v;
    OA a;

    ST("RtlFormatCurrentUserKeyPath", RtlFormatCurrentUserKeyPath(&path), 0);
    check("its text", path.len > 30 && path.buf[0] == '\\' && ends(path.buf, L"-1001"), path.len);
    a = (OA){ sizeof a, 0, &path, 0x40, 0, 0 };
    ST("NtOpenKeyEx user", NtOpenKeyEx(&user, ALL, &a, 0), 0);
    RtlFreeUnicodeString(&path);
    IS("freed", path.buf, 0);

    a = oa(user, &name, L"Software\\VeilW45\\deep");
    ST("NtCreateKey without its parent", NtCreateKey(&key, ALL, &a, 0, 0, 0, &how), 0xC0000034);
    a = oa(user, &name, L"Software\\VeilW45");
    ST("NtCreateKey", NtCreateKey(&key, ALL, &a, 0, 0, 0, &how), 0);
    IS("made", how, 1);
    a = oa(key, &name, L"deep");
    ST("NtCreateKey under it", NtCreateKey(&sub, ALL, &a, 0, 0, 0, &how), 0);
    ST("NtCreateKey again", (NtClose(sub), NtCreateKey(&sub, ALL, &a, 0, 0, 0, &how)), 0);
    IS("opened", how, 2);

    RtlInitUnicodeString(&name, L"text");
    ST("NtSetValueKey", NtSetValueKey(key, &name, 0, 1, L"hello", 12), 0);
    // The same key, through the Win32 calls and back.
    IS("RegOpenKeyExW", RegOpenKeyExW(HKCU, L"Software\\VeilW45", 0, ALL, &w32), 0);
    n = sizeof v;
    IS("RegQueryValueExW", RegQueryValueExW(w32, L"text", 0, &how, v.b, &n), 0);
    check("the same text", n == 12 && same((W *)v.b, L"hello"), n);
    IS("RegSetValueExW", RegSetValueExW(w32, L"number", 0, 4, &(U32){ 0x1234 }, 4), 0);
    RtlInitUnicodeString(&name, L"number");
    ST("NtQueryValueKey partial", NtQueryValueKey(key, &name, 2, v.b, sizeof v, &n), 0);
    check("partial's fields", v.w[1] == 4 && v.w[2] == 4 && v.w[3] == 0x1234 && n == 16, v.w[3]);
    ST("basic", NtQueryValueKey(key, &name, 0, v.b, sizeof v, &n), 0);
    check("basic's fields", v.w[1] == 4 && v.w[2] == 12 && n == 24 && ((W *)v.b)[6] == 'n', n);
    ST("full", NtQueryValueKey(key, &name, 1, v.b, sizeof v, &n), 0);
    check("full's fields", v.w[2] == 32 && v.w[3] == 4 && v.w[4] == 12 && n == 36 && v.w[8] == 0x1234, v.w[2]);
    ST("room for the fixed part", NtQueryValueKey(key, &name, 2, v.b, 12, &n), 0x80000005);
    IS("and what it needs", n, 16);
    ST("no room for that", NtQueryValueKey(key, &name, 2, v.b, 8, &n), 0xC0000023);
    ST("a class there isn't", NtQueryValueKey(key, &name, 9, v.b, sizeof v, &n), 0xC000000D);
    RtlInitUnicodeString(&name, L"absent");
    ST("a value there isn't", NtQueryValueKey(key, &name, 2, v.b, sizeof v, &n), 0xC0000034);

    a = oa(0, &name, L"\\Registry\\Machine\\Software\\Microsoft\\Windows NT\\CurrentVersion");
    ST("NtOpenKey machine", NtOpenKey(&sub, ALL, &a), 0);
    RtlInitUnicodeString(&name, L"CurrentBuild");
    ST("a value of Windows'", NtQueryValueKey(sub, &name, 2, v.b, sizeof v, &n), 0);
    NtClose(sub);
    a = oa(0, &name, L"\\Registry\\Machines\\Software");
    ST("a hive there isn't", NtOpenKey(&sub, ALL, &a), 0xC0000034);
    a = oa(0, &name, L"Software");
    ST("not a whole path", NtOpenKey(&sub, ALL, &a), 0xC000003B);

    ST("NtDeleteKey with a key under it", NtDeleteKey(key), 0xC0000121);
    a = oa(key, &name, L"deep");
    ST("NtOpenKey under a key", NtOpenKey(&sub, ALL, &a), 0);
    ST("NtDeleteKey", NtDeleteKey(sub), 0);
    ST("then the one above", NtDeleteKey(key), 0);
    RtlInitUnicodeString(&name, L"text");
    ST("a deleted key", NtQueryValueKey(key, &name, 2, v.b, sizeof v, &n), 0xC000017C);
    ST("NtClose", NtClose(key), 0);
    ST("NtClose again", NtClose(key), 0xC0000008);
    IS("RegCloseKey", RegCloseKey(w32), 0);
    IS("RegCloseKey again", RegCloseKey(w32), 6);
    NtClose(sub), NtClose(user);
    IS("gone for Win32 too", RegOpenKeyExW(HKCU, L"Software\\VeilW45", 0, ALL, &w32), 2);
}

// -----| window stations and desktops |-----

static W text[300];
static const W *name_of(H h) {
    text[0] = 0;
    GetUserObjectInformationW(h, 2, text, sizeof text, 0);
    return text;
}
static int count(W *name, long long p) { ++*(int *)p; return 1; }
static H other;
static U32 on_other(void *p) {
    U32 *r = p;
    r[0] = same(name_of(GetThreadDesktop(GetCurrentThreadId())), L"Default");
    r[1] = SetThreadDesktop(other);
    r[2] = same(name_of(GetThreadDesktop(GetCurrentThreadId())), L"W45 desk");
    H w = CreateWindowExW(0, L"STATIC", L"never seen", 0x10CF0000, 10, 10, 200, 100, 0, 0, 0, 0);
    r[3] = w != 0;
    SetLastError(0);
    r[4] = !SetThreadDesktop(OpenInputDesktop(0, 0, ALL)) && GetLastError() == 170;
    DestroyWindow(w);
    return 0;
}

static void desktops(void) {
    H station = GetProcessWindowStation(), desk = GetThreadDesktop(GetCurrentThreadId());
    U32 flags[3] = { 9, 9, 9 }, n = 0, io = 9;
    int k = 0;
    check("GetProcessWindowStation", station != 0, GetLastError());
    check("GetThreadDesktop", desk != 0, GetLastError());
    IS("the same handle again", GetProcessWindowStation(), station);
    IS("and for the desktop", GetThreadDesktop(GetCurrentThreadId()), desk);
    check("WinSta0", same(name_of(station), L"WinSta0"), text[0]);
    check("Default", same(name_of(desk), L"Default"), text[0]);
    IS("UOI_FLAGS", GetUserObjectInformationW(station, 1, flags, sizeof flags, &n), 1);
    check("visible", n == 12 && flags[2] == 1, flags[2]);
    IS("UOI_TYPE", GetUserObjectInformationW(desk, 3, text, sizeof text, &n), 1);
    check("Desktop", same(text, L"Desktop") && n == 16, n);
    IS("UOI_USER_SID", GetUserObjectInformationW(station, 4, text, sizeof text, &n), 1);
    IS("a SID's size", n, 28);
    IS("UOI_IO", GetUserObjectInformationW(desk, 6, &io, 4, &n), 1);
    IS("has the input", io, 1);
    ERR("too small", GetUserObjectInformationW(desk, 2, text, 4, &n), 122);
    IS("what it needs", n, 16);
    ERR("not an object of these", GetUserObjectInformationW((H)0x7770, 2, text, sizeof text, &n), 6);
    ERR("closing the process's station", CloseWindowStation(station), 170);
    ERR("closing the thread's desktop", CloseDesktop(desk), 170);
    ERR("a desktop there isn't", OpenDesktopW(L"nowhere", 0, 0, ALL), 2);
    ERR("the sign-in desktop", OpenDesktopW(L"Winlogon", 0, 0, ALL), 5);
    IS("switching to where it is", SwitchDesktop(desk), 1);

    // As Chromium's sandbox makes its own: a station with no name, a desktop
    // there, and back.
    H alt = CreateWindowStationW(0, 0, ALL, 0);
    check("CreateWindowStationW", alt != 0, GetLastError());
    IS("SetProcessWindowStation", SetProcessWindowStation(alt), 1);
    IS("it's that one now", GetProcessWindowStation(), alt);
    H there = CreateDesktopW(L"sbox", 0, 0, 0, ALL, 0);
    check("CreateDesktopW there", there != 0, GetLastError());
    ERR("no input desktop there", OpenInputDesktop(0, 0, ALL), 5);
    IS("one desktop", (EnumDesktopsW(alt, count, (long long)&k), k), 1);
    IS("back", SetProcessWindowStation(station), 1);
    IS("UOI_FLAGS there", GetUserObjectInformationW(alt, 1, flags, sizeof flags, &n), 1);
    IS("not visible", flags[2], 0);
    ERR("not in WinSta0", OpenDesktopW(L"sbox", 0, 0, ALL), 2);
    IS("CloseDesktop", CloseDesktop(there), 1);
    IS("none left", (k = 0, EnumDesktopsW(alt, count, (long long)&k), k), 0);
    IS("CloseWindowStation", CloseWindowStation(alt), 1);

    other = CreateDesktopW(L"W45 desk", 0, 0, 0, ALL, 0);
    check("a desktop in WinSta0", other != 0, GetLastError());
    ERR("SwitchDesktop", SwitchDesktop(other), 50);
    U32 r[5] = { 0 };
    H t = CreateThread(0, 0, on_other, r, 0, 0);
    WaitForSingleObject(t, 20000);
    CloseHandle(t);
    IS("a thread starts on Default", r[0], 1);
    IS("SetThreadDesktop", r[1], 1);
    IS("it's there", r[2], 1);
    IS("a window there", r[3], 1);
    IS("not with a window", r[4], 1);

    // A child told where to start, and one that isn't.
    W self[300], line[400] = L"start1 child";
    GetModuleFileNameW(0, self, 300);
    U64 si[13] = { 104 }, pi[3];
    U32 code = 99;
    si[2] = (U64)L"WinSta0\\W45 desk";
    IS("a child there", CreateProcessW(self, line, 0, 0, 0, 0, 0, 0, si, pi), 1);
    WaitForSingleObject((H)pi[0], 30000);
    GetExitCodeProcess((H)pi[0], &code);
    IS("says so", code, 45);
    CloseHandle((H)pi[0]), CloseHandle((H)pi[1]);
    si[2] = (U64)L"WinSta0\\nowhere";
    ERR("on no desktop", CreateProcessW(self, line, 0, 0, 0, 0, 0, 0, si, pi), 2);
    IS("closing it", CloseDesktop(other), 1);

    void *owner = 0, *dacl = (void *)1, *sd = 0;
    IS("GetSecurityInfo", GetSecurityInfo(station, 7, 5, &owner, 0, &dacl, 0, &sd), 0);
    check("owner, no list", owner && !dacl && sd, (U64)dacl);
    IS("on no handle", GetSecurityInfo((H)0x7770, 7, 5, &owner, 0, &dacl, 0, &sd), 6);
}

// -----| access lists, on a desktop |-----

typedef struct { U32 mask, mode, inherit, pad; void *many; U32 op, form, type, pad2; void *sid; } EA;
static U32 mask_of(void *acl, U32 i) {
    U8 *ace = 0;
    return GetAce(acl, i, (void **)&ace) ? *(U32 *)(ace + 4) : 0;
}

static void lists(void) {
    U8 everyone[12] = { 1, 1, 0, 0, 0, 0, 0, 1 }, low[12] = { 1, 1, 0, 0, 0, 0, 0, 16, 0, 0x10 };
    EA e = { 0x100, 1 };
    void *a = 0, *b = 0, *c = 0, *owner, *got, *sacl, *sd;
    U32 size[3];
    int there = 9;

    BuildTrusteeWithSidW(&e.many, everyone);
    IS("SetEntriesInAclW", SetEntriesInAclW(1, &e, 0, &a), 0);
    IS("one entry", (GetAclInformation(a, size, sizeof size, 2), size[0]), 1);
    IS("IsValidAcl", IsValidAcl(a), 1);
    e.mask = 0x20;
    IS("granting more", SetEntriesInAclW(1, &e, a, &b), 0);
    IS("in the same entry", mask_of(b, 0), 0x120);
    IS("the old one's as it was", mask_of(a, 0), 0x100);
    e.mode = 3, e.mask = 1;
    IS("denying", SetEntriesInAclW(1, &e, b, &c), 0);
    check("goes first", mask_of(c, 0) == 1 && mask_of(c, 1) == 0x120, mask_of(c, 0));
    ERR("no third", GetAce(c, 2, &got), 87);
    LocalFree(b);
    e.mode = 2, e.mask = 7;
    IS("setting", SetEntriesInAclW(1, &e, c, &b), 0);
    check("replaces both", mask_of(b, 0) == 7 && !mask_of(b, 1), mask_of(b, 0));
    e.form = 1;
    IS("by name", SetEntriesInAclW(1, &e, 0, &got), 1332);

    H d = CreateDesktopW(L"W45 list", 0, 0, 0, ALL, 0);
    IS("SetSecurityInfo", SetSecurityInfo(d, 7, 4, 0, 0, b, 0), 0);
    IS("GetSecurityInfo", GetSecurityInfo(d, 7, 5, &owner, 0, &got, 0, &sd), 0);
    check("the list comes back", got && mask_of(got, 0) == 7 && IsValidSecurityDescriptor(sd), (U64)got);
    LocalFree(sd);
    U32 label[16];
    InitializeAcl(label, sizeof label, 2);
    IS("AddMandatoryAce", AddMandatoryAce(label, 2, 0, 1, low), 1);
    ERR("not a label", AddMandatoryAce(label, 2, 0, 1, everyone), 1337);
    IS("setting the label", SetSecurityInfo(d, 7, 0x10, 0, 0, 0, label), 0);
    IS("both", GetSecurityInfo(d, 7, 0x14, 0, 0, &got, &sacl, &sd), 0);
    check("the label, and the list still", got && sacl && mask_of(got, 0) == 7 && mask_of(sacl, 0) == 1, (U64)sacl);
    LocalFree(sd);
    IS("auditing", SetSecurityInfo(d, 7, 8, 0, 0, 0, label), 1314);
    IS("on an event", SetSecurityInfo(d, 6, 4, 0, 0, b, 0), 50);
    CloseDesktop(d);

    U64 abs[5];
    IS("InitializeSecurityDescriptor", InitializeSecurityDescriptor(abs, 1), 1);
    GetSecurityDescriptorDacl(abs, &there, &got, &(int){ 0 });
    IS("no list at first", there, 0);
    IS("SetSecurityDescriptorDacl", SetSecurityDescriptorDacl(abs, 1, a, 0), 1);
    GetSecurityDescriptorDacl(abs, &there, &got, &(int){ 0 });
    check("then that one", there == 1 && got == a, (U64)got);
    GetSecurityDescriptorSacl(abs, &there, &got, &(int){ 0 });
    IS("and no SACL", there, 0);
    LocalFree(a), LocalFree(b), LocalFree(c);
}

// -----| processes, threads, files |-----

static H go;
static U32 wait_go(void *p) { WaitForSingleObject(go, 20000); return 0; }

static void put(const W *name, const char *s) {
    U32 n = 0, w;
    H f = CreateFileW(name, 0x40000000, 7, 0, 2, 0x80, 0);
    while (s[n]) n++;
    WriteFile(f, s, n, &w, 0);
    CloseHandle(f);
}
static int first(const W *name) {
    char c = 0;
    U32 n;
    H f = CreateFileW(name, 0x80000000, 7, 0, 3, 0x80, 0);
    if (f == (H)-1) return -1;
    ReadFile(f, &c, 1, &n, 0);
    CloseHandle(f);
    return c;
}

static void processes(void) {
    U32 a = 0, b = 0, n;
    U64 t0 = 0, t1 = 0, p0 = 0;
    W w[600];
    char c[300];

    IS("GetProcessHandleCount", GetProcessHandleCount(SELF, &a), 1);
    H e = CreateEventW(0, 0, 0, 0);
    GetProcessHandleCount(SELF, &b);
    IS("one more handle", b, a + 1);
    ERR("on no process", GetProcessHandleCount((H)0x7770, &a), 6);

    H heaps[64];
    a = GetProcessHeaps(64, heaps);
    check("GetProcessHeaps", a >= 1 && a < 64, a);
    int found = 0;
    for (U32 i = 0; i < a && i < 64; i++) found |= heaps[i] == GetProcessHeap();
    IS("the process heap's there", found, 1);
    H h1 = HeapCreate(0, 0, 0), h2 = HeapCreate(0, 0, 0);
    IS("two more", GetProcessHeaps(0, 0), a + 2);
    HeapDestroy(h1);
    b = GetProcessHeaps(64, heaps);
    IS("one fewer", b, a + 1);
    found = 0;
    for (U32 i = 0; i < b; i++) found |= heaps[i] == h1;
    IS("and not that one", found, 0);
    HeapDestroy(h2);

    IS("QueryThreadCycleTime", QueryThreadCycleTime(THREAD, &t0), 1);
    IS("QueryProcessCycleTime", QueryProcessCycleTime(SELF, &p0), 1);
    for (volatile int i = 0; i < 20000000; i++);
    QueryThreadCycleTime(THREAD, &t1);
    check("cycles go up", t1 > t0 && t0, t1 - t0);
    check("the process has at least them", p0 >= t0, p0);

    go = CreateEventW(0, 1, 0, 0);
    U32 tid = 0;
    H t = CreateThread(0, 0, wait_go, 0, 0, &tid), o = OpenThread(0x1FFFFF, 0, tid);
    check("OpenThread", o != 0, GetLastError());
    IS("that thread", GetThreadId(o), tid);
    IS("still running", WaitForSingleObject(o, 0), 258);
    long long zero = 0;
    ST("NtSignalAndWaitForSingleObject", NtSignalAndWaitForSingleObject(go, e, 0, &zero), 0x102);
    IS("ended", WaitForSingleObject(o, 20000), 0);
    CloseHandle(o), CloseHandle(t);
    ERR("a thread that ended", OpenThread(0x1FFFFF, 0, tid), 87);

    IS("QueryDosDeviceW", QueryDosDeviceW(L"C:", w, 600) > 10, 1);
    check("a volume", w[0] == '\\' && w[1] == 'D', w[0]);
    ERR("no such drive", QueryDosDeviceW(L"Q:", w, 600), 2);
    n = K32GetMappedFileNameW(SELF, (void *)processes, w, 600);
    check("K32GetMappedFileNameW", n > 10 && w[0] == '\\' && ends(w, L"\\start1.exe"), n);
    ERR("no file there", K32GetMappedFileNameW(SELF, &n, w, 600), 1006);
    n = K32GetModuleFileNameExA(SELF, 0, c, 300);
    check("K32GetModuleFileNameExA", n > 10 && c[1] == ':' && c[n] == 0 && c[n - 1] == 'e', n);
    n = 600;
    IS("QueryFullProcessImageNameW", QueryFullProcessImageNameW(SELF, 0, w, &n), 1);
    check("its name", w[1] == ':' && ends(w, L"\\start1.exe"), n);
    n = 4;
    ERR("no room for it", QueryFullProcessImageNameW(SELF, 0, w, &n), 122);

    U8 *m = VirtualAllocEx(SELF, 0, 0x3000, 0x3000, 4);
    check("VirtualAllocEx", m != 0, GetLastError());
    m[0] = 1;
    U64 ws[4] = { (U64)m, 0, 0x10, 99 };
    IS("K32QueryWorkingSetEx", K32QueryWorkingSetEx(SELF, ws, sizeof ws), 1);
    check("in memory, read-write", (ws[1] & 1) && (ws[1] >> 4 & 0x7FF) == 4, ws[1]);
    IS("nothing at 16", ws[3] & 1, 0);
    ERR("part of it", VirtualFreeEx(SELF, m, 0x1000, 0x8000), 87);
    IS("VirtualFreeEx", VirtualFreeEx(SELF, m, 0, 0x8000), 1);

    U64 perf[13];
    IS("K32GetPerformanceInfo", K32GetPerformanceInfo(perf, sizeof perf), 1);
    check("some memory", perf[4] > perf[5] && perf[5] && perf[10] == 4096, perf[5]);
    check("some processes", ((U32 *)perf)[22] && ((U32 *)perf)[23] > 1 && ((U32 *)perf)[24], ((U32 *)perf)[23]);
    ERR("too small", K32GetPerformanceInfo(perf, 8), 87);

    IS("GetProductInfo", GetProductInfo(10, 0, 0, 0, &a), 1);
    IS("Core", a, 0x65);

    put(L"C:\\tmp\\w45a.txt", "A"), put(L"C:\\tmp\\w45b.txt", "B");
    IS("ReplaceFileW", ReplaceFileW(L"C:\\tmp\\w45a.txt", L"C:\\tmp\\w45b.txt", L"C:\\tmp\\w45c.txt", 0, 0, 0), 1);
    IS("the new one's there", first(L"C:\\tmp\\w45a.txt"), 'B');
    IS("the old one's kept", first(L"C:\\tmp\\w45c.txt"), 'A');
    IS("under its own name no more", first(L"C:\\tmp\\w45b.txt"), -1);
    ERR("with nothing", ReplaceFileW(L"C:\\tmp\\w45a.txt", L"C:\\tmp\\w45b.txt", 0, 0, 0, 0), 2);
    IS("nothing lost", first(L"C:\\tmp\\w45a.txt"), 'B');
    U64 net[7] = { 0 };
    US name;
    OA at = oa(0, &name, L"\\??\\C:\\tmp\\w45a.txt");
    ST("NtQueryFullAttributesFile", NtQueryFullAttributesFile(&at, net), 0);
    IS("one byte", net[5], 1);
    DeleteFileW(L"C:\\tmp\\w45a.txt"), DeleteFileW(L"C:\\tmp\\w45c.txt");
    ST("on nothing", NtQueryFullAttributesFile(&at, net), 0xC0000034);

    H s = CreateFileMappingW((H)-1, 0, 4, 0, 0x5000, 0);
    U64 info[3] = { 9, 9, 9 }, ret = 0;
    ST("NtQuerySection", NtQuerySection(s, 0, info, sizeof info, &ret), 0);
    check("its size", info[2] == 0x5000 && ret == 24 && info[1] == 0x8000000, info[2]);
    ST("as an image", NtQuerySection(s, 1, info, sizeof info, &ret), 0xC0000049);
    ST("an event", NtQuerySection(e, 0, info, sizeof info, &ret), 0xC0000024);

    US ansi = { 5, 6, (W *)"hello" }, uni = { 0 };
    ST("RtlAnsiStringToUnicodeString", RtlAnsiStringToUnicodeString(&uni, &ansi, 1), 0);
    check("hello", uni.len == 10 && same(uni.buf, L"hello"), uni.len);
    RtlFreeUnicodeString(&uni);

    a = FlsAlloc(0);
    FlsSetValue(a, (void *)7);
    SetLastError(1234);
    IS("FlsGetValue2", FlsGetValue2(a), 7);
    IS("the error's left", GetLastError(), 1234);
    IS("timeBeginPeriod", timeBeginPeriod(1), 0);
    check("timeGetTime", timeGetTime() != 0, 0);

    IS("SetDefaultDllDirectories", SetDefaultDllDirectories(0x1000), 1);
    ERR("bad flags", SetDefaultDllDirectories(1), 87);
    ERR("TerminateJobObject of an event", TerminateJobObject(e, 0), 6);
    // Not here yet, and saying so.
    ERR("SetProcessShutdownParameters", SetProcessShutdownParameters(0x100, 0), 50);
    ERR("SetThreadInformation", SetThreadInformation(THREAD, 0, &a, 4), 50);
    ERR("Wow64GetThreadContext", Wow64GetThreadContext(THREAD, w), 50);
    ST("WerRegisterRuntimeExceptionModule", WerRegisterRuntimeExceptionModule(L"x.dll", 0), 0x80004001);
    ST("NtSuspendProcess", NtSuspendProcess(SELF), 0xC0000002);
    CloseHandle(e), CloseHandle(s), CloseHandle(go);
}

void start(void) {
    if (ends(GetCommandLineW(), L" child"))
        ExitProcess(same(name_of(GetThreadDesktop(GetCurrentThreadId())), L"W45 desk") ? 45 : 1);
    loader_lock();
    registry();
    desktops();
    lists();
    processes();
    if (!failed) out("start1: every check passed\n");
    ExitProcess(failed);
}
