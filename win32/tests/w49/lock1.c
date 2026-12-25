// A pointer that's locked, as browsers and games do it: kept inside the window
// (ClipCursor) and put back in its middle (SetCursorPos) after each move, which
// is added up. Nothing of what the mouse does may be lost, though it goes on
// moving meanwhile. The mouse is the test rig's (tools/test_rig.py, lock1),
// which knows how far it went.
typedef unsigned long long U64;
typedef long long I64;
typedef unsigned int U32;
typedef int I32;
typedef unsigned short W;
typedef void *H;
#define IMP __declspec(dllimport)

typedef struct { I32 x, y; } Point;
typedef struct { I32 l, t, r, b; } Rect;
typedef struct { H hwnd; U32 message; U64 wp; I64 lp; U32 time; Point pt; U32 priv; } Msg;
typedef I64 (*Proc)(H, U32, U64, I64);
typedef struct { U32 size, style; Proc proc; I32 cls, wnd; H inst, icon, cursor, brush; const W *menu, *name; H small; } Class;

IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP H GetModuleHandleW(const W *);
IMP U32 GetTickCount(void);
IMP void Sleep(U32);
IMP W RegisterClassExW(const Class *);
IMP H CreateWindowExW(U32, const W *, const W *, U32, int, int, int, int, H, H, H, void *);
IMP I64 DefWindowProcW(H, U32, U64, I64);
IMP int PeekMessageW(Msg *, H, U32, U32, U32);
IMP I64 DispatchMessageW(const Msg *);
IMP int GetClientRect(H, Rect *);
IMP int ClientToScreen(H, Point *);
IMP int SetForegroundWindow(H);
IMP int SetCursorPos(int, int);
IMP int GetCursorPos(Point *);
IMP int ClipCursor(const Rect *);

static void out(const char *s) { U32 n = 0, w; while (s[n]) n++; WriteFile(GetStdHandle((U32)-11), s, n, &w, 0); }
static char line[200];
static int at;
static void text(const char *s) { while (*s) line[at++] = *s++; }
static void num(int v) {
    char b[12]; int i = 11; U32 u = v < 0 ? -(U32)v : (U32)v;
    b[11] = 0;
    do b[--i] = '0' + u % 10; while (u /= 10);
    if (v < 0) b[--i] = '-';
    text(" "), text(b + i);
}
static void say(void) { text("\n"); line[at] = 0; out(line); at = 0; }

enum { MESSAGES, POLLING, ASKING, ASKED, EDGES };
static int mode, presses;
static Rect box, seen;        // the client area on the screen; how far the moves went in it
static Point last, total;     // where it was heard to be; how far it moved
static U32 heard;             // when

static void moved(int x, int y) {
    if (x == last.x && y == last.y) return;
    total.x += x - last.x, total.y += y - last.y;
    last.x = x, last.y = y, heard = GetTickCount();
    int cx = (box.l + box.r) / 2, cy = (box.t + box.b) / 2;
    if (mode != EDGES && (x - cx > 60 || cx - x > 60 || y - cy > 60 || cy - y > 60)) {
        Sleep(20); // busy with it, while the mouse goes on
        if (mode == ASKING) { // where it is by now, only out of interest (Chrome does)
            Point p;
            GetCursorPos(&p);
        }
        SetCursorPos(cx, cy);
        last.x = cx, last.y = cy;
    }
}
static I64 proc(H w, U32 m, U64 wp, I64 lp) {
    if (m == 0x201) presses++;
    if (m == 0x200 && mode != POLLING) {
        int x = (short)lp, y = (short)(lp >> 16);
        if (x < seen.l) seen.l = x;
        if (y < seen.t) seen.t = y;
        if (x > seen.r) seen.r = x;
        if (y > seen.b) seen.b = y;
        Point p = {x + box.l, y + box.t};
        if (mode == ASKED) Sleep(20), GetCursorPos(&p); // goes by that, told by the move
        moved(p.x, p.y);
        return 0;
    }
    return DefWindowProcW(w, m, wp, lp);
}
/// Until the mouse has moved and then been still for a second and a half.
static void follow(void) {
    Msg m;
    total.x = total.y = 0, heard = 0;
    while (!heard || GetTickCount() - heard < 1500) {
        while (PeekMessageW(&m, 0, 0, 0, 1)) DispatchMessageW(&m);
        Point p;
        if (mode == POLLING && GetCursorPos(&p)) moved(p.x, p.y);
        Sleep(1);
    }
}

void start(void) {
    Class c = {sizeof c, 0, proc, 0, 0, GetModuleHandleW(0), 0, 0, (H)6, 0, L"lock1", 0};
    RegisterClassExW(&c);
    H w = CreateWindowExW(0, L"lock1", L"lock1", 0x10CF0000, 60, 60, 900, 600, 0, 0, c.inst, 0);
    SetForegroundWindow(w);
    Msg m;
    for (int i = 0; i < 50; i++, Sleep(20)) while (PeekMessageW(&m, 0, 0, 0, 1)) DispatchMessageW(&m);
    Point p = {0, 0};
    ClientToScreen(w, &p), GetClientRect(w, &box);
    int width = box.r, height = box.b;
    box.l = p.x, box.t = p.y, box.r += p.x, box.b += p.y;
    if (!ClipCursor(&box)) out("lock1: no ClipCursor\n");
    for (mode = MESSAGES; mode <= EDGES; mode++) {
        last.x = (box.l + box.r) / 2, last.y = (box.t + box.b) / 2;
        SetCursorPos(last.x, last.y);
        for (int i = 0; i < 25; i++, Sleep(10)) while (PeekMessageW(&m, 0, 0, 0, 1)) DispatchMessageW(&m);
        seen.l = seen.t = 9999, seen.r = seen.b = -9999;
        text("lock1: ready"), num(mode), say();
        follow();
        text("lock1: heard"), num(total.x), num(total.y), say();
    }
    // (It's at the left edge now, where the window could be sized but for the clip.)
    text("lock1: edges"), num(seen.l), num(seen.t), num(seen.r - width + 1), num(seen.b - height + 1), say();
    out("lock1: press\n");
    for (int i = 0; i < 300 && !presses; i++, Sleep(10)) while (PeekMessageW(&m, 0, 0, 0, 1)) DispatchMessageW(&m);
    text("lock1: presses"), num(presses), say();
    ExitProcess(0);
}
