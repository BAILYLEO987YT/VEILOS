/* The few Windows declarations keyspy.c and pwedit.c use (freestanding: no
 * Windows SDK, no C runtime). */
typedef unsigned short WCHAR;
typedef unsigned int UINT;
typedef unsigned long DWORD;
typedef unsigned long long WPARAM;
typedef long long LPARAM;
typedef long long LRESULT;
typedef void *HANDLE;
typedef void *HWND;
typedef void *HINSTANCE;
typedef void *HMENU;
typedef int BOOL;
typedef LRESULT (__stdcall *WNDPROC)(HWND, UINT, WPARAM, LPARAM);

typedef struct {
    UINT style;
    WNDPROC proc;
    int cls_extra, wnd_extra;
    HINSTANCE instance;
    void *icon, *cursor, *background;
    const WCHAR *menu_name, *class_name;
} WNDCLASSW;

typedef struct {
    HWND hwnd;
    UINT message;
    WPARAM wparam;
    LPARAM lparam;
    DWORD time;
    long x, y;
    DWORD priv;
} MSG;

#define IMPORT __declspec(dllimport)
IMPORT HANDLE __stdcall GetStdHandle(DWORD);
IMPORT BOOL __stdcall WriteFile(HANDLE, const void *, DWORD, DWORD *, void *);
IMPORT void __stdcall ExitProcess(UINT);
IMPORT void __stdcall Sleep(DWORD);
IMPORT HINSTANCE __stdcall GetModuleHandleW(const WCHAR *);
IMPORT void __stdcall OutputDebugStringA(const char *);

IMPORT short __stdcall GetAsyncKeyState(int);
IMPORT unsigned short __stdcall RegisterClassW(const WNDCLASSW *);
IMPORT HWND __stdcall CreateWindowExW(DWORD, const WCHAR *, const WCHAR *, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, void *);
IMPORT BOOL __stdcall ShowWindow(HWND, int);
IMPORT BOOL __stdcall SetForegroundWindow(HWND);
IMPORT LRESULT __stdcall DefWindowProcW(HWND, UINT, WPARAM, LPARAM);
IMPORT BOOL __stdcall PeekMessageW(MSG *, HWND, UINT, UINT, UINT);
IMPORT BOOL __stdcall GetMessageW(MSG *, HWND, UINT, UINT);
IMPORT BOOL __stdcall TranslateMessage(const MSG *);
IMPORT LRESULT __stdcall DispatchMessageW(const MSG *);
IMPORT void __stdcall PostQuitMessage(int);
IMPORT HWND __stdcall SetFocus(HWND);
IMPORT int __stdcall GetWindowTextLengthW(HWND);
IMPORT int __stdcall GetWindowTextW(HWND, WCHAR *, int);
IMPORT unsigned long long __stdcall SetTimer(HWND, unsigned long long, UINT, void *);

#define WS_OVERLAPPEDWINDOW 0x00CF0000
#define WS_VISIBLE 0x10000000
#define WS_CHILD 0x40000000
#define WS_BORDER 0x00800000
#define WS_TABSTOP 0x00010000
#define ES_PASSWORD 0x0020
#define ES_AUTOHSCROLL 0x0080
#define SW_SHOW 5
#define PM_REMOVE 1
#define WM_DESTROY 0x0002
#define WM_TIMER 0x0113
#define CW_USEDEFAULT ((int)0x80000000)

static __attribute__((unused)) void out(const char *s)
{
    DWORD n = 0, w;
    while (s[n]) n++;
    WriteFile(GetStdHandle((DWORD)-11), s, n, &w, 0);
}

/* "text" then a number then "\n". */
static __attribute__((unused)) void out_n(const char *s, int v)
{
    char b[16];
    int i = 15;
    b[i] = 0;
    b[--i] = '\n';
    if (v == 0) b[--i] = '0';
    while (v > 0) { b[--i] = (char)('0' + v % 10); v /= 10; }
    out(s);
    out(b + i);
}

/* clang may emit calls to these for struct copies and zeroing. */
void *memset(void *d, int c, unsigned long long n)
{
    unsigned char *p = d;
    while (n--) *p++ = (unsigned char)c;
    return d;
}
void *memcpy(void *d, const void *s, unsigned long long n)
{
    unsigned char *p = d;
    const unsigned char *q = s;
    while (n--) *p++ = *q++;
    return d;
}
