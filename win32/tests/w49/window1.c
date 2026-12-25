// Windows as browsers use them (BROWSER_DESIGN.md, B4): frames they draw
// themselves, shaped and see-through windows and what takes the mouse in
// them, minimizing, maximizing and back, the pointer, raw input, and what a
// key types. window1: every check.
typedef unsigned long long U64;
typedef long long I64;
typedef unsigned int U32;
typedef int I32;
typedef unsigned short W;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)

typedef struct { I32 x, y; } Point;
typedef struct { I32 l, t, r, b; } Rect;
typedef struct { H hwnd; U32 message; U64 wp; I64 lp; U32 time; Point pt; U32 priv; } Msg;
typedef I64 (*Proc)(H, U32, U64, I64);
typedef struct { U32 size, style; Proc proc; I32 cls, wnd; H inst, icon, cursor, brush; const W *menu, *name; H small; } Class;
typedef struct { U32 length, flags, show; Point min, max; Rect normal; } Placement;
typedef struct { W page, usage; U32 flags; H target; } RawDevice;

IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP U32 GetLastError(void);
IMP void SetLastError(U32);
IMP H GetModuleHandleW(const W *);
IMP U32 GetTickCount(void);
IMP void Sleep(U32);

IMP W RegisterClassExW(const Class *);
IMP H CreateWindowExW(U32, const W *, const W *, U32, int, int, int, int, H, H, H, void *);
IMP int DestroyWindow(H);
IMP I64 DefWindowProcW(H, U32, U64, I64);
IMP int PeekMessageW(Msg *, H, U32, U32, U32);
IMP I64 DispatchMessageW(const Msg *);
IMP I64 SendMessageW(H, U32, U64, I64);
IMP int PostMessageW(H, U32, U64, I64);
IMP int ShowWindow(H, int);
IMP int IsZoomed(H);
IMP int IsIconic(H);
IMP int GetWindowRect(H, Rect *);
IMP int GetClientRect(H, Rect *);
IMP int GetWindowPlacement(H, Placement *);
IMP int SetForegroundWindow(H);
IMP int SetWindowRgn(H, H, int);
IMP int SetLayeredWindowAttributes(H, U32, U8, U32);
IMP int UpdateLayeredWindow(H, H, Point *, Point *, H, Point *, U32, U32 *, U32);
IMP H WindowFromPoint(Point);
IMP H ChildWindowFromPointEx(H, Point, U32);
IMP int PtInRect(const Rect *, Point);
IMP H LoadCursorW(H, const W *);
IMP H SetCursor(H);
IMP H GetCursor(void);
IMP int SetCursorPos(int, int);
IMP int GetCursorPos(Point *);
IMP int ClipCursor(const Rect *);
IMP int ToUnicodeEx(U32, U32, const U8 *, W *, int, U32, H);
IMP int RegisterRawInputDevices(const RawDevice *, U32, U32);
IMP U32 GetRegisteredRawInputDevices(RawDevice *, U32 *, U32);
IMP U32 GetRawInputDeviceList(void *, U32 *, U32);
IMP U32 GetRawInputDeviceInfoW(H, U32, void *, U32 *);
IMP U32 GetRawInputData(H, U32, void *, U32 *, U32);
IMP int DwmExtendFrameIntoClientArea(H, const I32 *);
IMP U64 SHAppBarMessage(U32, void *);

IMP H CreateDIBSection(H, const void *, U32, void **, H, U32);
IMP H CreateCompatibleDC(H);
IMP H SelectObject(H, H);
IMP int DeleteObject(H);
IMP int DeleteDC(H);
IMP int BitBlt(H, int, int, int, int, H, int, int, U32);
IMP H CreateRectRgn(int, int, int, int);

static int failed;
void *memset(void *d, int c, U64 n) { U8 *p = d; while (n--) *p++ = c; return d; }

static void out(const char *s) {
    U32 n = 0, w;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &w, 0);
}
static void check(const char *what, int ok, U64 got) {
    char b[160], *p = b;
    if (ok) return;
    failed++;
    for (const char *s = "FAIL "; *s;) *p++ = *s++;
    while (*what) *p++ = *what++;
    for (const char *s = ": got 0x"; *s;) *p++ = *s++;
    for (int i = 60; i >= 0; i -= 4) if (got >> i || !i) *p++ = "0123456789abcdef"[got >> i & 15];
    *p++ = '\n';
    *p = 0;
    out(b);
}
static U64 pack(Rect r) { return (U64)(r.l & 0xFFFF) << 48 | (U64)(r.t & 0xFFFF) << 32 | (U64)(r.r & 0xFFFF) << 16 | (r.b & 0xFFFF); }
static int same(Rect a, Rect b) { return a.l == b.l && a.t == b.t && a.r == b.r && a.b == b.b; }

