// What Edge asks for that Chromium doesn't: deleting a registry value through
// ntdll, addresses in text, entries of access lists, dates, paths, languages
// and names, and the calls that have to say no. No C runtime and no SDK, so
// it builds anywhere with clang (build.sh).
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
IMP void SetLastError(U32);
IMP H GetCurrentProcess(void);
IMP U32 K32GetProcessImageFileNameW(H, W *, U32);
IMP U32 K32GetProcessImageFileNameA(H, char *, U32);
IMP int GetComputerNameExA(int, char *, U32 *);
IMP int GetComputerNameExW(int, W *, U32 *);
IMP U32 GetDllDirectoryW(U32, W *);
IMP H AddDllDirectory(const W *);
IMP int GetSystemPreferredUILanguages(U32, U32 *, W *, U32 *);
IMP int GetPackageFamilyName(H, U32 *, W *);
IMP int GetApplicationUserModelId(H, U32 *, W *);
IMP U32 GetTempPathW(U32, W *);
IMP int RemoveDirectoryW(const W *);
IMP U32 GetFileAttributesW(const W *);
IMP int WindowsCreateString(const W *, U32, H *);
IMP int WindowsDeleteString(H);
IMP int WindowsCompareStringOrdinal(H, H, int *);
IMP int WindowsIsStringEmpty(H);
IMP int WindowsCreateStringReference(const W *, U32, void *, H *);
IMP int WindowsDuplicateString(H, H *);
IMP int WindowsConcatString(H, H, H *);
IMP int WindowsStringHasEmbeddedNull(H, int *);
IMP const W *WindowsGetStringRawBuffer(H, U32 *);
IMP int NtDeleteValueKey(H, const void *);
IMP int RtlIpv4StringToAddressExA(const char *, U8, U8 *, W *);
IMP int RtlIpv6StringToAddressExA(const char *, U8 *, U32 *, W *);
IMP void RtlGetDeviceFamilyInfoEnum(U64 *, U32 *, U32 *);
IMP int RegCreateKeyExW(H, const W *, U32, W *, U32, U32, void *, H *, U32 *);
IMP int RegSetValueExW(H, const W *, U32, U32, const void *, U32);
IMP int RegQueryValueExW(H, const W *, U32 *, U32 *, void *, U32 *);
IMP int RegCloseKey(H);
IMP int RegDeleteKeyW(H, const W *);
IMP int InitializeAcl(void *, U32, U32);
IMP int AddMandatoryAce(void *, U32, U32, U32, void *);
IMP int GetAce(void *, U32, void **);
IMP int DeleteAce(void *, U32);
IMP int ConvertStringSidToSidW(const W *, void **);
IMP U8 *GetSidIdentifierAuthority(void *);
IMP int IsTokenRestricted(H);
IMP int VariantTimeToSystemTime(double, W *);
IMP W *PathRemoveBackslashW(W *);
IMP int StrTrimW(W *, const W *);
IMP int GetAcceptLanguagesA(char *, U32 *);
IMP int SHLoadIndirectString(const W *, W *, U32, void *);
IMP int IUnknown_GetWindow(void *, H *);
IMP int ConnectToConnectionPoint(void *, const void *, int, void *, U32 *, void **);
IMP void RtlGetUnloadEventTraceEx(U32 **, U32 **, U8 ***);
IMP int UuidCreate(U8 *);
IMP int UuidIsNil(const U8 *, int *);
IMP int UuidEqual(const U8 *, const U8 *, int *);
IMP int UuidToStringA(const U8 *, char **);
IMP int UuidToStringW(const U8 *, W **);
IMP int UuidFromStringA(const char *, U8 *);
IMP int UuidFromStringW(const W *, U8 *);
IMP int RpcStringFreeA(char **);
IMP int RpcStringFreeW(W **);
IMP H CreateFile2(const W *, U32, U32, U32, const void *);
IMP int CopyFile2(const W *, const W *, const void *);
IMP int DeleteFileW(const W *);
IMP int CloseHandle(H);
IMP int SHCreateDirectoryExW(H, const W *, void *);
IMP int SHGetKnownFolderItem(const void *, U32, H, const void *, void **);
IMP int SHGetKnownFolderPath(const void *, U32, H, W **);
IMP int CoInitializeEx(void *, U32);
IMP void CoUninitialize(void);
IMP int CoGetApartmentType(int *, int *);
IMP int RoInitialize(U32);
IMP void RoUninitialize(void);
IMP H CreateThread(void *, U64, U32 (*)(void *), void *, U32, U32 *);
IMP U32 WaitForSingleObject(H, U32);
IMP int GetExitCodeThread(H, U32 *);
IMP int IIDFromString(const W *, U8 *);
IMP U32 GetFileVersionInfoSizeExW(U32, const W *, U32 *);
IMP int GetFileVersionInfoExW(U32, const W *, U32, U32, void *);
IMP int ChangeWindowMessageFilterEx(H, U32, U32, U32 *);
IMP U32 InSendMessageEx(void *);
IMP int IsHungAppWindow(H);
IMP H GetDC(H);
IMP int ReleaseDC(H, H);
IMP H WindowFromDC(H);
IMP H GetDesktopWindow(void);
IMP H CreateWindowExW(U32, const W *, const W *, U32, int, int, int, int, H, H, H, void *);
IMP int DestroyWindow(H);
IMP H CreateCompatibleDC(H);
IMP int DeleteDC(H);
IMP int WerReportCreate(const W *, int, void *, H *);
IMP int DnsQuery_A(const char *, W, U32, void *, void **, void **);
int _fltused;
void *memset(void *d, int c, U64 n) { U8 *p = d; while (n--) *p++ = c; return d; }
static void out(const char *s) { U32 n = 0, w; while (s[n]) n++; WriteFile(GetStdHandle((U32)-11), s, n, &w, 0); }
static void num(U32 v) {
    char b[11]; b[0] = '0', b[1] = 'x', b[10] = 0;
    for (int i = 0; i < 8; i++) b[2 + i] = "0123456789abcdef"[v >> (28 - 4 * i) & 15];
    out(b);
}
static int bad, done;
static void check(const char *what, int ok, U32 got) {
    done++;
    if (ok) return;
    bad++; out("FAILED: "), out(what), out(" ("), num(got), out(")\n");
}
static int same(const void *a, const void *b, U64 n) { const U8 *x = a, *y = b; while (n--) if (*x++ != *y++) return 0; return 1; }
static int text(const W *a, const W *b) { while (*a && *a == *b) a++, b++; return *a == *b; }

