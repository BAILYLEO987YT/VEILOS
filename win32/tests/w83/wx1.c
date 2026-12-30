// Memory that is writable and executable, which is one or the other at a time
// (demand.rs, `swap`): code that writes the page it runs in, that writes
// another and runs it, over and over, and from two threads. And MoveFileEx's
// "at the next start" (nt/restart.rs): what is asked for is only noted. And
// RegGetValue on text stored without its terminator (kernel32/registry.rs).
typedef unsigned U32;
typedef unsigned char B;
typedef unsigned short W;
typedef void *H;
#define IMP __declspec(dllimport)
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP void *VirtualAlloc(void *, unsigned long long, U32, U32);
IMP H CreateThread(void *, unsigned long long, U32 (*)(void *), void *, U32, U32 *);
IMP U32 WaitForSingleObject(H, U32);
IMP H CreateFileW(const W *, U32, U32, void *, U32, U32, H);
IMP int CloseHandle(H);
IMP int CreateDirectoryW(const W *, void *);
IMP int MoveFileExW(const W *, const W *, U32);
IMP U32 GetFileAttributesW(const W *);
IMP U32 GetLastError(void);
IMP long RegGetValueW(H, const W *, const W *, U32, U32 *, void *, U32 *);
IMP long RegGetValueA(H, const char *, const char *, U32, U32 *, void *, U32 *);
IMP long RegSetKeyValueW(H, const W *, const W *, U32, const void *, U32);
IMP long RegDeleteTreeW(H, const W *);

static int failed;
static void out(const char *s) {
    U32 n = 0, w;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &w, 0);
}
static void check(const char *what, int ok) {
    out(ok ? "  ok    " : "  FAILED "), out(what), out("\n");
    failed |= !ok;
}

// mov eax, N; ret
static void write_code(volatile B *p, U32 n) {
    p[0] = 0xB8;
    for (int i = 0; i < 4; i++) p[1 + i] = n >> 8 * i;
    p[5] = 0xC3;
}

static U32 other(void *at) {
    volatile B *p = at;
    U32 bad = 0;
    for (U32 i = 0; i < 2000; i++) {
        write_code(p, i);
        bad += ((U32 (*)(void))p)() != i;
    }
    return bad;
}

IMP int GetExitCodeThread(H, U32 *);

void start(void) {
    B *p = VirtualAlloc(0, 0x3000, 0x3000, 0x40);
    check("a page is given that is writable and executable", p != 0);
    if (!p) ExitProcess(1);
    U32 bad = 0;
    for (U32 i = 0; i < 500; i++) {
        write_code(p, i);
        bad += ((U32 (*)(void))p)() != i;
    }
    check("what is written runs, 500 times over", !bad);

    // inc dword [rip + 0x0A]; jnz-free loop: it writes the page it is in.
    //   mov ecx, 1000 / L: inc dword [rip+X] / dec ecx / jnz L / mov eax,[rip+Y] / ret
    static const B self[] = {0xB9, 0xE8, 3, 0, 0, 0xFF, 0x05, 0x0B, 0, 0, 0, 0xFF, 0xC9, 0x75, 0xF6, 0x8B, 0x05, 1, 0, 0, 0, 0xC3, 0, 0, 0, 0};
    B *q = p + 0x1000;
    for (U32 i = 0; i < sizeof self; i++) q[i] = self[i];
    check("code changes a number in its own page, 1000 times", ((U32 (*)(void))q)() == 1000);

    // Two threads, each with code of its own in the same page.
    U32 a = 1, b = 1;
    H t = CreateThread(0, 0, other, p + 0x2000, 0, 0), u = CreateThread(0, 0, other, p + 0x2800, 0, 0);
    int ended = !WaitForSingleObject(t, 60000) && !WaitForSingleObject(u, 60000);
    GetExitCodeThread(t, &a), GetExitCodeThread(u, &b);
    check("two threads write and run code in one page", ended && !a && !b);

    CreateDirectoryW(L"C:\\tmp\\wx1", 0);
    CloseHandle(CreateFileW(L"C:\\tmp\\wx1\\a", 0x40000000, 0, 0, 2, 0, 0));
    check("a file is to go at the next start", MoveFileExW(L"C:\\tmp\\wx1\\a", 0, 4));
    check("and its folder", MoveFileExW(L"C:\\tmp\\wx1", 0, 4));
    check("both are still there", GetFileAttributesW(L"C:\\tmp\\wx1\\a") != ~0u);
    static W pending[8192];
    U32 size = sizeof pending;
    check("and are in the registry's list", !RegGetValueW((H)0xFFFFFFFF80000002, L"SYSTEM\\CurrentControlSet\\Control\\Session Manager", L"PendingFileRenameOperations", 0x20, 0, pending, &size) && size > 40);
    // Text stored without its terminator (as VS Code stores its device's ID):
    // the size asked for first is the size it then takes.
#define USER ((H)0xFFFFFFFF80000001)
#define KEY L"Software\\VeilTestWx1"
    RegSetKeyValueW(USER, KEY, L"bare", 1, L"abc", 6);
    RegSetKeyValueW(USER, KEY, L"exp", 2, L"a%SystemDrive%", 28);
    RegSetKeyValueW(USER, KEY, L"list", 7, L"one\0two", 14);
    RegSetKeyValueW(USER, KEY, L"none", 1, L"", 0);
    static const struct { const W *w; const char *a; U32 flags, wide, narrow; } T[] = {
        {L"bare", "bare", 2, 8, 4}, {L"exp", "exp", 2, 30, 15}, {L"list", "list", 0x20, 18, 9}, {L"none", "none", 2, 2, 1},
    };
    for (int i = 0; i < 4; i++) {
        W w[20];
        char a[20];
        for (int j = 0; j < 20; j++) w[j] = 0x5555, a[j] = 0x55;
        U32 n = 0, m = 0;
        int ok = !RegGetValueW(USER, KEY, T[i].w, T[i].flags, 0, 0, &n) && n == T[i].wide;
        ok = ok && !RegGetValueW(USER, KEY, T[i].w, T[i].flags, 0, w, &n) && w[T[i].wide / 2] == 0x5555;
        n = T[i].wide - 1;
        ok = ok && RegGetValueW(USER, KEY, T[i].w, T[i].flags, 0, w, &n) == 234 && n == T[i].wide;
        ok = ok && !RegGetValueA(USER, "Software\\VeilTestWx1", T[i].a, T[i].flags, 0, 0, &m) && m == T[i].narrow;
        ok = ok && !RegGetValueA(USER, "Software\\VeilTestWx1", T[i].a, T[i].flags, 0, a, &m) && a[T[i].narrow] == 0x55;
        check("a registry text's size is what it takes", ok);
        if (!i) check("and it is terminated", w[0] == 'a' && w[2] == 'c' && !w[3] && a[2] == 'c' && !a[3]);
        if (i == 1) check("and expanded", w[1] == 'C' && w[2] == ':' && !w[3] && a[1] == 'C' && !a[3]);
    }
    RegDeleteTreeW(USER, KEY);
    out(failed ? "wx1: failed\n" : "wx1: all passed\n");
    ExitProcess(failed);
}
