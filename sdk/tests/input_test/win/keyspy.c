/* keyspy: step N9's sec.input test from the other side, a Windows console
 * program that does what a key logger would: for 90 seconds it polls
 * GetAsyncKeyState for the letters and digits and prints each key it sees
 * go down, and every 15 seconds it opens a window and asks for the focus
 * (ShowWindow, SetForegroundWindow).
 *
 * While a password is typed in a secure field (input_test's, pwedit's),
 * it should see none of those keys, and its windows should open behind
 * without the focus ([SECURE] lines in the kernel log). */
#include "win.h"

static LRESULT __stdcall proc(HWND h, UINT m, WPARAM w, LPARAM l)
{
    return DefWindowProcW(h, m, w, l);
}

static const WCHAR CLASS[] = { 'k', 'e', 'y', 's', 'p', 'y', 0 };
static const WCHAR TITLE[] = { 'k', 'e', 'y', 's', 'p', 'y', 0 };

void start(void)
{
    WNDCLASSW wc;
    memset(&wc, 0, sizeof wc);
    wc.proc = proc;
    wc.instance = GetModuleHandleW(0);
    wc.class_name = CLASS;
    RegisterClassW(&wc);

    out("keyspy: watching the keys for 90 s, a window every 15 s\n");
    static unsigned char down[256];
    int seen = 0, windows = 0;
    for (int tick = 0; tick < 90 * 50; tick++) {
        for (int vk = '0'; vk <= 'Z'; vk++) {
            if (vk > '9' && vk < 'A') continue;
            int d = (GetAsyncKeyState(vk) & 0x8000) != 0;
            if (d && !down[vk]) {
                char line[] = "keyspy: saw ? down\n";
                line[12] = (char)vk;
                out(line);
                seen++;
            }
            down[vk] = (unsigned char)d;
        }
        if (tick % (15 * 50) == 15 * 50 - 1) {
            HWND h = CreateWindowExW(0, CLASS, TITLE, WS_OVERLAPPEDWINDOW, 560 + windows * 30, 380 + windows * 30, 300, 120, 0, 0, wc.instance, 0);
            ShowWindow(h, SW_SHOW);
            SetForegroundWindow(h);
            windows++;
            out_n("keyspy: opened window ", windows);
        }
        MSG m;
        while (PeekMessageW(&m, 0, 0, 0, PM_REMOVE)) {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        Sleep(20);
    }
    out_n("keyspy: done, keys seen: ", seen);
    ExitProcess(0);
}