// -----| the windows |-----

static int bare;        // The window's client area takes in its frame.
static int hit;         // What WM_NCHITTEST says, unless 0.
static U32 size_kind, sizes, commands, last_command, cursors;
static I64 size_at;

static I64 proc(H w, U32 m, U64 wp, I64 lp) {
    switch (m) {
    case 0x0083: if (bare && wp) return 0; break;
    case 0x0084: if (hit) return hit; break;
    case 0x0005: size_kind = (U32)wp; size_at = lp; sizes++; break;
    case 0x0020: cursors++; break;
    case 0x0112: commands++; last_command = wp & 0xFFF0; break;
    }
    return DefWindowProcW(w, m, wp, lp);
}
static void pump(U32 ms) {
    U32 until = GetTickCount() + ms;
    Msg m;
    do {
        while (PeekMessageW(&m, 0, 0, 0, 1)) DispatchMessageW(&m);
        Sleep(10);
    } while ((I32)(GetTickCount() - until) < 0);
}
static H make(U32 ex, U32 style, int x, int y, int w, int h) {
    return CreateWindowExW(ex, L"window1", L"window1", style, x, y, w, h, 0, 0, GetModuleHandleW(0), 0);
}
static Rect at(H w) { Rect r = {0}; GetWindowRect(w, &r); return r; }
static H below(int x, int y) { Point p = {x, y}; return WindowFromPoint(p); }

#define OVERLAPPED 0x00CF0000u
#define POPUP 0x80000000u
#define VISIBLE 0x10000000u
#define CHILD 0x40000000u
#define LAYERED 0x80000u
#define THROUGH 0x20u
#define TOPMOST 8u

// Minimize, maximize and back, for a window with the desktop's frame and for
// one with its own.
static void states(const char *kind) {
    Rect before = {120, 90, 620, 490}, r;
    Placement p = {sizeof p};
    H w = make(0, OVERLAPPED | VISIBLE, 120, 90, 500, 400);
    pump(100);
    out(kind);
    check("its place", same(at(w), before), pack(at(w)));
    ShowWindow(w, 3);
    check("maximized", IsZoomed(w) && !IsIconic(w), 0);
    r = at(w);
    check("maximized: it's there already", r.l <= 0 && r.r >= 1024 && r.b > 600, pack(r));
    check("maximized: WM_SIZE", size_kind == 2, size_kind);
    GetWindowPlacement(w, &p);
    check("maximized: its own place is kept", same(p.normal, before) && p.show == 3, pack(p.normal));
    sizes = 0;
    ShowWindow(w, 6);
    check("minimized", IsIconic(w) && !IsZoomed(w) && size_kind == 1 && sizes == 1, size_kind | sizes << 8);
    GetWindowPlacement(w, &p);
    check("minimized: it goes back to maximized", p.show == 2 && p.flags & 2 && same(p.normal, before), p.show | p.flags << 8);
    ShowWindow(w, 9);
    check("back from minimized", IsZoomed(w) && !IsIconic(w) && size_kind == 2, size_kind);
    ShowWindow(w, 9);
    check("restored", !IsZoomed(w) && size_kind == 0, size_kind);
    check("restored: where it was", same(at(w), before), pack(at(w)));
    ShowWindow(w, 6);
    ShowWindow(w, 9);
    check("minimized and back", !IsZoomed(w) && !IsIconic(w) && same(at(w), before), pack(at(w)));
    pump(200);
    check("and it stays", !IsZoomed(w) && !IsIconic(w) && same(at(w), before), pack(at(w)));
    // A frame's own buttons act once, when let go over the same one, and
    // the release is DefWindowProc's.
    hit = 9;
    commands = 0;
    PostMessageW(w, 0x00A2, 9, 0);
    SendMessageW(w, 0x00A1, 9, 0);
    pump(50);
    check("the maximize button", commands == 1 && last_command == 0xF030 && IsZoomed(w), commands << 16 | last_command);
    PostMessageW(w, 0x00A2, 9, 0);
    SendMessageW(w, 0x00A1, 9, 0);
    pump(50);
    check("the restore button", commands == 2 && last_command == 0xF120 && !IsZoomed(w), commands << 16 | last_command);
    hit = 1;
    PostMessageW(w, 0x00A2, 9, 0);
    SendMessageW(w, 0x00A1, 9, 0);
    pump(50);
    check("let go elsewhere", commands == 2, commands);
    hit = 0;
    DestroyWindow(w);
    pump(50);
}

