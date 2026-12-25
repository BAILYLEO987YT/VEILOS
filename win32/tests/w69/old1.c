// System calls by number, as any program can make them. VEILOS's older ones
// are refused (one was memcpy, for the kernel's memory too), but for a few
// functions nothing else provides; those and ntdll's are given the kernel's
// addresses, ones that don't exist and odd ones, and the kernel must live.
// old1 N: only call number N (hexadecimal). old1 v: say each one. Not a test on Windows.
// No C runtime and no SDK, so it builds anywhere with clang (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef unsigned short U16;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP char *GetCommandLineA(void);
IMP H CreateFileW(const U16 *, U32, U32, void *, U32, U32, H);
IMP H LoadLibraryA(const char *);
IMP void *GetProcAddress(H, const char *);
IMP int NtClose(H);
IMP int NtCreateDirectoryObject(H *, U32, void *);
IMP int NtQueryObject(H, U32, void *, U32, U32 *);
IMP int NtCreateEvent(H *, U32, void *, U32, U32);

// ntdll's calls (win32/nt_abi): the first, how many, and one of them.
#define NT 0x02000000
#define CALLS 157
#define OPEN_TOKEN 111
#define DENIED 0xC0000022

static int failed;

static void out(const char *s) {
    U32 n = 0, w;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &w, 0);
}
static void number(const char *what, U64 v) {
    char b[96], *p = b;
    while (*what) *p++ = *what++;
    *p++ = ' ';
    int from = 60;
    while (from > 0 && !(v >> from)) from -= 4;
    for (int i = from; i >= 0; i -= 4) *p++ = "0123456789abcdef"[v >> i & 15];
    *p++ = '\n', *p = 0;
    out(b);
}
static void check(const char *what, int ok) {
    if (ok) return;
    failed++;
    out("FAIL "), out(what), out("\n");
}
static U64 more; // its arguments after the fourth
static U64 raw(U64 id, U64 a, U64 b, U64 c, U64 d) {
    register U64 r10 __asm__("r10") = a;
    register U64 r8 __asm__("r8") = c;
    register U64 r9 __asm__("r9") = d;
    U64 r = id;
    __asm__ volatile("sub $0x80, %%rsp\n mov %[e], 0x28(%%rsp)\n mov %[e], 0x30(%%rsp)\n mov %[e], 0x38(%%rsp)\n mov %[e], 0x40(%%rsp)\n syscall\n add $0x80, %%rsp"
                     : "+a"(r), "+r"(r10), "+r"(r8), "+r"(r9), "+d"(b) : [e] "r"(more) : "rcx", "r11", "memory", "cc");
    return r;
}
static U8 room[0x4000];

