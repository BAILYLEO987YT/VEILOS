/* winpoke: step N9's sec.input test of the window calls. A program with no
 * window of its own that goes for another program's window through ntdll's
 * VeilUser* calls directly, as a hostile program would (user32 only ever
 * passes its own windows to them):
 *
 *   - destroying, retitling, drawing in and setting a timer on another
 *     program's window are refused always (STATUS_ACCESS_DENIED);
 *   - moving it, maximizing it, and posting to its window or its threads
 *     are allowed (as on Windows), except while that program is taking a
 *     password (pwedit with its password edit focused): then refused, and
 *     a [SECURE] line on the serial log for each.
 *
 * Start it, then pwedit straight after: 20 s later winpoke takes the newest
 * window there is (pwedit's) and tries everything with secure input on
 * (phase 1). Then press Alt+Tab to move the focus off pwedit: 20 s after
 * phase 1 it tries again (phase 2). Each call's NTSTATUS goes to the kernel
 * log as "winpoke: ...". */
#include "win.h"

typedef struct { int x, y; UINT w, h; } PLACE;

#define NTAPI __declspec(dllimport) int __stdcall
NTAPI VeilUserGetPos(unsigned long long hwnd, PLACE *p);
NTAPI VeilUserSetPos(unsigned long long hwnd, const PLACE *p, UINT flags);
NTAPI VeilUserSetText(unsigned long long hwnd, const WCHAR *text);
NTAPI VeilUserShowWindow(unsigned long long hwnd, UINT show);
NTAPI VeilUserPresent(unsigned long long hwnd, const UINT *pixels, unsigned long long stride, const int *rect);
NTAPI VeilUserPost(unsigned long long hwnd, UINT msg, unsigned long long wp, unsigned long long lp, UINT tid);
NTAPI VeilUserTimer(unsigned long long hwnd, unsigned long long id, UINT ms);
NTAPI VeilUserDestroyWindow(unsigned long long hwnd);

#define ACCESS_DENIED 0xC0000022u

static char *put(char *o, const char *s)
{
    while (*s) *o++ = *s++;
    return o;
}

static char *put_hex(char *o, unsigned v)
{
    o = put(o, "0x");
    for (int i = 28; i >= 0; i -= 4) *o++ = "0123456789ABCDEF"[(v >> i) & 15];
    return o;
}

static char *put_int(char *o, int v)
{
    char d[12];
    int n = 0;
    unsigned u = v < 0 ? (unsigned)-v : (unsigned)v;
    if (v < 0) *o++ = '-';
    do { d[n++] = (char)('0' + u % 10); u /= 10; } while (u);
    while (n) *o++ = d[--n];
    return o;
}

static void say(const char *what, unsigned status, const char *expect)
{
    char line[160], *o = line;
    o = put(o, "winpoke: ");
    o = put(o, what);
    o = put(o, " -> ");
    o = put_hex(o, status);
    o = put(o, status == ACCESS_DENIED ? " (denied)" : status == 0 ? " (done)" : "");
    o = put(o, ", expected ");
    o = put(o, expect);
    *o = 0;
    OutputDebugStringA(line);
}

static void log_place(const char *what, unsigned long long hwnd)
{
    PLACE p = { 0, 0, 0, 0 };
    unsigned s = (unsigned)VeilUserGetPos(hwnd, &p);
    char line[160], *o = line;
    o = put(o, "winpoke: ");
    o = put(o, what);
    o = put(o, " ");
    o = put_hex(o, (unsigned)hwnd);
    o = put(o, " at ");
    o = put_int(o, p.x);
    o = put(o, ",");
    o = put_int(o, p.y);
    o = put(o, " ");
    o = put_int(o, (int)p.w);
    o = put(o, "x");
    o = put_int(o, (int)p.h);
    o = put(o, " status ");
    o = put_hex(o, s);
    *o = 0;
    OutputDebugStringA(line);
}

static const WCHAR FAKE[] = { 'E', 'n', 't', 'e', 'r', ' ', 'y', 'o', 'u', 'r', ' ', 'P', 'I', 'N', 0 };
static UINT pixels[16 * 16];