typedef struct { W len, max; const W *buf; } Str;
#define STR(s) { sizeof(s) - 2, sizeof(s), s }

static void registry(void) {
    H key; U32 v = 7, n = 4; static const Str one = STR(L"one"), none = STR(L"none");
    int e = RegCreateKeyExW((H)0x80000001ull, L"Software\\VeilEdge1", 0, 0, 0, 0xF003F, 0, &key, 0);
    check("RegCreateKeyExW", e == 0, e);
    RegSetValueExW(key, L"one", 0, 4, &v, 4);
    RegSetValueExW(key, L"two", 0, 4, &v, 4);
    e = NtDeleteValueKey(key, &one);
    check("NtDeleteValueKey", e == 0, e);
    e = RegQueryValueExW(key, L"one", 0, 0, &v, &n);
    check("a deleted value is gone", e == 2, e);
    n = 4, e = RegQueryValueExW(key, L"two", 0, 0, &v, &n);
    check("the other value stays", e == 0 && v == 7, e);
    e = NtDeleteValueKey(key, &none);
    check("no such value", (U32)e == 0xC0000034, e);
    e = NtDeleteValueKey((H)0x1234, &one);
    check("no such key", (U32)e == 0xC0000008, e);
    RegCloseKey(key);
    RegDeleteKeyW((H)0x80000001ull, L"Software\\VeilEdge1");
}

