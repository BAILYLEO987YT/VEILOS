// The last functions the kernel used to stand in for: temporary file names,
// pools of threads and a file's I/O called back on them, names of keys, where
// the pointer is kept, windows that want touch, minimizing one. And names
// that aren't Windows' own: nothing by them.
// No C runtime and no SDK (build.sh).
typedef unsigned long long U64;
typedef long long I64;
typedef unsigned int U32;
typedef unsigned short W;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)
#define BAD ((H)-1)
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP int ReadFile(H, void *, U32, U32 *, void *);
IMP H CreateFileW(const W *, U32, U32, void *, U32, U32, H);
IMP int CloseHandle(H);
IMP int DeleteFileW(const W *);
IMP U32 GetFileAttributesW(const W *);
IMP U32 GetLastError(void);
IMP void SetLastError(U32);
IMP void ExitProcess(U32);
IMP void Sleep(U32);
IMP H GetModuleHandleW(const W *);
IMP void *GetProcAddress(H, const char *);
IMP U32 GetTempFileNameW(const W *, const W *, U32, W *);
IMP U32 GetTempFileNameA(const char *, const char *, U32, char *);
IMP H CreateThreadpool(void *);
IMP void CloseThreadpool(H);
IMP void SetThreadpoolThreadMaximum(H, U32);
IMP int SetThreadpoolThreadMinimum(H, U32);
IMP H CreateThreadpoolWork(void *, void *, void *);
IMP void SubmitThreadpoolWork(H);
IMP void WaitForThreadpoolWorkCallbacks(H, int);
IMP void CloseThreadpoolWork(H);
IMP int TrySubmitThreadpoolCallback(void *, void *, void *);
IMP H CreateThreadpoolIo(H, void *, void *, void *);
IMP void StartThreadpoolIo(H);
IMP void CancelThreadpoolIo(H);
IMP void WaitForThreadpoolIoCallbacks(H, int);
IMP void CloseThreadpoolIo(H);
IMP int DebugBreakProcess(H);
IMP int GetKeyNameTextW(int, W *, int);
IMP int GetKeyNameTextA(int, char *, int);
IMP H CreateWindowExW(U32, const W *, const W *, U32, int, int, int, int, H, H, H, void *);
IMP int DestroyWindow(H);
IMP int SetForegroundWindow(H);
IMP H GetForegroundWindow(void);
IMP int PeekMessageW(void *, H, U32, U32, U32);
IMP I64 DispatchMessageW(const void *);
IMP int IsIconic(H);
IMP int IsWindow(H);
IMP int CloseWindow(H);
IMP int OpenIcon(H);
IMP int ClipCursor(const int *);
IMP int GetClipCursor(int *);
IMP void *VirtualAlloc(void *, U64, U32, U32);
IMP int VirtualProtect(void *, U64, U32, U32 *);
IMP int GetSystemMetrics(int);
IMP int RegisterTouchWindow(H, U32);
IMP int UnregisterTouchWindow(H);
IMP int IsTouchWindow(H, U32 *);
IMP H GetDesktopWindow(void);

static int failed;
void *memset(void *d, int c, U64 n) { U8 *p = d; while (n--) *p++ = c; return d; }
void *memcpy(void *d, const void *s, U64 n) { U8 *p = d; const U8 *q = s; while (n--) *p++ = *q++; return d; }
static void out(const char *s) { U32 n = 0, w; while (s[n]) n++; WriteFile(GetStdHandle((U32)-11), s, n, &w, 0); }
static void hex(U64 v) { char b[17]; int i = 16; b[16] = 0; do { b[--i] = "0123456789abcdef"[v & 15]; v >>= 4; } while (v); out(b + i); }
static void check_(const char *what, int ok, U64 got) {
    if (ok) return;
    failed++; out("FAIL "); out(what); out(" (got 0x"); hex(got); out(")\n");
}
#define check(what, ok, got) do { int ok_ = !!(ok); check_(what, ok_, (U64)(got)); } while (0)
static int same(const W *a, const W *b) { while (*a && *a == *b) a++, b++; return *a == *b; }
static void pump(void) { U64 m[6]; while (PeekMessageW(m, 0, 0, 0, 1)) DispatchMessageW(m); }