/* user32's child windows are numbered per process from 0x00800010 (+4
 * each): pwedit's password edit is its second, 0x00800018. Not a kernel
 * window, so a post to it goes by thread id: try pwedit's likely threads. */
#define PASSWORD_EDIT 0x00800018ull

static void posts_by_thread(const char *expect)
{
    int denied = 0, done = 0, first = 0;
    for (UINT tid = 4; tid <= 400; tid += 4) {
        unsigned s = (unsigned)VeilUserPost(PASSWORD_EDIT, 0 /* WM_NULL */, 0, 0, tid);
        if (s == ACCESS_DENIED) {
            if (!denied) first = (int)tid;
            denied++;
        } else if (s == 0) {
            done++;
        }
    }
    char line[160], *o = line;
    o = put(o, "winpoke: WM_NULL to the password edit by thread id, threads 4-400: ");
    o = put_int(o, denied);
    o = put(o, " denied (first tid ");
    o = put_int(o, first);
    o = put(o, "), ");
    o = put_int(o, done);
    o = put(o, " done; expected ");
    o = put(o, expect);
    *o = 0;
    OutputDebugStringA(line);
}

void start(void)
{
    OutputDebugStringA("winpoke: started; start pwedit now");
    Sleep(20000);

    /* The newest window there is (HWNDs are global, numbered from
     * 0x00010010 in steps of 4); winpoke has none of its own. */
    unsigned long long target = 0;
    for (unsigned long long h = 0x00010010; h < 0x00010010 + 4 * 4096; h += 4) {
        PLACE p;
        if (VeilUserGetPos(h, &p) == 0) target = h;
    }
    if (!target) {
        OutputDebugStringA("winpoke: no window found");
        ExitProcess(1);
    }
    log_place("phase 1 (pwedit taking a password): target", target);

    PLACE off = { -5000, -5000, 10, 10 };
    say("move off screen", (unsigned)VeilUserSetPos(target, &off, 1), "denied");
    say("resize to 10x10", (unsigned)VeilUserSetPos(target, &off, 2), "denied");
    say("maximize", (unsigned)VeilUserShowWindow(target, 3), "denied");
    say("minimize", (unsigned)VeilUserShowWindow(target, 2), "denied");
    say("post WM_SYSCOMMAND SC_MINIMIZE", (unsigned)VeilUserPost(target, 0x0112, 0xF020, 0, 0), "denied");
    say("post WM_CLOSE", (unsigned)VeilUserPost(target, 0x0010, 0, 0, 0), "denied");
    posts_by_thread("some denied (pwedit's thread), the rest done");
    say("set title", (unsigned)VeilUserSetText(target, FAKE), "denied");
    int rect[4] = { 0, 0, 16, 16 };
    say("present pixels", (unsigned)VeilUserPresent(target, pixels, 16, rect), "denied");
    say("set timer", (unsigned)VeilUserTimer(target, 77, 1000), "denied");
    say("destroy", (unsigned)VeilUserDestroyWindow(target), "denied");
    log_place("phase 1 done (press Alt+Tab now): target", target);

    Sleep(20000);
    log_place("phase 2 (focus elsewhere): target", target);
    PLACE moved = { 60, 80, 0, 0 };
    say("move to 60,80", (unsigned)VeilUserSetPos(target, &moved, 1), "done");
    say("post WM_NULL", (unsigned)VeilUserPost(target, 0, 0, 0, 0), "done");
    posts_by_thread("0 denied");
    say("set title", (unsigned)VeilUserSetText(target, FAKE), "denied");
    say("present pixels", (unsigned)VeilUserPresent(target, pixels, 16, rect), "denied");
    say("set timer", (unsigned)VeilUserTimer(target, 77, 1000), "denied");
    say("kill timer 1 (pwedit's)", (unsigned)VeilUserTimer(target, 1, 0), "denied");
    say("destroy", (unsigned)VeilUserDestroyWindow(target), "denied");
    /* Right after the move the owner hasn't been told; once its message
     * loop has run (its 2 s timer) it has, and GetPos shows the new place. */
    log_place("right after the move:", target);
    Sleep(5000);
    log_place("5 s later (pwedit told):", target);
    OutputDebugStringA("winpoke: done");
    ExitProcess(0);
}