static void v4(const char *s, int strict, U32 want, U32 port) {
    U32 ip = 0; W p = 0; int e = RtlIpv4StringToAddressExA(s, strict, (U8 *)&ip, &p);
    U32 be = ip >> 24 | (ip >> 8 & 0xFF00) | (ip << 8 & 0xFF0000) | ip << 24; W hp = p >> 8 | p << 8;
    if (port == ~0u) check(s, (U32)e == 0xC000000D, e); else check(s, e == 0 && be == want && hp == port, e ? e : be);
}
static void v6(const char *s, int first, int last, U32 scope, U32 port) {
    U8 a[16]; U32 z = 9; W p = 9; int e = RtlIpv6StringToAddressExA(s, a, &z, &p); W hp = p >> 8 | p << 8;
    if (port == ~0u) check(s, (U32)e == 0xC000000D, e); else check(s, e == 0 && a[0] == first && a[15] == last && z == scope && hp == port, e ? e : z);
}
static void addresses(void) {
    v4("1.2.3.4", 1, 0x01020304, 0), v4("255.255.255.255:65535", 1, 0xFFFFFFFF, 65535), v4("10.1", 0, 0x0A000001, 0);
    v4("0x7f.1:0x50", 0, 0x7F000001, 80), v4("010.0.0.1", 0, 0x08000001, 0), v4("16909060", 0, 0x01020304, 0);
    v4("10.1", 1, 0, ~0u), v4("1.2.3.256", 0, 0, ~0u), v4("1.2.3.4.5", 0, 0, ~0u), v4("1.2.3.4:0", 1, 0, ~0u), v4("1.2.3.4:65536", 1, 0, ~0u);
    v4("", 0, 0, ~0u), v4("1..2", 0, 0, ~0u), v4("+1.2.3.4", 0, 0, ~0u), v4("1.2.3.4x", 0, 0, ~0u);
    v6("::1", 0, 1, 0, 0), v6("[fe80::1%5]:443", 0xFE, 1, 5, 443), v6("[::ffff:1.2.3.4]", 0, 4, 0, 0), v6("fe80::2%12", 0xFE, 2, 12, 0);
    v6("1:2", 0, 0, 0, ~0u), v6("[::1", 0, 0, 0, ~0u), v6("[::1]:0", 0, 0, 0, ~0u), v6("::1%x", 0, 0, 0, ~0u), v6("[::1]80", 0, 0, 0, ~0u);
}

static void access(void) {
    static U64 acl[32]; void *sid[3], *ace; static const W *names[3] = { L"S-1-16-4096", L"S-1-16-8192", L"S-1-16-12288" };
    InitializeAcl(acl, sizeof acl, 2);
    for (int i = 0; i < 3; i++) ConvertStringSidToSidW(names[i], &sid[i]), check("AddMandatoryAce", AddMandatoryAce(acl, 2, 0, 1, sid[i]), GetLastError());
    static const U8 label[6] = { 0, 0, 0, 0, 0, 16 };
    check("GetSidIdentifierAuthority", same(GetSidIdentifierAuthority(sid[0]), label, 6), 0);
    check("DeleteAce", DeleteAce(acl, 1), GetLastError());
    check("two are left", ((W *)acl)[2] == 2, ((W *)acl)[2]);
    check("the first stays", GetAce(acl, 0, &ace) && same((U8 *)ace + 8, sid[0], 12), 0);
    check("the third moved up", GetAce(acl, 1, &ace) && same((U8 *)ace + 8, sid[2], 12), 0);
    check("no third any more", !DeleteAce(acl, 2) && GetLastError() == 87, GetLastError());
    check("AddMandatoryAce again", AddMandatoryAce(acl, 2, 0, 1, sid[1]) && GetAce(acl, 2, &ace) && same((U8 *)ace + 8, sid[1], 12), GetLastError());
    SetLastError(5);
    check("IsTokenRestricted", !IsTokenRestricted((H)-4) && GetLastError() == 0, GetLastError());
}