static void files(void) {
    static W a[260], b[260]; char c[260]; W none[260]; U32 n, m;
    n = GetTempFileNameW(L"C:\\tmp", L"left1", 0, a);
    check("a temporary file", n && n <= 0xFFFF && GetFileAttributesW(a) != ~0u, GetLastError());
    check("... of three letters", a[7] == 'l' && a[8] == 'e' && a[9] == 'f' && a[10] != 't', a[10]);
    U32 put; H h = CreateFileW(a, 0x40000000, 0, 0, 3, 0, 0);
    WriteFile(h, "kept", 4, &put, 0); CloseHandle(h);
    m = GetTempFileNameW(L"C:\\tmp\\", L"lef", 0, b);
    check("another", m && m != n && !same(a, b), m);
    // The next one is n + 1: with the first in the way it's passed over.
    char kept[5] = {0}; U32 got = 0;
    for (int i = 0; i < 20; i++) { if ((m = GetTempFileNameA("C:\\tmp", "lef", 0, c))) { W w[260]; int k = 0; do w[k] = c[k]; while (c[k++]); DeleteFileW(w); } else check("many", 0, GetLastError()); }
    h = CreateFileW(a, 0x80000000, 7, 0, 3, 0, 0); ReadFile(h, kept, 4, &got, 0); CloseHandle(h);
    check("what's there is left", got == 4 && kept[0] == 'k' && kept[3] == 't', got);
    check("with a number", GetTempFileNameW(L"C:\\tmp", L"x", 0x1ABCD, none) == 0xABCD && same(none, L"C:\\tmp\\xABCD.tmp"), none[8]);
    check("... it's not made", GetFileAttributesW(none) == ~0u, 0);
    check("no such folder", !GetTempFileNameW(L"C:\\tmp\\left1-none", L"x", 0, none) && GetLastError() == 267, GetLastError());
    DeleteFileW(a); DeleteFileW(b);
}

static volatile long inside, most, ran;
static long add(volatile long *p, long n) { return __atomic_add_fetch(p, n, __ATOMIC_SEQ_CST); }
static void work(void *i, void *context, void *w) {
    long now = add(&inside, 1);
    for (long m = most; now > m && !__atomic_compare_exchange_n(&most, &m, now, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);) ;
    Sleep(30);
    add(&inside, -1); add(&ran, 1);
}
static void simple(void *i, void *context) { work(i, context, 0); }
static void pools(void) {
    H all[8], pool = CreateThreadpool(0);
    U64 env[9] = {3, (U64)pool};
    check("a pool", pool != 0, GetLastError());
    check("not with an argument", !CreateThreadpool(&pool), 0);
    SetThreadpoolThreadMaximum(pool, 2);
    check("threads ready", SetThreadpoolThreadMinimum(pool, 1), 0);
    for (int i = 0; i < 8; i++) { all[i] = CreateThreadpoolWork(work, 0, env); SubmitThreadpoolWork(all[i]); SubmitThreadpoolWork(all[i]); }
    check("one more", TrySubmitThreadpoolCallback(simple, 0, env), GetLastError());
    CloseThreadpool(pool);
    for (int i = 0; i < 8; i++) { WaitForThreadpoolWorkCallbacks(all[i], 0); CloseThreadpoolWork(all[i]); }
    for (int i = 0; i < 100 && ran < 17; i++) Sleep(10);
    check("all of it ran", ran == 17, ran);
    check("two at once, and no more", most == 2, most);
}

typedef struct { U64 status, bytes, offset, event; } Overlapped;
static volatile long called, wrong; static volatile U64 bytes_, last_error; static Overlapped ov[16];
static H the_io;
static void done(void *instance, void *context, void *o, U32 result, U64 bytes, H io) {
    if (context != &called || io != the_io || (Overlapped *)o < ov || (Overlapped *)o >= ov + 16) add(&wrong, 1);
    if (result) last_error = result;
    bytes_ += bytes; add(&called, 1);
}
static void io(void) {
    static U8 into[16][4096];
    H f = CreateFileW(L"C:\\system\\kernel32.dll", 0x80000000, 7, 0, 3, 0x40000000, 0);
    the_io = CreateThreadpoolIo(f, done, (void *)&called, 0);
    check("a file's I/O", the_io != 0, GetLastError());
    check("not a second time", !CreateThreadpoolIo(f, done, 0, 0), 0);
    for (int i = 0; i < 16; i++) {
        ov[i].offset = i == 15 ? 0x40000000 : i * 4096; // (The last: past its end.)
        StartThreadpoolIo(the_io);
        if (!ReadFile(f, into[i], 4096, 0, &ov[i]) && GetLastError() != 997) CancelThreadpoolIo(the_io), last_error = GetLastError(), add(&called, 1);
    }
    WaitForThreadpoolIoCallbacks(the_io, 0);
    check("each is called back", called == 16, called);
    check("... with what it was", !wrong && bytes_ == 15 * 4096 && into[0][0] == 'M' && into[0][1] == 'Z', bytes_);
    check("... the end of the file too", last_error == 38, last_error);
    StartThreadpoolIo(the_io); CancelThreadpoolIo(the_io);
    WaitForThreadpoolIoCallbacks(the_io, 0);
    WaitForThreadpoolIoCallbacks(the_io, 1);
    check("cancelled: nothing", called == 16, called);
    CloseHandle(f);
    CloseThreadpoolIo(the_io);
    check("not a file", !CreateThreadpoolIo((H)0x7777, done, 0, 0) && GetLastError() == 6, GetLastError());
    check("DebugBreakProcess says it can't", !DebugBreakProcess(BAD) && GetLastError() == 50, GetLastError());
}

