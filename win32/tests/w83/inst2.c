// Installing, step by step. Each argument is a step:
//   "=CODE COMMAND"  run it; it must end with this code
//   "+PATH" "-PATH"  the file or folder must (not) be there
//   "~PATH"          it must go within half a minute: an uninstaller may end
//                    while a copy of it, which can delete it, goes on
//   "?KEY|NAME|TEXT" the value under HKEY_LOCAL_MACHINE must be this
//   "!KEY"           the key under HKEY_LOCAL_MACHINE must not be there
typedef unsigned U32;
typedef unsigned short W;
typedef void *H;
#define IMP __declspec(dllimport)
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP W *GetCommandLineW(void);
IMP W **CommandLineToArgvW(const W *, int *);
IMP int CreateProcessW(const W *, W *, void *, void *, int, U32, void *, const W *, void *, void *);
IMP U32 WaitForSingleObject(H, U32);
IMP void Sleep(U32);
IMP int GetExitCodeProcess(H, U32 *);
IMP U32 GetFileAttributesW(const W *);
IMP long RegGetValueW(H, const W *, const W *, U32, U32 *, void *, U32 *);
IMP long RegOpenKeyExW(H, const W *, U32, U32, H *);
IMP int WideCharToMultiByte(U32, U32, const W *, int, char *, int, const char *, int *);

static void out(const char *s) {
    U32 n = 0, w;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &w, 0);
}
static void outw(const W *s) {
    char b[1024];
    if (WideCharToMultiByte(65001, 0, s, -1, b, sizeof b, 0, 0)) out(b);
}
static void hex(U32 v) {
    char b[] = " (0x00000000)";
    for (int i = 0; i < 8; i++) b[4 + i] = "0123456789abcdef"[v >> (28 - 4 * i) & 15];
    out(b);
}

static int failed;
static U32 number(W **s) {
    U32 n = 0;
    while (**s >= '0' && **s <= '9') n = n * 10 + *(*s)++ - '0';
    return n;
}

static int step(W *s, U32 *seen) {
    const H HKLM = (H)0xFFFFFFFF80000002;
    static W got[1024];
    U32 si[26] = {104}, size = sizeof got;
    H pi[3];
    W kind = *s++, *part[3] = {s, 0, 0};
    switch (kind) {
    case '=': {
        U32 want = number(&s);
        if (!CreateProcessW(0, ++s, 0, 0, 0, 0, 0, 0, si, pi) || WaitForSingleObject(pi[0], 3600000)) return 0;
        GetExitCodeProcess(pi[0], seen);
        return *seen == want;
    }
    case '+': return GetFileAttributesW(s) != 0xFFFFFFFF;
    case '-': return GetFileAttributesW(s) == 0xFFFFFFFF;
    case '~':
        for (int i = 0; i < 60 && GetFileAttributesW(s) != 0xFFFFFFFF; i++) Sleep(500);
        return GetFileAttributesW(s) == 0xFFFFFFFF;
    case '!':
        // (An NSIS uninstaller goes on after the folder has gone.)
        for (int i = 0; i < 60 && RegOpenKeyExW(HKLM, s, 0, 0x20019, pi) == 0; i++) Sleep(500);
        return RegOpenKeyExW(HKLM, s, 0, 0x20019, pi) != 0;
    case '?':
        for (int n = 1; *s; s++)
            if (*s == '|' && n < 3) *s = 0, part[n++] = s + 1;
        *seen = RegGetValueW(HKLM, part[0], part[1], 2, 0, got, &size);
        if (*seen) return 0;
        for (U32 i = 0;; i++) {
            if (got[i] != part[2][i]) return outw(got), 0;
            if (!got[i]) return 1;
        }
    }
    return 0;
}

void start(void) {
    int n;
    W **a = CommandLineToArgvW(GetCommandLineW(), &n);
    for (int i = 1; i < n; i++) {
        U32 seen = 0;
        out("  "), outw(a[i]);
        int ok = step(a[i], &seen);
        out(ok ? "  ok" : "  FAILED"), hex(seen), out("\n");
        failed |= !ok;
    }
    out(failed ? "inst2: failed\n" : "inst2: all passed\n");
    ExitProcess(failed);
}