static void date(double d, int y, int mo, int wd, int da, int h, int mi, int s) {
    W t[8]; memset(t, 0xFF, 16); int ok = VariantTimeToSystemTime(d, t);
    check("VariantTimeToSystemTime", ok && t[0] == y && t[1] == mo && t[2] == wd && t[3] == da && t[4] == h && t[5] == mi && t[6] == s && t[7] == 0, t[0] << 16 | t[1] << 8 | t[3]);
}

static void paths(void) {
    W a[] = L"C:\\one\\", b[] = L"C:\\", c[] = L"C:\\one", d[] = L"  \tword  word\t ", e[] = L"  ", f[] = L"word";
    check("PathRemoveBackslashW", PathRemoveBackslashW(a) == a + 6 && text(a, L"C:\\one"), 0);
    check("a root keeps its own", PathRemoveBackslashW(b) == b + 2 && text(b, L"C:\\"), 0);
    check("nothing to take", PathRemoveBackslashW(c) == c + 5 && text(c, L"C:\\one"), 0);
    check("StrTrimW", StrTrimW(d, L" \t") == 1 && text(d, L"word  word"), 0);
    check("StrTrimW, all of it", StrTrimW(e, L" ") == 1 && !*e, 0);
    check("StrTrimW, none of it", StrTrimW(f, L" ") == 0 && text(f, L"word"), 0);
    // Three folders down in the temporary one, which this program's user may write.
    W t[600]; static const W more[] = L"edge1a\\b\\c\\"; U32 n = GetTempPathW(300, t);
    for (int i = 0; i < 12; i++) t[n + i] = more[i];
    t[n + 10] = 0;
    int r = SHCreateDirectoryExW(0, t, 0); U32 at = GetFileAttributesW(t);
    check("SHCreateDirectoryExW", r == 0 && at != ~0u && at & 0x10, r);
    t[n + 10] = '\\', r = SHCreateDirectoryExW(0, t, 0);
    check("a folder that's there", r == 183, r);
    r = SHCreateDirectoryExW(0, L"edge1a", 0);
    check("a path from nowhere", r == 161, r);
    for (int i = 10; i >= 6; i -= 2) t[n + i] = 0, check("RemoveDirectoryW", RemoveDirectoryW(t), GetLastError());
}