static H picture(int w, int h, U32 **bits) {
    U8 info[40];
    memset(info, 0, 40);
    *(U32 *)info = 40;
    *(I32 *)(info + 4) = w;
    *(I32 *)(info + 8) = -h;
    *(W *)(info + 12) = 1;
    *(W *)(info + 14) = 32;
    return CreateDIBSection(0, info, 0, (void **)bits, 0, 0);
}

static void shapes(void) {
    H under = make(TOPMOST, POPUP | VISIBLE, 300, 200, 300, 300);
    pump(50);
    check("a window under the pointer", below(400, 300) == under, (U64)below(400, 300));
    // Points come by value.
    H kid = CreateWindowExW(0, L"window1", 0, CHILD | VISIBLE, 50, 60, 100, 100, under, 0, 0, 0);
    Point in = {60, 70}, off = {10, 10};
    Rect box = {10, 10, 20, 20};
    check("a child at a point", ChildWindowFromPointEx(under, in, 0) == kid, 0);
    check("no child at a point", ChildWindowFromPointEx(under, off, 0) == under, 0);
    Point edge = {20, 10};
    check("PtInRect", PtInRect(&box, off) && !PtInRect(&box, edge), 0);
    check("a child's under the pointer", below(360, 270) == kid, 0);
    // Shaped: outside the region it isn't there.
    H w = make(TOPMOST, POPUP | VISIBLE, 300, 200, 200, 200);
    SetWindowRgn(w, CreateRectRgn(0, 0, 100, 200), 1);
    pump(50);
    check("inside a region", below(350, 390) == w, 0);
    check("outside a region", below(450, 390) == under, 0);
    SetWindowRgn(w, 0, 1);
    check("without its region", below(450, 390) == w, 0);
    DestroyWindow(w);
    // Layered: each pixel's own alpha, and nothing where that's 0.
    w = make(TOPMOST | LAYERED, POPUP | VISIBLE, 300, 200, 10, 10);
    U32 *bits = 0;
    H dc = CreateCompatibleDC(0), dib = picture(200, 200, &bits), old = SelectObject(dc, dib);
    for (int i = 0; i < 200 * 200; i++) bits[i] = i % 200 < 100 ? 0x80400000 : 0;
    Point to = {310, 210}, from = {0, 0}, size = {200, 200};
    U32 blend = 0x01FF0000;
    check("UpdateLayeredWindow", UpdateLayeredWindow(w, 0, &to, &size, dc, &from, 0, &blend, 2), GetLastError());
    Rect want = {310, 210, 510, 410}, r = at(w);
    check("it moves and sizes it", same(r, want), pack(r));
    check("seen there", below(350, 390) == w, 0);
    check("not where it's clear", below(450, 390) == under, 0);
    DestroyWindow(w);
    w = make(TOPMOST | LAYERED | THROUGH, POPUP | VISIBLE, 300, 200, 200, 200);
    SetLayeredWindowAttributes(w, 0, 128, 2);
    pump(50);
    check("the mouse goes through it", below(350, 390) == under, 0);
    DestroyWindow(w);
    // Copies keep each pixel's alpha.
    U32 *copy = 0;
    H dc2 = CreateCompatibleDC(0), dib2 = picture(200, 200, &copy), old2 = SelectObject(dc2, dib2);
    BitBlt(dc2, 0, 0, 200, 200, dc, 0, 0, 0x00CC0020);
    check("BitBlt keeps the alpha", copy[0] == 0x80400000 && copy[150] == 0, copy[0]);
    SelectObject(dc, old);
    SelectObject(dc2, old2);
    DeleteObject(dib);
    DeleteObject(dib2);
    DeleteDC(dc);
    DeleteDC(dc2);
    // A frame behind all of a window; one part of the way in isn't done, and says so.
    I32 all[4] = {-1, -1, -1, -1}, some[4] = {0, 0, 30, 0}, none[4] = {0};
    check("glass", DwmExtendFrameIntoClientArea(under, all) == 0, 0);
    check("no glass", DwmExtendFrameIntoClientArea(under, none) == 0, 0);
    check("some glass", DwmExtendFrameIntoClientArea(under, some) < 0, 0);
    DestroyWindow(under);
    pump(50);
}

