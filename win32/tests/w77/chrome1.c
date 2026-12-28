// What Google's build of Chrome asks for that Chromium's snapshots don't: its
// folder has dxil.dll, which its graphics process loads, and that wants the
// task allocator as an object, and two functions of the C runtime.
// dxcompiler.dll, beside it, joins BSTRs. And cmd.exe, to start anything, says
// that it sees to elevation itself.
// No C runtime of its own and no SDK, so it builds anywhere with clang (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef unsigned short U16;
typedef void *H;
#define IMP __declspec(dllimport)
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP U32 GetLastError(void);
IMP U16 *GetCommandLineW(void);
IMP U32 GetModuleFileNameW(H, U16 *, U32);
IMP int CreateProcessW(const U16 *, U16 *, void *, void *, int, U32, void *, const U16 *, void *, void *);
IMP U32 WaitForSingleObject(H, U32);
IMP int GetExitCodeProcess(H, U32 *);
IMP int CloseHandle(H);
IMP int InitializeProcThreadAttributeList(void *, U32, U32, U64 *);
IMP int UpdateProcThreadAttribute(void *, U32, U64, const void *, U64, void *, U64 *);
IMP int CoGetMalloc(U32, void *);
IMP void *CoTaskMemAlloc(U64);
IMP void CoTaskMemFree(void *);
IMP U16 *SysAllocStringLen(const U16 *, U32);
IMP void SysFreeString(U16 *);
IMP U32 SysStringLen(const U16 *);
IMP int VarBstrCat(const U16 *, const U16 *, U16 **);
IMP void _invoke_watson(const U16 *, const U16 *, const U16 *, U32, U64);
IMP int _wsopen_dispatch(const U16 *, int, int, int, int *, int);
IMP int _read(int, void *, U32);
IMP int _close(int);

typedef struct Malloc Malloc;
struct Malloc {
    struct {
        int (*query)(Malloc *, const void *, void *);
        U32 (*add_ref)(Malloc *);
        U32 (*release)(Malloc *);
        void *(*alloc)(Malloc *, U64);
        void *(*realloc)(Malloc *, void *, U64);
        void (*free)(Malloc *, void *);
        U64 (*size)(Malloc *, void *);
        int (*did_alloc)(Malloc *, void *);
        void (*minimize)(Malloc *);
    } *f;
};

static int failed;

static void out(const char *s) {
    U32 n = 0, done;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &done, 0);
}

static void check(const char *what, int ok) {
    out(ok ? "  ok    " : "  FAILED ");
    out(what);
    out("\n");
    failed += !ok;
}

static int same(const U16 *a, const U16 *b, U32 n) {
    for (U32 i = 0; i < n; i++)
        if (a[i] != b[i]) return 0;
    return 1;
}

static void allocator(void) {
    static const unsigned char imalloc[16] = {2, 0, 0, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46};
    static const unsigned char other[16] = {9, 0, 0, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46};
    Malloc *m = 0, *again = 0;
    check("CoGetMalloc(1) gives an allocator", CoGetMalloc(1, &m) == 0 && m);
    if (!m) return;
    check("it's an IMalloc", m->f->query(m, imalloc, &again) == 0 && again);
    again = m;
    check("and not a stream", m->f->query(m, other, &again) == (int)0x80004002 && !again);
    unsigned char *p = m->f->alloc(m, 100);
    check("it allocates", p && m->f->size(m, p) >= 100);
    if (!p) return;
    for (int i = 0; i < 100; i++) p[i] = i;
    p = m->f->realloc(m, p, 100000);
    int kept = p != 0;
    for (int i = 0; kept && i < 100; i++) kept = p[i] == i;
    check("made larger, it keeps what's in it", kept);
    check("resized to nothing, it's freed", !m->f->realloc(m, p, 0));
    // One allocator: what either way made, the other frees.
    CoTaskMemFree(m->f->alloc(m, 8));
    m->f->free(m, CoTaskMemAlloc(8));
    m->f->free(m, 0);
    m->f->minimize(m);
    m->f->add_ref(m);
    m->f->release(m);
    m->f->release(m);
    check("it's still there after its last Release", CoGetMalloc(1, &again) == 0 && again == m);
    check("CoGetMalloc of another kind is refused", CoGetMalloc(2, &again) == (int)0x80070057 && !again);
}