static void names(void) {
    W w[520], x[520]; char a[520]; U32 n, m, k;
    n = K32GetProcessImageFileNameW(GetCurrentProcess(), w, 520);
    check("K32GetProcessImageFileNameW", n > 20 && w[n] == 0 && w[0] == '\\' && w[1] == 'D' && w[n - 1] == 'e', n);
    m = K32GetProcessImageFileNameA(GetCurrentProcess(), a, 520);
    check("K32GetProcessImageFileNameA", m == n && a[n - 5] == '1', m);
    SetLastError(0);
    check("in too little room", !K32GetProcessImageFileNameW(GetCurrentProcess(), w, n) && GetLastError() == 122, GetLastError());
    n = 520, m = 520;
    check("GetComputerNameExA", GetComputerNameExW(1, w, &n) && GetComputerNameExA(1, a, &m) && n == m && n && a[0] == w[0] && !a[m], m);
    k = 1;
    check("GetComputerNameExA, too small", !GetComputerNameExA(1, a, &k) && GetLastError() == 234 && k == m + 1, k);
    n = 520;
    check("GetSystemPreferredUILanguages", GetSystemPreferredUILanguages(8, &k, w, &n) && k == 1 && text(w, L"en-US") && n == 7 && !w[6], n);
    w[0] = 'x';
    check("GetDllDirectoryW", GetDllDirectoryW(520, w) == 0 && !w[0], 0);
    check("AddDllDirectory", !AddDllDirectory(L"C:\\tests") && GetLastError() == 50, GetLastError());
    n = 520;
    check("no package", GetPackageFamilyName(GetCurrentProcess(), &n, w) == 15700 && GetApplicationUserModelId(GetCurrentProcess(), &n, w) == 15703, 0);
    H s[3]; int r = 9;
    WindowsCreateString(L"abc", 3, &s[0]), WindowsCreateString(L"abd", 3, &s[1]), WindowsCreateString(L"abc", 3, &s[2]);
    check("WindowsCompareStringOrdinal", WindowsCompareStringOrdinal(s[0], s[1], &r) == 0 && r == -1, r);
    check("the other way", WindowsCompareStringOrdinal(s[1], s[0], &r) == 0 && r == 1, r);
    check("the same", WindowsCompareStringOrdinal(s[0], s[2], &r) == 0 && r == 0, r);
    check("with the empty one", WindowsCompareStringOrdinal(0, s[2], &r) == 0 && r == -1, r);
    check("WindowsIsStringEmpty", WindowsIsStringEmpty(0) == 1 && WindowsIsStringEmpty(s[0]) == 0, 0);
    for (int i = 0; i < 3; i++) WindowsDeleteString(s[i]);
    static const U8 item[16] = { 0x1E, 0x6D, 0x82, 0x43, 0x18, 0xE7, 0xEE, 0x42, 0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE };
    U8 iid[16];
    r = IIDFromString(L"{43826D1E-E718-42EE-BC55-A1E261C37BFE}", iid);
    check("IIDFromString", r == 0 && same(iid, item, 16), r);
    r = IIDFromString(L"43826D1E", iid);
    check("IIDFromString of none", (U32)r == 0x800401F4, r);
    // FOLDERID_Profile, as an IShellItem that gives its path (SIGDN_FILESYSPATH).
    static const U8 home[16] = { 0x8F, 0x85, 0x6C, 0x5E, 0x22, 0x0E, 0x60, 0x47, 0x9A, 0xFE, 0xEA, 0x33, 0x17, 0xB6, 0x71, 0x73 };
    void **it = 0; W *p = 0, *q = 0;
    r = SHGetKnownFolderItem(home, 0, 0, item, (void **)&it);
    check("SHGetKnownFolderItem", r == 0 && it, r);
    if (it) {
        void **v = *(void ***)it;
        r = ((int (*)(void *, U32, W **))v[5])(it, 0x80058000, &p);
        SHGetKnownFolderPath(home, 0, 0, &q);
        check("the folder's path", r == 0 && text(p, q), r);
        ((U32 (*)(void *))v[2])(it);
    }
    n = GetFileVersionInfoSizeExW(1, L"kernel32.dll", 0);
    static U8 info[4096];
    check("GetFileVersionInfoExW", n > 0 && n < 4096 && GetFileVersionInfoExW(1, L"kernel32.dll", 0, n, info) && info[6] == 'V', n);
    (void)x;
}

static void device(void) {
    U64 v = 0; U32 family = 9, form = 9;
    RtlGetDeviceFamilyInfoEnum(&v, &family, &form), RtlGetDeviceFamilyInfoEnum(0, 0, 0);
    check("RtlGetDeviceFamilyInfoEnum", v >> 48 == 10 && (v >> 16 & 0xFFFF) == 19041 && family == 3 && form == 0, family);
}

// An object with a window and a place to connect to its events: methods as
// IOleWindow, IConnectionPointContainer and IConnectionPoint have them.
static int refs; static U32 told;
static int ask(void **me, const U8 *iid, void **o) { if (iid[0] == 0x99) return *o = 0, (int)0x80004002; refs++; *o = me; return 0; }
static U32 add(void *me) { (void)me; return ++refs; }
static U32 drop(void *me) { (void)me; return --refs; }
static int window(void *me, H *h) { (void)me; *h = (H)0x1234; return 0; }
static int find(void *me, const U8 *iid, void **o) { refs++; *o = me; return iid[0] == 7 ? 0 : (drop(me), *o = 0, (int)0x80040200); }
static int advise(void *me, void *sink, U32 *cookie) { (void)me; told = sink == (void *)&told; *cookie = 77; return 0; }
static int unadvise(void *me, U32 cookie) { (void)me; told = 0; return cookie == 77 ? 0 : (int)0x80040200; }
static void *const methods[] = { ask, add, drop, window, find, advise, unadvise };
static void *const object[] = { (void *)methods };

