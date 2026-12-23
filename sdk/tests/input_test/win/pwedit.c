/* pwedit: step N9's sec.input test of a Windows password field. A window
 * with a user name edit and a password edit (ES_PASSWORD), the password one
 * focused. Every Windows program's password edit is secure input, with no
 * manifest: while it has the focus, no other program sees the keys.
 *
 * Every 2 seconds it writes, to the kernel log (OutputDebugString), how
 * many characters each edit holds, so a test can check the keys arrived.
 * Closing the window ends it. */
#include "win.h"

static HWND user, pass;

static void report(void)
{
    char line[] = "pwedit: user ?? chars, password ?? chars";
    int u = GetWindowTextLengthW(user), p = GetWindowTextLengthW(pass);
    line[13] = (char)('0' + u / 10 % 10);
    line[14] = (char)('0' + u % 10);
    line[32] = (char)('0' + p / 10 % 10);
    line[33] = (char)('0' + p % 10);
    OutputDebugStringA(line);
}

static LRESULT __stdcall proc(HWND h, UINT m, WPARAM w, LPARAM l)
{
    if (m == WM_TIMER) {
        report();
        return 0;
    }
    if (m == WM_DESTROY) {
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcW(h, m, w, l);
}

static const WCHAR CLASS[] = { 'p', 'w', 'e', 'd', 'i', 't', 0 };
static const WCHAR TITLE[] = { 'P', 'a', 's', 's', 'w', 'o', 'r', 'd', ' ', 't', 'e', 's', 't', 0 };
static const WCHAR EDIT[] = { 'E', 'D', 'I', 'T', 0 };
static const WCHAR EMPTY[] = { 0 };

void start(void)
{
    WNDCLASSW wc;
    memset(&wc, 0, sizeof wc);
    wc.proc = proc;
    wc.instance = GetModuleHandleW(0);
    wc.class_name = CLASS;
    wc.background = (void *)(16); /* COLOR_BTNFACE + 1 */
    RegisterClassW(&wc);
    HWND win = CreateWindowExW(0, CLASS, TITLE, WS_OVERLAPPEDWINDOW, 420, 200, 320, 150, 0, 0, wc.instance, 0);
    user = CreateWindowExW(0, EDIT, EMPTY, WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL, 16, 16, 270, 24, win, (HMENU)1, wc.instance, 0);
    pass = CreateWindowExW(0, EDIT, EMPTY, WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL | ES_PASSWORD, 16, 52, 270, 24, win, (HMENU)2, wc.instance, 0);
    ShowWindow(win, SW_SHOW);
    SetFocus(pass);
    SetTimer(win, 1, 2000, 0);
    OutputDebugStringA("pwedit: ready, the password edit has the focus");
    MSG m;
    while (GetMessageW(&m, 0, 0, 0) > 0) {
        TranslateMessage(&m);
        DispatchMessageW(&m);
    }
    report();
    ExitProcess(0);
}
