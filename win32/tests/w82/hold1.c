// A key held down, and the wheel, as a window hears them: the test rig's hold1
// (tools/test_rig.py) holds keys on a USB keyboard and turns a USB mouse's
// wheel, and counts what this says. A press is "down", one with bit 30 of
// lParam set (the key was down already) "again".
//
//   hold1.exe    says what comes until Esc is let go
typedef unsigned long long U64;
typedef long long I64;
typedef unsigned int U32;
typedef int I32;
typedef unsigned short W;
typedef void *H;
#define IMP __declspec(dllimport)
#define NULL ((void *)0)

typedef struct { I32 x, y; } Point;
typedef struct { H hwnd; U32 message; U64 wp; I64 lp; U32 time; Point pt; U32 priv; } Msg;
typedef I64 (*Proc)(H, U32, U64, I64);
typedef struct { U32 size, style; Proc proc; I32 cls, wnd; H inst, icon, cursor, brush; const W *menu, *name; H small; } Class;

IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP H GetModuleHandleW(const W *);
IMP W RegisterClassExW(const Class *);
IMP H CreateWindowExW(U32, const W *, const W *, U32, int, int, int, int, H, H, H, void *);
IMP I64 DefWindowProcW(H, U32, U64, I64);
IMP int GetMessageW(Msg *, H, U32, U32);
IMP int TranslateMessage(const Msg *);
IMP I64 DispatchMessageW(const Msg *);
IMP int SetForegroundWindow(H);

#define WM_KEYDOWN 0x100
#define WM_KEYUP 0x101
#define WM_CHAR 0x102
#define WM_MOUSEWHEEL 0x20A

static void out(const char *s) { U32 n = 0, w; while (s[n]) n++; WriteFile(GetStdHandle((U32)-11), s, n, &w, 0); }

// "hold1: WHAT N", in one write.
static void say(const char *what, I32 v) {
    char s[64] = "hold1: ", d[12];
    int n = 7, k = 0;
    while (*what) s[n++] = *what++;
    s[n++] = ' ';
    if (v < 0) s[n++] = '-', v = -v;
    do d[k++] = (char)('0' + v % 10); while (v /= 10);
    while (k) s[n++] = d[--k];
    s[n++] = '\n', s[n] = 0;
    out(s);
}

void start(void) {
    static const W name[] = L"hold1";
    Class c = {sizeof c};
    c.proc = DefWindowProcW, c.inst = GetModuleHandleW(NULL), c.name = name;
    RegisterClassExW(&c);
    H window = CreateWindowExW(0, name, name, 0x10CF0000, 100, 100, 800, 500, NULL, NULL, c.inst, NULL);
    SetForegroundWindow(window);
    out("hold1: ready\n");
    Msg m;
    while (GetMessageW(&m, NULL, 0, 0) > 0) {
        if (m.message == WM_KEYDOWN) say(m.lp >> 30 & 1 ? "again" : "down", (I32)m.wp);
        if (m.message == WM_KEYUP) say("up", (I32)m.wp);
        if (m.message == WM_CHAR) say("char", (I32)m.wp);
        if (m.message == WM_MOUSEWHEEL) say("wheel", (short)(m.wp >> 16));
        if (m.message == WM_KEYUP && m.wp == 27) break;
        TranslateMessage(&m);
        DispatchMessageW(&m);
    }
    out("hold1: ended\n");
    ExitProcess(0);
}
