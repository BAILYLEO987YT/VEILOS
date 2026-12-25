// Memory a program may only read, given to system calls to write their
// answers to: the code of ntdll.dll, whose pages every program shares, at a
// function no one calls (NtAlpcConnectPort). Windows answers STATUS_ACCESS_VIOLATION and leaves it as
// it is. Here it must stay so for this program, and for the next one (itself
// again, "only1 child", which compares its ntdll with the file).
// Not a test on Windows: system calls go by VEILOS's numbers (win32/nt_abi).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef int I32;
typedef unsigned short W;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)
#define NULL ((void *)0)
typedef struct { U32 size; W *a, *b, *c; U32 n[8]; W show, r; U8 *r2; H in, out, err; } Startup;
typedef struct { H process, thread; U32 pid, tid; } Made;
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP int ReadFile(H, void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP H GetModuleHandleW(const W *);
IMP const W *GetCommandLineW(void);
IMP int WriteConsoleW(H, const W *, U32, U32 *, void *);
IMP int SetConsoleTitleW(const W *);
IMP void *GetProcAddress(H, const char *);
IMP U32 SetFilePointer(H, I32, I32 *, U32);
IMP H CreateFileW(const W *, U32, U32, void *, U32, U32, H);
IMP int CreateProcessW(const W *, W *, void *, void *, int, U32, void *, const W *, Startup *, Made *);
IMP U32 WaitForSingleObject(H, U32);
IMP int GetExitCodeProcess(H, U32 *);
IMP void *VirtualAlloc(void *, U64, U32, U32);
IMP int VirtualProtect(void *, U64, U32, U32 *);
IMP H CreateThread(void *, U64, U32 (*)(void *), void *, U32, U32 *);
IMP U32 GetTickCount(void);

#define NT 0x02000000
#define VIOLATION 0xC0000005

static int wrong;
static void out(const char *s) { U32 n = 0, w; while (s[n]) n++; WriteFile(GetStdHandle((U32)-11), s, n, &w, 0); }
static void number(const char *what, U64 v) {
    char b[96], *p = b;
    while (*what) *p++ = *what++;
    *p++ = ' ';
    for (int i = 28; i >= 0; i -= 4) *p++ = "0123456789abcdef"[v >> i & 15];
    *p++ = '\n', *p = 0;
    out(b);
}
static U64 seventh; // and the tenth is 4, NtMapViewOfSection's PAGE_READWRITE
static U64 raw(U64 id, U64 a, U64 b, U64 c, U64 d, U64 e, U64 f) {
    register U64 r10 __asm__("r10") = a;
    register U64 r8 __asm__("r8") = c;
    register U64 r9 __asm__("r9") = d;
    U64 r = id;
    __asm__ volatile("sub $0x80, %%rsp\n mov %[e], 0x28(%%rsp)\n mov %[f], 0x30(%%rsp)\n mov %[g], 0x38(%%rsp)\n movq $0, 0x40(%%rsp)\n movq $0, 0x48(%%rsp)\n movq $4, 0x50(%%rsp)\n syscall\n add $0x80, %%rsp"
                     : "+a"(r), "+r"(r10), "+r"(r8), "+r"(r9), "+d"(b) : [e] "r"(e), [f] "r"(f), [g] "r"(seventh) : "rcx", "r11", "memory", "cc");
    return r;
}
static U8 file[64], head[0x400];

// A call that reads a block and answers in it, given `page` (read-only) for it.
static U64 answered_in(int k, U8 *page, U64 h) {
    U64 self = ~0ull;
    switch (k) {
    case 0: return raw(NT + 62, 10, (U64)page, 1, 0, (U64)&(U64){0}, 0); // VEIL_SOCKET's poll
    case 1: { // NtMapViewOfSection
        seventh = (U64)page + 8;
        U64 r = raw(NT + 67, h, self, (U64)page, 0, 0, 0);
        seventh = 0;
        return r;
    }
    case 2: return raw(NT + 87, 6, h, (U64)&(struct { I32 x, y, w, h; void *to; long long stride; U32 which, mask; I32 inside[4]; }){0, 0, 16, 16, page, 64, 1, 0, {0, 0, 16, 16}}, 0, 0, 0);
    case 3: return raw(NT + 5, self, (U64)page, 0, (U64)page + 8, 0x3000, 4);       // NtAllocateVirtualMemory
    case 4: return raw(NT + 6, self, (U64)page, (U64)page + 8, 0x8000, 0, 0);       // NtFreeVirtualMemory
    default: return raw(NT + 7, self, (U64)page, (U64)page + 8, 2, (U64)&(U64){0}, 0); // NtProtectVirtualMemory
    }
}

// "only1 race": one thread keeps making the pages read-only and writable
// again while the other reads a file into them. Each read answers, with an
// error or not, and the file isn't left locked (start looks).
static volatile int over;
static U32 flip(void *page) {
    U32 was;
    while (!over) VirtualProtect(page, 0x10000, 2, &was), VirtualProtect(page, 0x10000, 4, &was);
    return 0;
}
static void race(void) {
    U8 *page = VirtualAlloc(0, 0x10000, 0x3000, 4);
    H f = CreateFileW(L"C:\\system\\kernel32.dll", 0x80000000, 7, 0, 3, 0, 0);
    U32 n, read = 0, refused = 0, begun = GetTickCount();
    CreateThread(0, 0, flip, page, 0, 0);
    while (GetTickCount() - begun < 5000) {
        SetFilePointer(f, 0, 0, 0);
        if (ReadFile(f, page, 0x10000, &n, 0)) read++;
        else refused++;
    }
    over = 1;
    number("race: read", read), number("race: refused", refused);
    ExitProcess(read && refused ? 0 : 1);
}
static U32 run(W *line) {
    Startup s = {sizeof s};
    Made made;
    U32 code = 99;
    if (CreateProcessW(L"C:\\tests\\only1.exe", line, 0, 0, 0, 0, 0, 0, &s, &made)) WaitForSingleObject(made.process, 60000), GetExitCodeProcess(made.process, &code);
    return code;
}

void start(void) {
    U8 *base = (U8 *)GetModuleHandleW(L"ntdll.dll");
    volatile U8 *at = GetProcAddress(base, "NtAlpcConnectPort");
    const W *line = GetCommandLineW();
    int child = 0;
    for (int i = 0; line[i]; i++) child |= line[i] == ' ' && line[i + 1] == 'c' && line[i + 2] == 'h';
    for (int i = 0; line[i]; i++)
        if (line[i] == ' ' && line[i + 1] == 'r') race();
    H f = CreateFileW(L"C:\\system\\ntdll.dll", 0x80000000, 7, 0, 3, 0, 0);
    U32 n;
    // Where in the file it is, by the section it's in.
    ReadFile(f, head, sizeof head, &n, 0);
    U8 *pe = head + *(U32 *)(head + 0x3C), *section = pe + 24 + *(W *)(pe + 20);
    U32 rva = (U32)((U8 *)at - base), offset = 0;
    for (int i = 0; i < *(W *)(pe + 6); i++, section += 40)
        if (rva - *(U32 *)(section + 12) < *(U32 *)(section + 16)) offset = rva - *(U32 *)(section + 12) + *(U32 *)(section + 20);
    SetFilePointer(f, (I32)offset, 0, 0);
    if (!offset || !ReadFile(f, file, sizeof file, &n, 0) || n != sizeof file) out("only1: no file\n"), ExitProcess(99);
    if (child) {
        for (int i = 0; i < 64; i++) wrong += at[i] != file[i];
        ExitProcess(wrong);
    }
    for (int i = 0; i < 64; i++)
        if (at[i] != file[i]) out("wrong: it's changed already\n"), ExitProcess(98);
    U64 to = (U64)at, self = ~0ull;
    f = CreateFileW(L"C:\\system\\kernel32.dll", 0x80000000, 7, 0, 3, 0, 0);
    static U64 room[64];
    static const char *what[] = {"CreateEvent's handle", "QueryObject's answer", "QueryObject's length", "QueryInformationProcess's answer",
                                 "QueryVirtualMemory's answer", "QueryInformationFile's status", "QueryInformationFile's answer", "GetProcAddress's answer",
                                 "OpenProcessToken's handle", "ReadFile's buffer", "ReadFile's status", "CreateSection's handle"};
    for (int k = 0; k < 12; k++) {
        U64 r = 0;
        switch (k) {
        case 0: r = raw(NT + 16, to, 0x1F0003, 0, 0, 0, 0); break;
        case 1: r = raw(NT + 35, (U64)f, 0, to, 56, (U64)room, 0); break;
        case 2: r = raw(NT + 35, (U64)f, 0, (U64)room, 56, to, 0); break;
        case 3: r = raw(NT + 25, self, 0, to, 48, 0, 0); break;
        case 4: r = raw(NT + 8, self, (U64)base, 0, to, 48, 0); break;
        case 5: r = raw(NT + 10, (U64)f, to, (U64)room, 24, 5, 0); break;
        case 6: r = raw(NT + 10, (U64)f, (U64)room, to, 24, 5, 0); break;
        case 7: r = raw(NT + 22, (U64)base, (U64) "NtClose", to, 0, 0, 0); break;
        case 8: r = raw(NT + 111, self, 8, to, 0, 0, 0); break;
        case 9: r = ReadFile(f, (void *)to, 16, &n, 0) ? 0 : VIOLATION; break;
        case 10: r = raw(NT + 3, (U64)f, 0, 0, 0, to, (U64)room); break;
        case 11: r = raw(NT + 66, to, 0xF001F, 0, (U64)&(U64){0x1000}, 4, 0x8000000); break;
        }
        int same = 1;
        for (int i = 0; i < 64; i++) same &= at[i] == file[i];
        out(what[k]), number(same ? ": left alone," : ": WRITTEN,", (U32)r);
        wrong += !same || (int)r >= 0;
        for (int i = 0; i < 64; i++) file[i] = at[i];
    }
    // To read from, it's as good as any.
    if (!WriteConsoleW(GetStdHandle((U32)-11), L"read-only text\r\n", 16, &n, 0) || n != 16) out("wrong: read-only text isn't written\n"), wrong++;
    if (!SetConsoleTitleW(L"only1")) out("wrong: a read-only title isn't set\n"), wrong++;
    // Calls that read a block of the program's and answer in it: a page of its own.
    static const char *both[] = {"poll's list", "MapViewOfSection's base", "3D depth's pixels", "AllocateVirtualMemory's base", "FreeVirtualMemory's base", "ProtectVirtualMemory's base"};
    U64 socket = 0, view = 0, target = 0;
    raw(NT + 62, 0, 2, (U64)&socket, 0, 0, 0);
    raw(NT + 66, (U64)&view, 0xF001F, 0, (U64)&(U64){0x1000}, 4, 0x8000000);
    raw(NT + 87, 0, 16, 16, (U64)&target, 0, 0);
    if (!socket || !view || !target) out("wrong: nothing to ask about\n"), wrong++;
    for (int k = 0; k < 6; k++) {
        U64 *page = VirtualAlloc(0, 0x1000, 0x3000, 4), spare = (U64)VirtualAlloc(0, 0x1000, 0x3000, 4);
        U32 was;
        if (k == 0) page[0] = socket, page[1] = 2;
        if (k > 2) page[0] = k > 3 ? spare : 0, page[1] = 0x1000;
        U64 first = page[0], second = page[1];
        U64 r = answered_in(k, (U8 *)page, k == 1 ? view : target);
        if ((I32)r < 0) out("wrong: refused a page to write to: "), number(both[k], (U32)r), wrong++;
        page[0] = first, page[1] = second;
        if (k == 4) page[0] = spare = (U64)VirtualAlloc(0, 0x1000, 0x3000, 4), first = spare;
        VirtualProtect(page, 0x1000, 2, &was);
        r = answered_in(k, (U8 *)page, k == 1 ? view : target);
        int same = page[0] == first && page[1] == second;
        out(both[k]), number(same ? ": left alone," : ": WRITTEN,", (U32)r);
        wrong += !same || (I32)r >= 0;
    }
    static W again[] = L"only1 child", racing[] = L"only1 race";
    U32 code = run(racing);
    if (code) number("wrong: the race ended with", code), wrong++;
    // The file it was reading isn't left locked.
    U32 begun = GetTickCount();
    SetFilePointer(f, 0, 0, 0);
    if (!ReadFile(f, head, sizeof head, &n, 0) || GetTickCount() - begun > 5000) out("wrong: the file can't be read any more\n"), wrong++;
    code = run(again);
    if (code) number("wrong: another program's ntdll was changed, bytes", code), wrong++;
    out(wrong ? "only1: FAIL\n" : "only1: ok\n");
    ExitProcess(wrong);
}