static void shell(void) {
    char a[64]; W w[64]; U32 n = 64; H h = 0; int r = GetAcceptLanguagesA(a, &n);
    check("GetAcceptLanguagesA", r == 0 && n == 5 && same(a, "en-US", 6), r ? r : n);
    n = 5, r = GetAcceptLanguagesA(a, &n);
    check("in too little room", (U32)r == 0x8007007A, r);
    r = SHLoadIndirectString(L"plain, -1", w, 64, 0);
    check("SHLoadIndirectString", r == 0 && text(w, L"plain, -1"), r);
    r = SHLoadIndirectString(L"plain", w, 4, 0);
    check("cut short", (U32)r == 0x8007007A && text(w, L"pla"), r);
    r = SHLoadIndirectString(L"@C:\\nowhere.dll,-1", w, 64, 0);
    check("of no file", r < 0, r);
    r = IUnknown_GetWindow((void *)object, &h);
    check("IUnknown_GetWindow", r == 0 && h == (H)0x1234 && refs == 0, r);
    static const U8 seven[16] = { 7 }, eight[16] = { 8 }; U32 cookie = 0; void *point = 0;
    r = ConnectToConnectionPoint(&told, seven, 1, (void *)object, &cookie, &point);
    check("ConnectToConnectionPoint", r == 0 && cookie == 77 && told == 1 && point == (void *)object && refs == 1, r), refs = 0;
    r = ConnectToConnectionPoint(0, seven, 0, (void *)object, &cookie, 0);
    check("and disconnect", r == 0 && cookie == 0 && told == 0 && refs == 0, r);
    r = ConnectToConnectionPoint(&told, eight, 1, (void *)object, &cookie, 0);
    check("events it hasn't", (U32)r == 0x80040200 && refs == 0, r);
    U32 *size = 0, *count = 0, empty = 1; U8 **list = 0;
    RtlGetUnloadEventTraceEx(&size, &count, &list);
    for (U32 i = 0; i < *size * *count; i++) if ((*list)[i]) empty = 0;
    check("RtlGetUnloadEventTraceEx", *size == 0x68 && *count == 64 && empty, *size);
}

// The apartment's flags where Chromium reads them: TEB.ReservedForOle points to
// a record with them at 0x14. 0x80 is a thread's own, 0x140 the shared one.
static U32 flags(void) {
    U8 *teb; __asm__("movq %%gs:0x30, %0" : "=r"(teb));
    U8 *ole = *(U8 **)(teb + 0x1758);
    return ole ? *(U32 *)(ole + 0x14) & 0x1C0 : 0;
}
static U32 shares(void *unused) { (void)unused; return CoInitializeEx(0, 0) == 0 && flags() == 0x140; /* and ends without CoUninitialize */ }
static void apartments(void) {
    int k, q; U32 t;
    check("no apartment yet", flags() == 0, flags());
    check("CoInitializeEx", CoInitializeEx(0, 2) == 0 && flags() == 0x80, flags());
    check("again", CoInitializeEx(0, 2) == 1 && (U32)CoInitializeEx(0, 0) == 0x80010106, flags());
    CoUninitialize(), check("left once of twice", flags() == 0x80, flags());
    CoUninitialize(), check("left", flags() == 0, flags());
    check("RoInitialize, shared", RoInitialize(1) == 0 && flags() == 0x140, flags());
    check("the same one", CoInitializeEx(0, 0) == 1 && (U32)RoInitialize(0) == 0x80010106, flags());
    CoUninitialize(), RoUninitialize(), check("left both", flags() == 0, flags());
    check("RoInitialize, its own", RoInitialize(0) == 0 && flags() == 0x80, flags());
    RoUninitialize(), check("left that", flags() == 0, flags());
    H h = CreateThread(0, 0, shares, 0, 0, &t);
    WaitForSingleObject(h, 10000), GetExitCodeThread(h, &t);
    check("a shared one, in a thread", t == 1, t);
    check("which the thread's end leaves", (U32)CoGetApartmentType(&k, &q) == 0x800401F0, k);
}

