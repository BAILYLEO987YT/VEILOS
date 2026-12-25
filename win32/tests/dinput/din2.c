/* din2.exe: DirectInput's keyboard and mouse with real input. It prints what
 * it waits for ("READY n"); input.py presses the keys and moves the mouse
 * through QEMU's monitor and checks what comes back against what it sent. */
#define DIRECTINPUT_VERSION 0x0800
#define COBJMACROS
#define INITGUID
#include <windows.h>
#include <dinput.h>
#include <stdio.h>

static IDirectInput8A *di;
static HWND win;
static int key_msgs, char_msgs, mouse_msgs, click_msgs, act_msgs;

static LRESULT CALLBACK proc(HWND w, UINT m, WPARAM wp, LPARAM lp)
{
    if (m == WM_KEYDOWN || m == WM_KEYUP) key_msgs++;
    if (m == WM_CHAR) char_msgs++;
    if (m == WM_MOUSEMOVE) mouse_msgs++;
    if (m == WM_LBUTTONDOWN) click_msgs++;
    if (m == WM_ACTIVATE) act_msgs++;
    return DefWindowProcA(w, m, wp, lp);
}

static void pump(DWORD ms)
{
    DWORD end = GetTickCount() + ms;
    MSG m;
    do {
        while (PeekMessageA(&m, NULL, 0, 0, PM_REMOVE)) { TranslateMessage(&m); DispatchMessageA(&m); }
        Sleep(2);
    } while ((int)(end - GetTickCount()) > 0);
}

static IDirectInputDevice8A *make(REFGUID g, const DIDATAFORMAT *f, DWORD level, DWORD buffer)
{
    IDirectInputDevice8A *d = NULL;
    DIPROPDWORD p = {{sizeof p, sizeof p.diph, 0, DIPH_DEVICE}, buffer};
    HRESULT r = IDirectInput8_CreateDevice(di, g, &d, NULL);
    if (SUCCEEDED(r)) r = IDirectInputDevice8_SetDataFormat(d, f);
    if (SUCCEEDED(r)) r = IDirectInputDevice8_SetCooperativeLevel(d, win, level);
    if (SUCCEEDED(r) && buffer) r = IDirectInputDevice8_SetProperty(d, DIPROP_BUFFERSIZE, &p.diph);
    if (FAILED(r)) printf("make: 0x%lx\n", r);
    return d;
}

static HRESULT acquire(IDirectInputDevice8A *d)
{
    HRESULT r = E_FAIL;
    int i;
    for (i = 0; i < 200 && FAILED(r = IDirectInputDevice8_Acquire(d)); i++) pump(20);
    return r;
}

/* Buffered data until nothing has come for a while, or a key ends it. */
static void drain(IDirectInputDevice8A *d, int mouse, DWORD stop)
{
    DIDEVICEOBJECTDATA e[8];
    DWORD n, i, last_time = 0, last_seq = 0, start = GetTickCount();
    int ordered = 1, x = 0, y = 0, z = 0;
    while (GetTickCount() - start < 15000) {
        HRESULT r;
        n = 8;
        r = IDirectInputDevice8_GetDeviceData(d, sizeof e[0], e, &n, 0);
        if (FAILED(r)) { printf("GetDeviceData: 0x%lx\n", r); return; }
        if (r != DI_OK) printf("overflow\n");
        for (i = 0; i < n; i++) {
            if (last_seq && ((int)(e[i].dwSequence - last_seq) < 0 || (int)(e[i].dwTimeStamp - last_time) < 0)) ordered = 0;
            last_seq = e[i].dwSequence; last_time = e[i].dwTimeStamp;
            if (mouse && e[i].dwOfs == DIMOFS_X) x += (int)e[i].dwData;
            else if (mouse && e[i].dwOfs == DIMOFS_Y) y += (int)e[i].dwData;
            else if (mouse && e[i].dwOfs == DIMOFS_Z) z += (int)e[i].dwData;
            else printf("event 0x%02lx %s\n", e[i].dwOfs, e[i].dwData & 0x80 ? "down" : "up");
            if (e[i].dwOfs == stop && !(e[i].dwData & 0x80)) {
                if (mouse) printf("moved %d %d %d\n", x, y, z);
                printf("in order: %s\n", ordered ? "yes" : "no");
                return;
            }
        }
        pump(5);
    }
    printf("timed out (moved %d %d %d)\n", x, y, z);
}