static void keys(void) {
    static const struct { int lparam; const W *name; } KEYS[] = {
        {0x1C << 16, L"Enter"}, {0x1C << 16 | 1 << 24, L"Num Enter"}, {0x36 << 16, L"Right Shift"}, {0x36 << 16 | 1 << 25, L"Shift"},
        {0x1D << 16 | 1 << 24, L"Right Ctrl"}, {0x1D << 16 | 3 << 24, L"Ctrl"}, {0x3B << 16, L"F1"}, {0x4B << 16 | 1 << 24, L"Left"}, {0x4B << 16, L"Num 4"},
        {0x1E << 16, L"A"}, {0x02 << 16, L"1"}};
    W w[40]; char a[8];
    for (int i = 0; i < 11; i++) {
        int n = GetKeyNameTextW(KEYS[i].lparam, w, 40), k = 0;
        while (KEYS[i].name[k]) k++;
        check("a key's name", n == k && same(w, KEYS[i].name), i);
    }
    check("cut short", GetKeyNameTextA(0x39 << 16, a, 4) == 3 && a[0] == 'S' && a[2] == 'a' && !a[3], a[3]);
    check("no such key", !GetKeyNameTextW(0x7F << 16 | 1 << 24, w, 40), 0);
}

static void windows(void) {
    int r[4], in[4] = {120, 130, 220, 240}; U32 flags = 7;
    H w = CreateWindowExW(0, L"STATIC", L"left1", 0x10CF0000, 100, 100, 300, 200, 0, 0, 0, 0);
    SetForegroundWindow(w);
    for (int i = 0; i < 50 && GetForegroundWindow() != w; i++) { pump(); Sleep(20); }
    check("the pointer goes anywhere", GetClipCursor(r) && !r[0] && !r[1] && r[2] == GetSystemMetrics(78) && r[3] == GetSystemMetrics(79), r[2]);
    check("keep it in", ClipCursor(in) && GetClipCursor(r) && r[0] == 120 && r[1] == 130 && r[2] == 220 && r[3] == 240, r[0]);
    check("let it go", ClipCursor(0) && GetClipCursor(r) && !r[0] && r[2] == GetSystemMetrics(78), r[0]);
    // Its answer goes where the program may write, or nowhere: two pages, of
    // which the second may only be read.
    U8 *pages = VirtualAlloc(0, 0x2000, 0x3000, 4); U32 was;
    int *whole = (int *)(pages + 0x1000), *half = (int *)(pages + 0xFF8);
    for (int i = 0; i < 4; i++) whole[i] = half[i] = 77;
    VirtualProtect(whole, 0x1000, 2, &was);
    SetLastError(0);
    check("not to what's read-only", !GetClipCursor(whole) && GetLastError() == 998, GetLastError());
    check("... nor half of it", !GetClipCursor(half) && GetLastError() == 998, GetLastError());
    int kept = 1;
    for (int i = 0; i < 4; i++) kept &= whole[i] == 77 && half[i] == 77;
    check("... which is as it was", kept, whole[0]);
    VirtualProtect(whole, 0x1000, 4, &was);
    check("... and to it once it's writable", GetClipCursor(whole) && whole[2] == GetSystemMetrics(78), whole[2]);
    check("touch: not asked for", !IsTouchWindow(w, &flags) && !flags, flags);
    check("... asked for", RegisterTouchWindow(w, 2) && IsTouchWindow(w, &flags) && flags == 2, flags);
    check("... not so", !RegisterTouchWindow(w, 8) && GetLastError() == 87, GetLastError());
    check("... no more", UnregisterTouchWindow(w) && !IsTouchWindow(w, 0), 0);
    check("... for no window", !RegisterTouchWindow((H)0x123456, 0) && GetLastError() == 1400, GetLastError());
    check("CloseWindow minimizes", CloseWindow(w) && IsWindow(w) && IsIconic(w), IsIconic(w));
    check("OpenIcon brings it back", OpenIcon(w) && !IsIconic(w), IsIconic(w));
    check("... or no window", !OpenIcon((H)0x123456) && !CloseWindow((H)0x123456) && GetLastError() == 1400, GetLastError());
    DestroyWindow(w);
}

void start(void) {
    files(); out("files: done\n");
    pools(); out("pools: done\n");
    io(); out("I/O: done\n");
    keys(); out("keys: done\n");
    windows(); out("windows: done\n");
    // Neither do Windows' own DLLs have these.
    static const struct { const W *dll; const char *name; } NOT[] = {
        {L"gdi32.dll", "GetDC"}, {L"gdi32.dll", "ReleaseDC"}, {L"gdi32.dll", "FillRect"}, {L"gdi32.dll", "DrawTextW"}, {L"gdi32.dll", "DrawTextA"},
        {L"gdi32.dll", "GetSystemMetrics"}, {L"user32.dll", "GetMenuString"}, {L"kernel32.dll", "InitializeThreadpoolEnvironment"},
        {L"kernel32.dll", "SetThreadpoolCallbackPool"}, {L"kernel32.dll", "GetMappedFileNameW"}};
    for (int i = 0; i < 10; i++) check("a name that isn't there", !GetProcAddress(GetModuleHandleW(NOT[i].dll), NOT[i].name), i);
    out(failed ? "left1: FAILED\n" : "left1: all passed\n");
    ExitProcess(failed != 0);
}