static void joined(void) {
    U16 *a = SysAllocStringLen(L"one\0two", 7), *b = SysAllocStringLen(L"three", 5), *c = 0;
    check("two BSTRs are joined, zeros in them too", VarBstrCat(a, b, &c) == 0 && SysStringLen(c) == 12 && same(c, L"one\0twothree", 13));
    SysFreeString(c);
    check("one of them may be null", VarBstrCat(0, b, &c) == 0 && SysStringLen(c) == 5 && same(c, L"three", 6));
    SysFreeString(c);
    check("or both", VarBstrCat(0, 0, &c) == 0 && c && SysStringLen(c) == 0 && !c[0]);
    SysFreeString(c);
    SysFreeString(a);
    SysFreeString(b);
}

static void opened(const U16 *self) {
    int fd = 7;
    char mz[2] = {0, 0};
    // _O_BINARY, _SH_DENYNO, _S_IREAD
    check("_wsopen_dispatch opens a file", _wsopen_dispatch(self, 0x8000, 0x40, 0x100, &fd, 1) == 0 && fd >= 0);
    check("which is read", _read(fd, mz, 2) == 2 && mz[0] == 'M' && mz[1] == 'Z');
    _close(fd);
    fd = 7;
    check("one that isn't there is ENOENT, and no file", _wsopen_dispatch(L"C:\\there\\is\\none", 0x8000, 0x40, 0x100, &fd, 0) == 2 && fd == -1);
    fd = 7;
    check("a mode there isn't is EINVAL when it's to be checked", _wsopen_dispatch(self, 0x8000, 0x40, 0x7, &fd, 1) == 22 && fd == -1);
    check("and isn't looked at when not", _wsopen_dispatch(self, 0x8000, 0x40, 0x7, &fd, 0) == 0 && fd >= 0);
    _close(fd);
}

/// This program again, with `args`: its exit code. `attributes` may be null.
static U32 child(const U16 *self, const U16 *args, void *attributes) {
    U16 line[600];
    U64 startup[14] = {0}, process[3] = {0};
    U32 n = 0, code = 0xEEEE;
    line[n++] = '"';
    for (; *self; self++) line[n++] = *self;
    line[n++] = '"';
    line[n++] = ' ';
    for (; *args; args++) line[n++] = *args;
    line[n] = 0;
    *(U32 *)startup = attributes ? 112 : 104;
    startup[13] = (U64)attributes;
    // EXTENDED_STARTUPINFO_PRESENT
    if (!CreateProcessW(0, line, 0, 0, 0, attributes ? 0x80000 : 0, 0, 0, startup, process)) return GetLastError() | 0x10000;
    if (WaitForSingleObject((H)process[0], 60000) == 0) GetExitCodeProcess((H)process[0], &code);
    CloseHandle((H)process[0]);
    CloseHandle((H)process[1]);
    return code;
}

static void elevation(const U16 *self) {
    const U64 EXTENDED_FLAGS = 0x60001;
    U64 list[32], size = sizeof list;
    U32 flags = 1; // EXTENDED_PROCESS_CREATION_FLAG_ELEVATION_HANDLED
    check("a list of attributes", InitializeProcThreadAttributeList(list, 1, 0, &size));
    check("a flag that asks for something not kept here is refused", (flags = 2, !UpdateProcThreadAttribute(list, 0, EXTENDED_FLAGS, &flags, 4, 0, 0)));
    check("with the other one too", (flags = 5, !UpdateProcThreadAttribute(list, 0, EXTENDED_FLAGS, &flags, 4, 0, 0)));
    check("\"I see to elevation\" is taken", (flags = 1, UpdateProcThreadAttribute(list, 0, EXTENDED_FLAGS, &flags, 4, 0, 0)));
    check("and a program starts with it", child(self, L"seven", list) == 7);
}

static int ends_with(const U16 *s, const U16 *end) {
    U32 n = 0, m = 0;
    while (s[n]) n++;
    while (end[m]) m++;
    return n >= m && same(s + n - m, end, m);
}

void start(void) {
    U16 self[260];
    const U16 *line = GetCommandLineW();
    if (ends_with(line, L" seven")) ExitProcess(7);
    if (ends_with(line, L" watson")) {
        _invoke_watson(0, 0, 0, 0, 0);
        ExitProcess(8); // it doesn't come back
    }
    GetModuleFileNameW(0, self, 260);
    allocator();
    joined();
    opened(self);
    check("_invoke_watson ends the program, and says how", child(self, L"watson", 0) == 0xC0000409);
    elevation(self);
    out(failed ? "chrome1: FAILED\n" : "chrome1: all passed\n");
    ExitProcess(failed != 0);
}