// As C++/WinRT makes one itself: { flags (1: a reference), length, two spare,
// the text }.
typedef struct { U32 flags, len, spare[2]; const W *text; } Head;
static void strings(void) {
    static const W abc[] = L"abc"; Head own = { 1, 3, { 7, 7 }, abc }, ref; H h = &own, a, b, c; U32 n = 0; int r;
    check("a string a program made", WindowsGetStringRawBuffer(h, &n) == abc && n == 3, n);
    r = WindowsDuplicateString(h, &a);
    check("WindowsDuplicateString", r == 0 && a != h && text(WindowsGetStringRawBuffer(a, &n), abc) && n == 3, r);
    check("laid out as they read it", ((Head *)a)->flags == 0 && ((Head *)a)->len == 3 && text(((Head *)a)->text, abc), ((Head *)a)->len);
    r = WindowsDuplicateString(a, &b);
    check("held twice", r == 0 && a == b && *(int *)((char *)a + 24) == 2, r);
    WindowsDeleteString(a);
    check("then once", text(WindowsGetStringRawBuffer(b, 0), abc) && *(int *)((char *)b + 24) == 1, 0);
    r = WindowsCreateStringReference(abc, 3, &ref, &c);
    check("WindowsCreateStringReference", r == 0 && c == (H)&ref && ref.flags == 1 && ref.len == 3 && ref.text == abc, r);
    r = WindowsCreateStringReference(abc, 2, &ref, &a);
    check("not ended", (U32)r == 0x80000017, r);
    ref.len = 3, r = WindowsConcatString(b, h, &a);
    check("WindowsConcatString", r == 0 && text(WindowsGetStringRawBuffer(a, &n), L"abcabc") && n == 6, n);
    WindowsDeleteString(a), WindowsDeleteString(b), WindowsDeleteString(h);
    WindowsCreateString(L"a\0b", 3, &a);
    check("WindowsStringHasEmbeddedNull", WindowsStringHasEmbeddedNull(a, &r) == 0 && r == 1 && WindowsStringHasEmbeddedNull(h, &r) == 0 && r == 0, r);
    WindowsDeleteString(a);
    check("the empty one", WindowsCreateString(L"", 0, &a) == 0 && !a && !*WindowsGetStringRawBuffer(0, &n) && n == 0, n);
}

static void uuids(void) {
    U8 a[16], b[16]; int st = 9; char *t = 0; W *w = 0;
    static const U8 known[16] = { 0x1E, 0x6D, 0x82, 0x43, 0x18, 0xE7, 0xEE, 0x42, 0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE };
    int r = UuidCreate(a); UuidCreate(b);
    check("UuidCreate", r == 0 && !UuidEqual(a, b, &st) && st == 0 && !UuidIsNil(a, &st) && (a[7] & 0xF0) == 0x40 && (a[8] & 0xC0) == 0x80, a[7] << 8 | a[8]);
    r = UuidToStringA(known, &t);
    check("UuidToStringA", r == 0 && same(t, "43826d1e-e718-42ee-bc55-a1e261c37bfe", 37), r);
    r = UuidFromStringA(t, a);
    check("UuidFromStringA", r == 0 && UuidEqual(a, known, &st), r);
    r = UuidToStringW(known, &w);
    check("UuidToStringW", r == 0 && text(w, L"43826d1e-e718-42ee-bc55-a1e261c37bfe"), r);
    check("RpcStringFree", RpcStringFreeA(&t) == 0 && !t && RpcStringFreeW(&w) == 0 && !w, 0);
    r = UuidFromStringW(L"{43826d1e-e718-42ee-bc55-a1e261c37bfe}", a);
    check("with braces", r == 1705, r);
    r = UuidFromStringW(0, a);
    check("of nothing", r == 0 && UuidIsNil(a, &st), r);
}

