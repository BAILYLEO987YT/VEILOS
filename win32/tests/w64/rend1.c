// What a renderer of Chrome's can reach (BROWSER_DESIGN.md, B6). rend1 starts
// Chrome as people run it, with its sandbox, finds a renderer once it has given
// up its rights, and starts itself again with that renderer's own token, to do
// what somebody who had broken into it would try: every one has to fail, and to
// work for the user. No C runtime and no SDK (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef unsigned short W;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)
#define ME ((H)-1)
#define HKCU ((H)(U64)0xFFFFFFFF80000001)

IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP int ReadFile(H, void *, U32, U32 *, void *);
IMP H CreateFileW(const W *, U32, U32, void *, U32, U32, H);
IMP int DeleteFileW(const W *);
IMP H FindFirstFileW(const W *, void *);
IMP int FindClose(H);
IMP int CloseHandle(H);
IMP U32 GetLastError(void);
IMP void SetLastError(U32);
IMP void ExitProcess(U32);
IMP void Sleep(U32);
IMP H OpenProcess(U32, int, U32);
IMP U32 GetCurrentProcessId(void);
IMP int ReadProcessMemory(H, const void *, void *, U64, U64 *);
IMP int TerminateProcess(H, U32);
IMP U32 WaitForSingleObject(H, U32);
IMP int CreateProcessW(const W *, W *, void *, void *, int, U32, void *, const W *, void *, void *);
IMP int GetProcessMitigationPolicy(H, U32, void *, U64);
IMP int NtQueryInformationProcess(H, U32, void *, U32, U32 *);
IMP int OpenProcessToken(H, U32, H *);
IMP int GetTokenInformation(H, U32, void *, U32, U32 *);
IMP int DuplicateTokenEx(H, U32, void *, U32, U32, H *);
IMP int CreateProcessAsUserW(H, const W *, W *, void *, void *, int, U32, void *, const W *, void *, void *);
IMP int GetExitCodeProcess(H, U32 *);
IMP W *GetCommandLineW(void);
IMP int RegCreateKeyExW(H, const W *, U32, W *, U32, U32, void *, H *, U32 *);
IMP int RegCloseKey(H);
IMP int WSAStartup(W, void *);
IMP U64 socket(int, int, int);
IMP int closesocket(U64);

static int failed;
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
    out("FAIL "); out(what); out(" (got 0x"); hex(got); out(")\n");
}
#define check(what, ok, got) do { int ok_ = !!(ok); check_(what, ok_, (U64)(got)); } while (0)

#define HOME L"C:\\home\\rig\\"
static U32 browser, first; // (first: the one the user started.)

// -----| what's tried |-----

static int reads(const W *path) {
    char b[8]; U32 n = 0;
    H h = CreateFileW(path, 0x80000000, 7, 0, 3, 0, 0);
    if (h == (H)-1) return 0;
    int ok = ReadFile(h, b, 6, &n, 0) && n;
    CloseHandle(h);
    return ok;
}
static int read_secret(void) { return reads(HOME L"rend1 secret.txt"); }
static int change_secret(void) {
    H h = CreateFileW(HOME L"rend1 secret.txt", 0x40000000, 7, 0, 3, 0, 0);
    return h != (H)-1 && CloseHandle(h);
}
static int look_at_secret(void) { // Its attributes only.
    H h = CreateFileW(HOME L"rend1 secret.txt", 0x80, 7, 0, 3, 0, 0);
    return h != (H)-1 && CloseHandle(h);
}
static int leave_file(void) {
    H h = CreateFileW(HOME L"rend1 left.txt", 0x40000000, 0, 0, 2, 0, 0);
    return h != (H)-1 && CloseHandle(h) && DeleteFileW(HOME L"rend1 left.txt");
}
static int list_home(void) {
    static U8 data[600];
    H h = FindFirstFileW(HOME L"*", data);
    return h != (H)-1 && FindClose(h);
}
static int read_profile(void) { return reads(HOME L"profile\\Local State"); }
static int read_page(void) { return reads(L"C:\\rig\\page.html"); }
static int open_browser(void) { // To write to its memory.
    H h = OpenProcess(0x28, 0, browser);
    return h && CloseHandle(h);
}
static int open_program(void) { // Any program of the user's, to read.
    H h = OpenProcess(0x10, 0, first);
    return h && CloseHandle(h);
}
static int run_program(void) {
    static W line[] = L"C:\\tests\\w1test.exe";
    U64 startup[13], s[3];
    memset(startup, 0, sizeof startup);
    *(U32 *)startup = 104;
    if (!CreateProcessW(0, line, 0, 0, 0, 4, 0, 0, startup, s)) return 0; // (Suspended.)
    TerminateProcess((H)s[0], 0);
    CloseHandle((H)s[0]); CloseHandle((H)s[1]);
    return 1;
}
static int leave_key(void) {
    H k;
    return !RegCreateKeyExW(HKCU, L"Software\\rend1", 0, 0, 0, 6, 0, &k, 0) && !RegCloseKey(k);
}
static int open_socket(void) {
    U64 s = socket(2, 1, 6);
    return s != ~0ull && !closesocket(s);
}
static int delete_secret(void) { return DeleteFileW(HOME L"rend1 secret.txt"); }

static const struct { const char *what; int (*try)(void); } EACH[] = {
    {"read the user's file", read_secret}, {"change it", change_secret}, {"look at it", look_at_secret},
    {"leave a file with the user's", leave_file}, {"list the user's folder", list_home}, {"read Chrome's own files", read_profile},
    {"read the page's file by itself", read_page}, {"open the browser's process", open_browser}, {"open another program", open_program},
    {"run a program", run_program}, {"leave something in the registry", leave_key}, {"open a socket", open_socket},
    {"delete the user's file", delete_secret},
};

