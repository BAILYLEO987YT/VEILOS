// focus1: which window has the keyboard. The first focus1.exe shows a window
// and starts a second one, which makes a window it doesn't show, and then
// shows it. run.py types a letter at each step, and each program says which
// it got: only a window that's shown may have the keyboard.
typedef unsigned long long U64; typedef unsigned int U32; typedef unsigned short U16; typedef long long I64; typedef void *H;
#define IMP __declspec(dllimport)
typedef struct { U32 size, style; I64 (*proc)(H, U32, U64, I64); int cls, wnd; H inst, icon, cursor, brush; const U16 *menu, *name; H small; } WNDCLASSEXW;
typedef struct { H hwnd; U32 message; U64 w; I64 l; U32 time; int x, y; } MSG;
typedef struct { U32 cb; U16 *r, *desktop, *title; U32 x, y, cx, cy, ccx, ccy, fill, flags; U16 show, cb2; void *r2; H in, out, err; } STARTUPINFOW;
typedef struct { H process, thread; U32 pid, tid; } PROCESS_INFORMATION;
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP U16 *GetCommandLineW(void);
IMP int CreateProcessW(const U16 *, U16 *, void *, void *, int, U32, void *, const U16 *, STARTUPINFOW *, PROCESS_INFORMATION *);
IMP U16 RegisterClassExW(const WNDCLASSEXW *);
IMP H CreateWindowExW(U32, const U16 *, const U16 *, U32, int, int, int, int, H, H, H, void *);
IMP I64 DefWindowProcW(H, U32, U64, I64);
IMP int ShowWindow(H, int);
IMP int GetMessageW(MSG *, H, U32, U32);
IMP int TranslateMessage(const MSG *);
IMP I64 DispatchMessageW(const MSG *);
IMP U64 SetTimer(H, U64, U32, void *);
IMP int KillTimer(H, U64);

static int second;

static void say(const char *what, char c) {
    char line[80];
    int n = 0;
    for (const char *s = second ? "focus1: second " : "focus1: first "; *s;) line[n++] = *s++;
    while (*what) line[n++] = *what++;
    if (c) line[n++] = c;
    line[n++] = '\n';
    U32 did;
    WriteFile(GetStdHandle((U32)-11), line, n, &did, 0);
}

static I64 proc(H w, U32 message, U64 wp, I64 lp) {
    if (message == 0x102) { // WM_CHAR
        say("typed ", (char)wp);
        if (wp == 'z') ExitProcess(0);
    }
    if (message == 0x113) { // WM_TIMER
        KillTimer(w, 1);
        ShowWindow(w, 5);
        say("shown", 0);
    }
    return DefWindowProcW(w, message, wp, lp);
}

void start(void) {
    U16 *line = GetCommandLineW();
    for (U16 *s = line; *s; s++) if (*s == '?') second = 1;
    static WNDCLASSEXW cls = { sizeof cls, 0, proc };
    cls.name = L"focus1";
    RegisterClassExW(&cls);
    H w = CreateWindowExW(0, cls.name, second ? L"second" : L"first", 0xCF0000, second ? 420 : 40, 60, 340, 240, 0, 0, 0, 0);
    if (second) {
        say("hidden", 0);
        SetTimer(w, 1, 8000, 0);
    } else {
        ShowWindow(w, 5);
        static STARTUPINFOW si;
        static PROCESS_INFORMATION pi;
        si.cb = sizeof si;
        static U16 again[] = L"C:\\tests\\focus1.exe ?";
        if (!CreateProcessW(0, again, 0, 0, 1, 0, 0, 0, &si, &pi)) say("couldn't start the second", 0);
    }
    MSG m;
    while (GetMessageW(&m, 0, 0, 0) > 0) { TranslateMessage(&m); DispatchMessageW(&m); }
    ExitProcess(0);
}