static void files(void) {
    W t[320], u[320]; U32 n = GetTempPathW(300, t), got; static const W name[] = L"edge1.tmp";
    for (U32 i = 0; i <= n; i++) u[i] = t[i];
    for (int i = 0; i < 10; i++) t[n + i] = name[i], u[n + i] = name[i];
    u[n] = 'x';
    // CREATEFILE2_EXTENDED_PARAMETERS: FILE_ATTRIBUTE_NORMAL, FILE_FLAG_SEQUENTIAL_SCAN.
    U32 more[8] = { 32, 0x80, 0x08000000 };
    H h = CreateFile2(t, 0x40000000, 0, 2, more);
    check("CreateFile2", h != (H)-1 && WriteFile(h, "hello", 5, &got, 0) && got == 5, GetLastError());
    CloseHandle(h);
    int r = CopyFile2(t, u, 0);
    check("CopyFile2", r == 0 && GetFileAttributesW(u) != ~0u, r);
    U32 once[8] = { 32, 1 }; // COPY_FILE_FAIL_IF_EXISTS
    r = CopyFile2(t, u, once);
    check("CopyFile2, once", (U32)r == 0x80070050, r);
    check("DeleteFileW", DeleteFileW(t) && DeleteFileW(u), GetLastError());
}

static void windows(void) {
    H top = CreateWindowExW(0, L"STATIC", L"", 0x00CF0000, 0, 0, 200, 100, 0, 0, 0, 0), child = CreateWindowExW(0, L"STATIC", L"", 0x40000000, 0, 0, 50, 50, top, 0, 0, 0);
    H a = GetDC(top), b = GetDC(child), s = GetDC(0), m = CreateCompatibleDC(s);
    check("WindowFromDC", top && WindowFromDC(a) == top && child && WindowFromDC(b) == child, GetLastError());
    check("the screen's", WindowFromDC(s) == GetDesktopWindow(), 0);
    check("one in memory", m && !WindowFromDC(m) && !WindowFromDC(0), 0);
    ReleaseDC(top, a), ReleaseDC(child, b), ReleaseDC(0, s), DeleteDC(m);
    check("given back", !WindowFromDC(a) && !WindowFromDC(s), 0);
    DestroyWindow(top);
}

static void refusals(void) {
    H h = 0; void *rec = 0; int r;
    r = WerReportCreate(L"x", 0, 0, &h);
    check("WerReportCreate says no", r < 0, r);
    r = DnsQuery_A("example.com", 1, 0, 0, &rec, 0);
    check("DnsQuery_A says no", r != 0 && !rec, r);
    check("a filter for no window", !ChangeWindowMessageFilterEx((H)0x5555, 0x233, 1, 0) && GetLastError() == 1400, GetLastError());
    check("InSendMessageEx", InSendMessageEx(0) == 0, 0);
    check("IsHungAppWindow", IsHungAppWindow((H)0x5555) == 0, 0);
}

void start(void) {
    registry(), addresses(), access(), paths(), names(), device(), apartments(), shell(), strings(), uuids(), files(), windows(), refusals();
    date(0.0, 1899, 12, 6, 30, 0, 0, 0), date(2.5, 1900, 1, 1, 1, 12, 0, 0), date(-1.25, 1899, 12, 5, 29, 6, 0, 0);
    date(25569.0, 1970, 1, 4, 1, 0, 0, 0), date(46380.999999, 2026, 12, 5, 25, 0, 0, 0), date(-300000.0, 1078, 8, 5, 16, 0, 0, 0);
    W t[8];
    check("a date too late", !VariantTimeToSystemTime(2958466.0, t) && !VariantTimeToSystemTime(-657435.0, t), 0);
    out(bad ? "edge1: failed\n" : "edge1: ok, "); if (!bad) num(done), out(" checks\n");
    ExitProcess(bad ? 1 : 0);
}