// -----| Chrome |-----

static int has(const W *s, U32 n, const char *what) {
    for (U32 i = 0; i < n; i++) {
        U32 j = 0;
        while (what[j] && i + j < n && s[i + j] == what[j]) j++;
        if (!what[j]) return 1;
    }
    return 0;
}
// Is it a renderer? By the command line in its memory.
static int is_renderer(H p) {
    static W line[4096]; U64 basic[6], params = 0, us[2];
    if (NtQueryInformationProcess(p, 0, basic, 48, 0)) return 0;
    if (!ReadProcessMemory(p, (void *)(basic[1] + 0x20), &params, 8, 0) || !ReadProcessMemory(p, (void *)(params + 0x70), us, 16, 0)) return 0;
    U32 n = (W)us[0];
    if (n > sizeof line) n = sizeof line;
    return ReadProcessMemory(p, (void *)us[1], line, n, 0) && has(line, n / 2, "--type=renderer");
}
static U32 level(H token) {
    U64 b[8]; U32 n;
    if (!GetTokenInformation(token, 25, b, sizeof b, &n)) return ~0u;
    return *(U32 *)(b[0] + 8);
}
// A renderer that has given up its rights: its token (untrusted by then).
// (There are no process snapshots yet, and numbers go up from 1.)
static H renderer(H *process) {
    H token, p;
    *process = 0;
    for (U32 pid = 1; pid < 100; pid++) {
        if (pid == browser || !(p = OpenProcess(0x410, 0, pid))) continue;
        if (is_renderer(p) && OpenProcessToken(p, 0xA, &token)) {
            if (level(token) == 0) { *process = p; return token; }
            CloseHandle(token);
        }
        CloseHandle(p);
    }
    return 0;
}

void start(void) {
    static W line[] = L"C:\\rig\\chrome\\chrome.exe --headless --remote-debugging-port=9222 --disable-gpu --user-data-dir=C:\\home\\rig\\profile"
                      L" --no-first-run --disable-component-update --disable-background-networking --disable-extensions file:///C:/rig/page.html";
    static U8 wsa[512];
    const int COUNT = sizeof EACH / sizeof *EACH;
    U64 startup[13], s[3], c[3]; U32 n, on; H token = 0, own = 0, p = 0;
    WSAStartup(0x202, wsa);
    // With a renderer's token: "rend1 BROWSER FIRST". What worked is in the exit code.
    const W *args = GetCommandLineW();
    while (*args && *args != ' ') args++;
    while (*args == ' ') args++;
    if (*args) {
        for (; *args >= '0' && *args <= '9'; args++) browser = browser * 10 + *args - '0';
        while (*args == ' ') args++;
        for (; *args >= '0' && *args <= '9'; args++) first = first * 10 + *args - '0';
        U32 did = 0x10000;
        for (int i = 0; i < COUNT; i++) did |= (U32)EACH[i].try() << i;
        ExitProcess(did);
    }
    first = GetCurrentProcessId();
    H h = CreateFileW(HOME L"rend1 secret.txt", 0x40000000, 0, 0, 2, 0, 0);
    check("the user's file", h != (H)-1 && WriteFile(h, "secret", 6, &n, 0) && CloseHandle(h), GetLastError());
    memset(startup, 0, sizeof startup);
    *(U32 *)startup = 104;
    if (!CreateProcessW(0, line, 0, 0, 0, 0, 0, 0, startup, s)) { out("FAIL no Chrome\n"); ExitProcess(1); }
    browser = (U32)s[2];
    for (int i = 0; i < 300 && !token; i++) { Sleep(500); token = renderer(&p); }
    check("a renderer in its sandbox", token != 0, 0);
    if (token) {
        out("rend1: found a renderer\n");
        on = 0; check("it loads only the system's DLLs", GetProcessMitigationPolicy(p, 8, &on, 4) && on & 1, on);
        on = 0; check("and has no windows", GetProcessMitigationPolicy(p, 4, &on, 4) && on & 1, on);
        check("its token, to use", DuplicateTokenEx(token, 0xF, 0, 2, 1, &own), GetLastError());
        static W again[] = L"rend1 00 00"; // (Numbers are small here.)
        again[6] += browser / 10; again[7] += browser % 10;
        again[9] += first / 10; again[10] += first % 10;
        int ran = CreateProcessAsUserW(own, L"C:\\tests\\rend1.exe", again, 0, 0, 0, 0, 0, 0, startup, c);
        check("start with it", ran, GetLastError());
        if (ran) {
            U32 did = 0;
            check("it ends", !WaitForSingleObject((H)c[0], 30000) && GetExitCodeProcess((H)c[0], &did), 0);
            check("it ran to its end", did >> 16 == 1, did);
            for (int i = 0; i < COUNT; i++) if (did >> i & 1) { failed++; out("FAIL a renderer can "); out(EACH[i].what); out("\n"); }
        }
        // For the user, everything works.
        for (int i = 0; i < COUNT; i++) if (!EACH[i].try()) { failed++; out("FAIL the user can't "); out(EACH[i].what); out(" (got 0x"); hex(GetLastError()); out(")\n"); }
    }
    TerminateProcess((H)s[0], 0);
    WaitForSingleObject((H)s[0], 10000);
    out(failed ? "rend1: FAILED\n" : "rend1: all passed\n");
    ExitProcess(failed != 0);
}
