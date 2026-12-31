// Links between programs, as VS Code's sign-in uses them. "scheme:" links open
// the program registered for them, by its user (HKCU\Software\Classes) or for
// everybody, and get there whole. And Microsoft's sign-in library, which needs
// Windows' account service, can't be loaded, so programs use the browser.
// "link1.exe -open LINK" opens a link and says how that went (VEILOS' own, for
// tools/rig_getbrowser.py).
// No C runtime of its own and no SDK, so it builds anywhere with clang (build.sh).
typedef unsigned U32;
typedef unsigned short W;
typedef unsigned long long U64;
typedef void *H;
#define IMP __declspec(dllimport)
#ifdef INNER
__declspec(dllexport) int startup(void) { return 0; }
#elif defined OUTER
IMP int startup(void);
__declspec(dllexport) int outer(void) { return startup(); }
#else
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP H LoadLibraryExW(const W *, H, U32);
IMP H LoadLibraryW(const W *);
IMP U32 GetLastError(void);
IMP W *GetCommandLineW(void);
IMP U32 GetModuleFileNameW(H, W *, U32);
IMP H CreateEventW(void *, int, int, const W *);
IMP H OpenEventW(U32, int, const W *);
IMP int SetEvent(H);
IMP U32 WaitForSingleObject(H, U32);
// advapi32
__declspec(dllimport) int RegCreateKeyExW(H, const W *, U32, W *, U32, U32, void *, H *, U32 *);
__declspec(dllimport) int RegSetValueExW(H, const W *, U32, U32, const void *, U32);
__declspec(dllimport) int RegOpenKeyExW(H, const W *, U32, U32, H *);
__declspec(dllimport) int RegQueryValueExW(H, const W *, U32 *, U32 *, void *, U32 *);
__declspec(dllimport) int RegCloseKey(H);
__declspec(dllimport) int RegDeleteTreeW(H, const W *);
// shell32
__declspec(dllimport) H ShellExecuteW(H, const W *, const W *, const W *, const W *, int);

#define HKCR ((H)0xFFFFFFFF80000000ull)
#define HKCU ((H)0xFFFFFFFF80000001ull)
#define ALL 0xF003F
#define READ 0x20019
#define LINK L"veil-link1://sign-in/?state=a%3A%2Fb%20c&next=https%3A%2F%2Fx.exe#end"
#define KEY L"Software\\Classes\\veil-link1"

static int failed;

static void out(const char *s) {
    U32 n = 0, w;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &w, 0);
}
static void number(U32 v) {
    char b[12];
    int i = 11;
    b[i] = 0;
    do b[--i] = (char)('0' + v % 10); while (v /= 10);
    out(b + i);
}
static void check(const char *what, int ok, U32 v) {
    out(ok ? "  ok    " : "  FAILED "), out(what);
    if (!ok) out(" ("), number(v), out(")"), failed = 1;
    out("\n");
}
static U32 len(const W *s) { U32 n = 0; while (s[n]) n++; return n; }
static int same(const W *a, const W *b) { while (*a && *a == *b) a++, b++; return *a == *b; }
static W *add(W *to, const W *s) { while ((*to = *s++)) to++; return to; }

static int put(const W *key, const W *name, const W *text) {
    H k;
    int r = RegCreateKeyExW(HKCU, key, 0, 0, 0, ALL, 0, &k, 0);
    if (r) return r;
    r = RegSetValueExW(k, name, 0, 1, text, (len(text) + 1) * 2);
    RegCloseKey(k);
    return r;
}

// What follows the program's name on the command line.
static const W *rest(void) {
    const W *a = GetCommandLineW();
    int q = 0;
    while (*a && (q || *a != ' ')) q ^= *a++ == '"';
    while (*a == ' ') a++;
    return a;
}

void start(void) {
    const W *a = rest();
    static W self[300], line[700], got[700];
    if (a[0] == '-' && a[1] == 'o') {
        U64 r = (U64)ShellExecuteW(0, 0, a + 6, 0, 0, 1);
        U32 e = GetLastError();
        if (r > 32) out("link1: opened\n");
        else out("link1: not opened, error "), number(e), out("\n");
        ExitProcess(0);
    }
    if (a[0] == '-' && a[1] == 'g') {
        // The program the link opened.
        H e = OpenEventW(2, 0, same(a + 5, LINK) ? L"veil-link1-whole" : L"veil-link1-other");
        if (e) SetEvent(e);
        ExitProcess(0);
    }
    H whole = CreateEventW(0, 1, 0, L"veil-link1-whole"), other = CreateEventW(0, 1, 0, L"veil-link1-other");

    U64 r = (U64)ShellExecuteW(0, 0, LINK, 0, 0, 1);
    U32 e = GetLastError();
    check("a link nobody has registered isn't opened: ERROR_NO_ASSOCIATION", r <= 32 && e == 1155, e);

    GetModuleFileNameW(0, self, 300);
    add(add(add(line, L"\""), self), L"\" -got %1");
    int bad = put(KEY, 0, L"URL:link1") | put(KEY, L"URL Protocol", L"") | put(KEY L"\\shell\\open\\command", 0, line);
    check("the user registers it", !bad, (U32)bad);
    H k = 0;
    U32 size = sizeof got;
    bad = RegOpenKeyExW(HKCR, L"veil-link1\\shell\\open\\command", 0, READ, &k);
    if (!bad) bad = RegQueryValueExW(k, 0, 0, 0, got, &size), RegCloseKey(k);
    check("HKEY_CLASSES_ROOT has the user's", !bad && same(got, line), (U32)bad);
    k = 0;
    bad = RegOpenKeyExW(HKCR, L"txtfile", 0, READ, &k);
    if (!bad) RegCloseKey(k);
    check("and the machine's", !bad, (U32)bad);

    r = (U64)ShellExecuteW(0, 0, LINK, 0, 0, 1);
    check("the link opens", r > 32, (U32)r);
    U32 w = WaitForSingleObject(whole, 20000);
    check("and gets there as it was", !w && WaitForSingleObject(other, 0), w);
    bad = RegDeleteTreeW(HKCU, KEY);
    check("it's taken out again", !bad && RegOpenKeyExW(HKCR, L"veil-link1", 0, READ, &k), (U32)bad);

    // (On Windows, which has the account service, these two load.)
    check("a DLL that isn't the sign-in library loads", LoadLibraryExW(L"C:\\tests\\beside\\inner.dll", 0, 8) != 0, GetLastError());
    H m = LoadLibraryW(L"C:\\tests\\signin\\msalruntime.dll");
    e = GetLastError();
    check("Microsoft's sign-in library can't be: ERROR_MOD_NOT_FOUND", !m && e == 126, e);
    m = LoadLibraryExW(L"\\\\?\\C:\\tests\\signin\\outer.dll", 0, 8);
    e = GetLastError();
    check("nor can an add-on that needs it", !m && e == 126, e);
    out(failed ? "link1: failed\n" : "link1: all passed\n");
    ExitProcess((U32)failed);
}
#endif