static void pointer(void) {
    H w = make(0, OVERLAPPED | VISIBLE, 100, 100, 500, 400);
    H arrow = LoadCursorW(0, (const W *)32512), hand = LoadCursorW(0, (const W *)32649), we = LoadCursorW(0, (const W *)32644);
    SetForegroundWindow(w);
    pump(100);
    check("standard pointers", arrow && hand && we && arrow != hand && hand != we, 0);
    SetCursor(hand);
    check("SetCursor gives the one before", SetCursor(0) == hand, 0);
    check("none", GetCursor() == 0, (U64)GetCursor());
    // DefWindowProc's: the class's (an arrow) inside, a size arrow at the edges.
    check("WM_SETCURSOR inside", SendMessageW(w, 0x20, (U64)w, 1) && GetCursor() == arrow, (U64)GetCursor());
    check("WM_SETCURSOR at the side", SendMessageW(w, 0x20, (U64)w, 11) && GetCursor() == we, (U64)GetCursor());
    Point p = {0};
    cursors = 0;
    check("SetCursorPos", SetCursorPos(300, 300), GetLastError());
    GetCursorPos(&p);
    check("it's there", p.x == 300 && p.y == 300, (U64)p.x << 32 | (U32)p.y);
    pump(200);
    check("a move asks for the pointer", cursors > 0, cursors);
    Rect box = {200, 200, 260, 240};
    check("ClipCursor", ClipCursor(&box), GetLastError());
    GetCursorPos(&p);
    check("it's moved in", p.x == 259 && p.y == 239, (U64)p.x << 32 | (U32)p.y);
    SetCursorPos(0, 0);
    GetCursorPos(&p);
    check("and stays in", p.x == 200 && p.y == 200, (U64)p.x << 32 | (U32)p.y);
    ClipCursor(0);
    SetCursorPos(150, 160);
    GetCursorPos(&p);
    check("until it's let out", p.x == 150 && p.y == 160, (U64)p.x << 32 | (U32)p.y);

    // Raw input.
    RawDevice d[2] = {{1, 2, 0, 0}, {1, 6, 0x100, w}}, got[2];
    U32 n = 2;
    check("raw input", RegisterRawInputDevices(d, 2, sizeof *d), GetLastError());
    check("what was asked for", GetRegisteredRawInputDevices(got, &n, sizeof *got) == 2 && got[1].target == w, n);
    d[1].target = 0;
    check("a sink needs a window", !RegisterRawInputDevices(d + 1, 1, sizeof *d) && GetLastError() == 87, GetLastError());
    d[0].flags = d[1].flags = 1;
    check("no more raw input", RegisterRawInputDevices(d, 2, sizeof *d), GetLastError());
    struct { H h; U32 kind; } list[4];
    n = 4;
    check("a mouse and a keyboard", GetRawInputDeviceList(list, &n, sizeof *list) == 2 && list[0].kind == 0 && list[1].kind == 1, n);
    W name[64];
    n = 64;
    U32 chars = GetRawInputDeviceInfoW(list[0].h, 0x20000007, name, &n);
    check("its name", chars > 8 && chars < 64 && name[0] == '\\' && !name[chars - 1], chars);
    U32 info[8] = {32};
    n = 32;
    check("about it", GetRawInputDeviceInfoW(list[1].h, 0x2000000B, info, &n) == 32 && info[1] == 1, info[1]);
    n = 0;
    check("no such input", GetRawInputData((H)0x1234, 0x10000003, 0, &n, 24) == (U32)-1, 0);

    U64 bar[6] = {48};
    check("the taskbar", SHAppBarMessage(5, bar) == 1 && ((U32 *)bar)[5] == 3 && ((I32 *)bar)[7] > 600, ((U32 *)bar)[7]);
    DestroyWindow(w);
    pump(50);
}

static void typing(void) {
    U8 keys[256];
    W text[8];
    memset(keys, 0, 256);
    check("A types a", ToUnicodeEx('A', 0x1E, keys, text, 8, 0, 0) == 1 && text[0] == 'a', text[0]);
    keys[0x10] = 0x80;
    check("with Shift, A", ToUnicodeEx('A', 0x1E, keys, text, 8, 0, 0) == 1 && text[0] == 'A', text[0]);
    keys[0x10] = 0;
    keys[0x11] = 0x80;
    check("with Ctrl, 1", ToUnicodeEx('A', 0x1E, keys, text, 8, 0, 0) == 1 && text[0] == 1, text[0]);
    keys[0x11] = 0;
    check("an arrow types nothing", ToUnicodeEx(0x25, 0x4B, keys, text, 8, 0, 0) == 0, 0);
}

void start(void) {
    Class c = {sizeof c, 8, proc};
    c.inst = GetModuleHandleW(0);
    c.cursor = LoadCursorW(0, (const W *)32512);
    c.name = L"window1";
    check("a class", RegisterClassExW(&c) != 0, GetLastError());
    states("window1: the desktop's frame\n");
    bare = 1;
    states("window1: its own frame\n");
    bare = 0;
    shapes();
    pointer();
    typing();
    out(failed ? "window1: FAIL\n" : "window1: pass\n");
    ExitProcess(failed);
}
