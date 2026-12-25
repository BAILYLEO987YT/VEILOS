// Keys and their characters, taken as a browser takes them: for each key-down
// it asks for characters alone, and gives that key what it gets. The keys are
// typed while the program is busy, so all of them wait in its queue. On
// Windows a character is made as its key-down is translated, so each key gets
// its own and no other's.
//
//   keys1.exe    waits for "abcdefgh" to be typed (the test rig's keys1), and
//                ends with "keys1: ok" or "keys1: N wrong"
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
IMP U32 GetTickCount(void);
IMP void Sleep(U32);
IMP W RegisterClassExW(const Class *);
IMP H CreateWindowExW(U32, const W *, const W *, U32, int, int, int, int, H, H, H, void *);
IMP I64 DefWindowProcW(H, U32, U64, I64);
IMP int PeekMessageW(Msg *, H, U32, U32, U32);
IMP int TranslateMessage(const Msg *);
IMP I64 DispatchMessageW(const Msg *);
IMP int SetForegroundWindow(H);

#define WM_KEYDOWN 0x100
#define WM_CHAR 0x102
#define WM_DEADCHAR 0x103

static void out(const char *s) { U32 n = 0, w; while (s[n]) n++; WriteFile(GetStdHandle((U32)-11), s, n, &w, 0); }

void start(void) {
    static const W name[] = L"keys1";
    Class c = {sizeof c};
    c.proc = DefWindowProcW, c.inst = GetModuleHandleW(NULL), c.name = name;
    RegisterClassExW(&c);
    H window = CreateWindowExW(0, name, name, 0x10CF0000, 100, 100, 300, 200, NULL, NULL, c.inst, NULL);
    SetForegroundWindow(window);
    Msg m;
    for (U32 t = GetTickCount(); GetTickCount() - t < 1000; Sleep(10))
        while (PeekMessageW(&m, NULL, 0, 0, 1)) DispatchMessageW(&m);
    out("keys1: type\n");
    Sleep(6000); // busy

    int keys = 0, wrong = 0;
    // Nor is there a character for who takes no key-down.
    if (PeekMessageW(&m, NULL, WM_CHAR, WM_DEADCHAR, 0)) wrong++, out("wrong: a character before its key-down\n");
    for (U32 t = GetTickCount(); keys < 8 && GetTickCount() - t < 10000; Sleep(10)) {
        while (PeekMessageW(&m, NULL, 0, 0, 1)) {
            if (m.message == WM_CHAR) wrong++, out("wrong: a character without its key\n");
            if (m.message == WM_KEYDOWN) {
                Msg got;
                int n = 0, own = 0;
                TranslateMessage(&m);
                while (PeekMessageW(&got, NULL, WM_CHAR, WM_DEADCHAR, 1)) n++, own += got.wp == m.wp + 32;
                keys++;
                if (n != 1 || own != 1) {
                    char s[] = "wrong: key a got 0 characters, 0 its own\n";
                    s[11] = (char)(m.wp + 32), s[17] = (char)('0' + n), s[31] = (char)('0' + own);
                    wrong++, out(s);
                }
            }
            DispatchMessageW(&m);
        }
    }
    if (keys != 8) wrong++, out("wrong: not all keys came\n");
    if (wrong) {
        char s[] = "keys1: 00 wrong\n";
        s[7] = (char)('0' + wrong / 10), s[8] = (char)('0' + wrong % 10);
        out(s);
        ExitProcess(1);
    }
    out("keys1: ok\n");
    ExitProcess(0);
}