int start(void) {
    struct { U16 size; U64 at; } __attribute__((packed)) idt = {0, 0};
    __asm__ volatile("sidt %0" : "=m"(idt));
    U64 kernel = idt.at;
    U32 only = 0;
    int tell = 0;
    const char *c = GetCommandLineA();
    while (*c && *c != ' ') c++;
    while (*c == ' ') c++;
    if (*c == 'v') tell = 1, c++;
    for (; *c && *c != ' '; c++) only = only * 16 + (*c <= '9' ? *c - '0' : (*c | 32) - 'a' + 10);

    check("where the kernel is", kernel >= 0x1000);
    if (!only) {
        // memcpy and its like, from the kernel.
        static const U16 COPY[] = {0x9302, 0x9303, 0x1167};
        for (int k = 0; k < 3; k++) {
            for (int i = 0; i < 64; i++) room[i] = 0xA5;
            raw(COPY[k], (U64)room, kernel, 64, 0);
            int same = 1;
            for (int i = 0; i < 64; i++) same &= room[i] == 0xA5;
            if (!same) number("FAIL the kernel's memory was read by call", COPY[k]), failed++;
        }
        for (int i = 0; i < 64; i++) room[i] = 0xA5;
        raw(0x1165, (U64)room, 64, kernel, 64);
        check("the kernel's memory was read by memcpy_s", room[0] == 0xA5 && room[1] == 0xA5);
        if (failed) goto end;
    }
    // Every other one: it's not a call a program has.
    for (U32 id = only ? only : 1; id < 0x10000; id++) {
        if (tell) number("call", id);
        if ((U32)raw(id, (U64)room, (U64)room, 16, (U64)room) != DENIED) number("FAIL the program has call", id), failed++;
        if (only) break;
    }
    // But for those of functions it can still link to: given bad addresses.
    static const struct { const char *dll, *name; } LEFT[] = {
        {"kernel32.dll", "CreateThreadpoolIo"}, {"kernel32.dll", "CloseThreadpoolIo"}, {"kernel32.dll", "CreateThreadpool"}, {"kernel32.dll", "CloseThreadpool"},
        {"kernel32.dll", "InitializeThreadpoolEnvironment"}, {"kernel32.dll", "SetThreadpoolCallbackPool"}, {"kernel32.dll", "GetTempFileNameW"},
        {"kernel32.dll", "DebugBreakProcess"}, {"kernel32.dll", "GetMappedFileNameW"}, {"user32.dll", "GetClipCursor"}, {"user32.dll", "RegisterTouchWindow"},
        {"user32.dll", "GetMenuString"}, {"user32.dll", "GetKeyNameTextW"}, {"user32.dll", "OpenIcon"}, {"user32.dll", "CloseWindow"}, {"user32.dll", "ArrangeIconicWindows"},
        {"gdi32.dll", "FillRect"}, {"gdi32.dll", "DrawTextW"}, {"gdi32.dll", "DrawTextA"}, {"gdi32.dll", "GetDC"}, {"gdi32.dll", "ReleaseDC"}, {"gdi32.dll", "GetSystemMetrics"},
        {"uiautomationcore.dll", "UiaLookupId"}};
    U64 ways[] = {(U64)room + 0x1001, kernel + 0x800, 0x0000800000000000, 0xFFFF800000000000, 0xFFFFFFFFFFFFFFF9};
    int found = 0;
    for (int i = 0; i < (int)(sizeof LEFT / sizeof *LEFT) && !only; i++) {
        U64 (*f)(U64, U64, U64, U64) = GetProcAddress(LoadLibraryA(LEFT[i].dll), LEFT[i].name);
        if (tell) out(LEFT[i].name), out(f ? "\n" : ": gone\n");
        if (!f) continue;
        found++;
        for (int w = 0; w < 5; w++) f(ways[w], ways[w], ways[w], ways[w]), f(1, ways[w], 16, ways[w]), f(ways[w], 1, ways[w], 16);
    }
    if (!only) number("built-in functions tried", found);
    // Directories in directories, until the name is as long as one may be: it's
    // told whole, or there's none so long.
    if (!only) {
        static U16 part[500];
        static U8 told[0x11000];
        struct { U16 n, room; U16 *at; } name = {1000, 1000, part};
        for (int i = 0; i < 500; i++) part[i] = 'd';
        H at = 0; U64 length = 0; int e = 0, last = 499;
        for (int deep = 0; deep < 80; deep++) {
            // Near the end by one letter at a time, to meet every length.
            if (length > 32230) last = 0;
            name.n = (U16)((last + 1) * 2);
            struct { U64 n; H root; void *name; U64 flags, sd, q; } o = {48, at, &name, 0, 0, 0};
            H next = 0;
            for (int more = 0; more < 700; more++) {
                e = NtCreateDirectoryObject(&next, 0xF000F, &o);
                if (e) break;
                U32 got = 0;
                int q = NtQueryObject(next, 1, told, sizeof told, &got);
                U16 *us = (U16 *)told;
                length = us[0] / 2;
                if (!q && (us[1] != us[0] + 2 || got != 16u + us[1])) check("a long name is told whole", 0), more = 700;
                if (last) break;
                NtClose(next), name.n += 2;
                if (name.n > 1000) break;
            }
            if (e || !last) break;
            at = next;
        }
        check("names get long", length > 30000);
        check("... and then are refused", e < 0);
        number("the longest", length);
    }
    // ntdll's calls, with odd addresses of the program's own: each kind of
    // question, about each kind of thing, and an answer with room and without.
    if (!only) {
        static const U16 ASK[] = {8, 10, 12, 25, 26, 32, 35, 76, 77, 81, 84, 86, 101, 102, 133, 144, 148, 155};
        H file = CreateFileW(L"C:\\system\\ntdll.dll", 0x80000000, 7, 0, 3, 0, 0), folder = CreateFileW(L"C:\\system", 0x80000000, 7, 0, 3, 0x02000000, 0), event = 0, token = 0;
        NtCreateEvent(&event, 0x1F0003, 0, 0, 0);
        U64 odd = (U64)room + 0x1001;
        raw(NT + OPEN_TOKEN, ~0ull, 0xF01FF, (U64)&token, 0);
        U64 things[] = {~0ull, ~1ull, (U64)file, (U64)folder, (U64)event, (U64)token};
        out("ntdll's calls\n");
        more = odd + 0x1000;
        for (int k = 0; k < (int)(sizeof ASK / 2); k++)
            for (int t = 0; t < 6; t++)
                for (U64 kind = 0; kind < 80; kind++) {
                    raw(NT + ASK[k], things[t], kind, odd, 0x800);
                    raw(NT + ASK[k], things[t], kind, odd, 4);
                    raw(NT + ASK[k], things[t], kind, 0, 0);
                    raw(NT + ASK[k], things[t], odd, odd + 0x100, 0x800), raw(NT + ASK[k], things[t], odd, odd + 0x100, kind);
                }
        // Those that are many in one, by the first argument.
        static const U16 MANY[] = {58, 60, 62, 87, 88, 89, 96, 99, 138};
        for (int k = 0; k < (int)(sizeof MANY / 2); k++)
            for (U64 op = 0; op < 80; op++) {
                raw(NT + MANY[k], op, odd, odd + 0x100, odd + 0x200);
                raw(NT + MANY[k], op, (U64)event, odd, 0x100);
                raw(NT + MANY[k], op, odd, 0x100, odd + 0x200);
            }
        // The rest: whatever each makes of odd addresses.
        for (U32 id = 0; id < CALLS; id++) {
            int no = 0;
            static const U16 NOT[] = {0, 2, 4, 6, 7, 23, 29, 44, 56, 105, 125, 128, 147, 149, 150};
            for (int i = 0; i < (int)(sizeof NOT / 2); i++) no |= NOT[i] == id;
            if (no) continue;
            raw(NT + id, odd, odd + 0x100, odd + 0x200, odd + 0x300);
            for (int t = 2; t < 6; t++) raw(NT + id, things[t], odd, odd + 0x100, 0x100);
            raw(NT + id, 1, odd, 0, odd + 0x100);
        }
        more = 0;
    }
end:
    out(failed ? "old1: FAIL\n" : "old1: pass\n");
    ExitProcess(failed);
    return 0;
}