int main(void)
{
    WNDCLASSA c = {0};
    IDirectInputDevice8A *kb, *ms, *ms2;
    DIMOUSESTATE2 st;
    BYTE keys[256];
    DIDEVICEOBJECTDATA e[32];
    HANDLE ev;
    POINT before, after;
    DWORD n, i, t;
    HRESULT r;
    int x, y, z, seen;

    setvbuf(stdout, NULL, _IONBF, 0);
    c.lpfnWndProc = proc; c.hInstance = GetModuleHandleA(NULL); c.lpszClassName = "din2";
    c.hCursor = LoadCursorA(NULL, (LPCSTR)IDC_ARROW);
    RegisterClassA(&c);
    win = CreateWindowA("din2", "din2", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 200, 200, 400, 300, NULL, NULL, c.hInstance, NULL);
    SetForegroundWindow(win);
    pump(300);
    DirectInput8Create(c.hInstance, 0x800, &IID_IDirectInput8A, (void **)&di, NULL);

    /* 1: buffered keys: every press and release, with the extended keys told apart. */
    kb = make(&GUID_SysKeyboard, &c_dfDIKeyboard, DISCL_NONEXCLUSIVE | DISCL_FOREGROUND, 64);
    printf("acquire: 0x%lx\n", acquire(kb));
    key_msgs = 0;
    printf("READY 1\n");
    drain(kb, 0, DIK_ESCAPE);
    pump(200);
    printf("window key messages: %s\n", key_msgs ? "yes" : "no");

    /* 2: immediate: three keys held at once. */
    printf("READY 2\n");
    for (t = GetTickCount(); GetTickCount() - t < 15000; pump(5)) {
        r = IDirectInputDevice8_GetDeviceState(kb, sizeof keys, keys);
        if (FAILED(r)) { printf("GetDeviceState: 0x%lx\n", r); break; }
        if (keys[DIK_W] & keys[DIK_LSHIFT] & keys[DIK_SPACE] & 0x80) {
            for (n = i = 0; i < 256; i++) n += keys[i] >> 7;
            printf("W, Shift and Space held, %lu keys in all\n", n);
            break;
        }
    }
    printf("READY 2b\n");
    for (t = GetTickCount(); GetTickCount() - t < 15000; pump(5)) {
        IDirectInputDevice8_GetDeviceState(kb, sizeof keys, keys);
        for (n = i = 0; i < 256; i++) n += keys[i] >> 7;
        if (!n) { printf("all let go\n"); break; }
    }
    IDirectInputDevice8_Unacquire(kb);

    /* 3: a buffer too small says so, and keeps the first ones. */
    {
        DIPROPDWORD p = {{sizeof p, sizeof p.diph, 0, DIPH_DEVICE}, 4};
        IDirectInputDevice8_SetProperty(kb, DIPROP_BUFFERSIZE, &p.diph);
    }
    acquire(kb);
    printf("READY 3\n");
    pump(2500);
    n = 32;
    r = IDirectInputDevice8_GetDeviceData(kb, sizeof e[0], e, &n, DIGDD_PEEK);
    printf("peek: %s, %lu\n", r == DI_BUFFEROVERFLOW ? "overflow" : "no overflow", n);
    n = 32;
    r = IDirectInputDevice8_GetDeviceData(kb, sizeof e[0], e, &n, 0);
    printf("read: %s, %lu\n", r == DI_BUFFEROVERFLOW ? "overflow" : "no overflow", n);
    n = 32;
    r = IDirectInputDevice8_GetDeviceData(kb, sizeof e[0], e, &n, 0);
    printf("again: 0x%lx, %lu\n", r, n);
    IDirectInputDevice8_Unacquire(kb);

    /* 4: the mouse, buffered, its events signalled. */
    ms = make(&GUID_SysMouse, &c_dfDIMouse2, DISCL_NONEXCLUSIVE | DISCL_FOREGROUND, 256);
    ev = CreateEventA(NULL, FALSE, FALSE, NULL);
    printf("SetEventNotification: 0x%lx\n", IDirectInputDevice8_SetEventNotification(ms, ev));
    printf("acquire: 0x%lx\n", acquire(ms));
    printf("signalled with nothing new: %s\n", WaitForSingleObject(ev, 50) == WAIT_OBJECT_0 ? "yes" : "no");
    printf("READY 4\n");
    for (seen = 0, t = GetTickCount(); !seen && GetTickCount() - t < 15000; pump(1)) seen = WaitForSingleObject(ev, 0) == WAIT_OBJECT_0;
    printf("signalled: %s\n", seen ? "yes" : "no");
    drain(ms, 1, DIMOFS_BUTTON2);
    IDirectInputDevice8_Unacquire(ms);
    IDirectInputDevice8_SetEventNotification(ms, NULL);

    /* 5: immediate and exclusive: the movement goes past the screen's edge,
     * the pointer stays, the window gets no clicks. */
    ms2 = make(&GUID_SysMouse, &c_dfDIMouse, DISCL_EXCLUSIVE | DISCL_FOREGROUND, 0);
    printf("acquire exclusive: 0x%lx\n", acquire(ms2));
    printf("a second exclusive: 0x%lx\n", (IDirectInputDevice8_SetCooperativeLevel(ms, win, DISCL_EXCLUSIVE | DISCL_FOREGROUND), IDirectInputDevice8_Acquire(ms)));
    pump(50);
    GetCursorPos(&before);
    mouse_msgs = click_msgs = 0;
    printf("READY 5\n");
    for (x = y = z = seen = 0, t = GetTickCount(); GetTickCount() - t < 15000; pump(5)) {
        r = IDirectInputDevice8_GetDeviceState(ms2, sizeof(DIMOUSESTATE), &st);
        if (FAILED(r)) { printf("GetDeviceState: 0x%lx\n", r); break; }
        x += st.lX; y += st.lY; z += st.lZ;
        if (st.rgbButtons[0] & 0x80) seen |= 1;
        if (st.rgbButtons[1] & 0x80) seen |= 2;
        if (seen == 3 && !(st.rgbButtons[1] & 0x80)) break;
    }
    GetCursorPos(&after);
    printf("moved %d %d %d, buttons %d\n", x, y, z, seen);
    printf("pointer stayed: %s, clicks on the window: %d\n", before.x == after.x && before.y == after.y ? "yes" : "no", click_msgs);
    IDirectInputDevice8_Unacquire(ms2);
    /* The pointer is the desktop's again. */
    printf("READY 6\n");
    for (t = GetTickCount(); GetTickCount() - t < 15000; pump(5)) {
        GetCursorPos(&after);
        if (after.x != before.x) { printf("pointer moves again\n"); break; }
    }

    /* 7: the exclusive keyboard: the window gets no key messages. */
    IDirectInputDevice8_SetCooperativeLevel(kb, win, DISCL_EXCLUSIVE | DISCL_FOREGROUND);
    {
        DIPROPDWORD p = {{sizeof p, sizeof p.diph, 0, DIPH_DEVICE}, 64};
        IDirectInputDevice8_SetProperty(kb, DIPROP_BUFFERSIZE, &p.diph);
    }
    printf("acquire keyboard exclusive: 0x%lx\n", acquire(kb));
    key_msgs = char_msgs = 0;
    printf("READY 7\n");
    drain(kb, 0, DIK_ESCAPE);
    pump(200);
    printf("window key messages: %d, characters: %d\n", key_msgs, char_msgs);
    IDirectInputDevice8_Unacquire(kb);
    IDirectInputDevice8_SetCooperativeLevel(kb, win, DISCL_NONEXCLUSIVE | DISCL_FOREGROUND);
    acquire(kb);

    /* 8: another window takes the foreground: the device is lost. */
    act_msgs = 0;
    printf("READY 8\n");
    for (r = DI_OK, t = GetTickCount(); SUCCEEDED(r) && GetTickCount() - t < 15000; pump(5))
        r = IDirectInputDevice8_GetDeviceState(kb, sizeof keys, keys);
    printf("lost: 0x%lx\n", r);
    printf("then: 0x%lx\n", IDirectInputDevice8_GetDeviceState(kb, sizeof keys, keys));
    printf("acquire behind it: 0x%lx\n", IDirectInputDevice8_Acquire(kb));

    /* 9: in the background, keys still come if asked for. */
    IDirectInputDevice8_SetCooperativeLevel(kb, win, DISCL_NONEXCLUSIVE | DISCL_BACKGROUND);
    printf("acquire in the background: 0x%lx\n", IDirectInputDevice8_Acquire(kb));
    printf("READY 9\n");
    drain(kb, 0, DIK_F9);
    printf("done\n");
    IDirectInputDevice8_Release(kb);
    IDirectInputDevice8_Release(ms);
    IDirectInputDevice8_Release(ms2);
    IDirectInput8_Release(di);
    return 0;
}
