// Installs a program by its installer, runs it, and uninstalls it, as Settings
// would: by the command its uninstall entry in the registry gives.
//   inst1 INSTALL-COMMAND KEY FOLDER PROGRAM CODE UNINSTALL-ARGUMENTS [SHORTCUT]
// KEY is the entry's name, FOLDER where it's to be, PROGRAM a file there that
// ends with CODE, SHORTCUT a .lnk that's there as long as it's installed.
// If the installer fails, C:\tmp\inst1.log is shown.
// "-" as UNINSTALL-ARGUMENTS: stop once it has run.
// No C runtime of its own and no SDK, so it builds anywhere with clang (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef void *H;
typedef unsigned short W;
#define IMP __declspec(dllimport)
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP U32 GetLastError(void);
IMP void Sleep(U32);
IMP U32 WaitForSingleObject(H, U32);
IMP int GetExitCodeProcess(H, U32 *);
IMP int CreateProcessW(const W *, W *, void *, void *, int, U32, void *, const W *, void *, void *);
IMP U32 GetFileAttributesW(const W *);
IMP W *GetCommandLineW(void);
IMP W **CommandLineToArgvW(const W *, int *);
IMP H CreateFileW(const W *, U32, U32, void *, U32, U32, H);
IMP int ReadFile(H, void *, U32, U32 *, void *);
IMP int IsUserAnAdmin(void);
IMP U32 RegGetValueW(H, const W *, const W *, U32, U32 *, void *, U32 *);

static int failed;

static void out(const char *s) {
    U32 n = 0, done;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &done, 0);
}

static void outw(const W *s) {
    char c[2] = {0, 0};
    for (; *s; s++) c[0] = *s < 128 ? (char)*s : '?', out(c);
}

static void hex(U32 v) {
    char b[11] = "0x00000000";
    for (int i = 9; i > 1; i--, v >>= 4) b[i] = "0123456789abcdef"[v & 15];
    out(b);
}

static void check(const char *what, int ok, U32 v) {
    out(ok ? "  ok    " : "  FAILED "), out(what), out(" ("), hex(v), out(")\n");
    if (!ok) failed = 1;
}

static W *put(W *to, const W *s) {
    while (*s) *to++ = *s++;
    *to = 0;
    return to;
}

static U32 run(const W *command, const char *what) {
    static W line[2048];
    U32 si[26] = {104}, code = 0;
    H pi[3];
    put(line, command);
    out("  runs  "), outw(line), out("\n");
    if (!CreateProcessW(0, line, 0, 0, 0, 0, 0, 0, si, pi)) {
        check(what, 0, GetLastError());
        return 0xFFFFFFFF;
    }
    if (WaitForSingleObject(pi[0], 90000)) {
        check(what, 0, 0x102);
        return 0xFFFFFFFF;
    }
    GetExitCodeProcess(pi[0], &code);
    return code;
}

// What an installer told to write one has to say for itself.
static void log_of(void) {
    static char b[4096];
    U32 n;
    H f = CreateFileW(L"C:\\tmp\\inst1.log", 0x80000000, 7, 0, 3, 0, 0);
    if (f == (H)-1) return;
    while (ReadFile(f, b, sizeof b - 1, &n, 0) && n) b[n] = 0, out(b);
}

static U32 number(const W *s) {
    U32 n = 0;
    while (*s) n = n * 10 + *s++ - '0';
    return n;
}

static int there(const W *path) { return GetFileAttributesW(path) != 0xFFFFFFFF; }

static int uninstall_command(const W *key, W *to, U32 size) {
    static W path[512];
    put(put(path, L"Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\"), key);
    return !RegGetValueW((H)0xFFFFFFFF80000002, path, L"UninstallString", 2, 0, to, &size);
}

void start(void) {
    static W command[2048], program[1024];
    int n;
    W **a = CommandLineToArgvW(GetCommandLineW(), &n);
    if (n < 7) out("inst1: what to install?\n"), ExitProcess(2);
    out("inst1: "), out(IsUserAnAdmin() ? "as an administrator\n" : "\n");
    put(put(put(program, a[3]), L"\\"), a[4]);
    check("nothing there before", !there(program), 0);
    U32 r = run(a[1], "installs");
    check("the installer ends well", r == 0, r);
    if (r) log_of();
    // (An installer may end while a copy of it goes on.)
    for (int i = 0; i < 60 && !there(program); i++) Sleep(500);
    check("the program is there", there(program), 0);
    check("so is its uninstall entry", uninstall_command(a[2], command, sizeof command / 2), 0);
    if (n > 7) check("and its shortcut", there(a[7]), 0);
    static W quoted[1024];
    put(put(put(quoted, L"\""), program), L"\"");
    r = run(quoted, "runs");
    check("the program runs", r == number(a[5]), r);
    if (a[6][0] != '-' || a[6][1]) {
        W *end = command;
        while (*end) end++;
        put(put(end, L" "), a[6]);
        r = run(command, "uninstalls");
        check("the uninstaller ends well", r == 0, r);
        if (r) log_of();
        for (int i = 0; i < 60 && there(a[3]); i++) Sleep(500);
        check("the program is gone", !there(program), 0);
        check("and its folder", !there(a[3]), 0);
        check("and its uninstall entry", !uninstall_command(a[2], command, sizeof command / 2), 0);
        if (n > 7) check("and its shortcut", !there(a[7]), 0);
    }
    out(failed ? "inst1: failed\n" : "inst1: all passed\n");
    ExitProcess(failed);
}
