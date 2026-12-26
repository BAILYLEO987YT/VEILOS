// Windows made maximized (WS_MAXIMIZE), hidden and not. Chromium makes its
// window hidden so when it starts maximized, sends itself SC_MAXIMIZE while
// it's still being set up, and must not be shown or activated by that.
// No C runtime and no SDK, so it builds anywhere with clang (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef unsigned short U16;
typedef void *H;
typedef struct { int l, t, r, b; } RECT;
typedef struct { U32 length, flags, show; int min[2], max[2]; RECT normal; } PLACEMENT;
typedef long long (*PROC)(H, U32, U64, long long);
typedef struct { U32 style; PROC proc; int cls, wnd; H inst, icon, cursor, brush; const U16 *menu, *name; } CLASS;
#define IMP __declspec(dllimport)
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP H GetModuleHandleW(const U16 *);
IMP U16 RegisterClassW(const CLASS *);
IMP H CreateWindowExW(U32, const U16 *, const U16 *, U32, int, int, int, int, H, H, H, void *);
IMP long long DefWindowProcW(H, U32, U64, long long);
IMP int DestroyWindow(H);
IMP int ShowWindow(H, int);
IMP int IsZoomed(H);
IMP int IsWindowVisible(H);
IMP H GetActiveWindow(void);
IMP int GetWindowRect(H, RECT *);
IMP int GetWindowPlacement(H, PLACEMENT *);
IMP int SetWindowPlacement(H, const PLACEMENT *);
IMP int GetWindowLongW(H, int);
IMP long long SendMessageW(H, U32, U64, long long);

#define OVERLAPPEDWINDOW 0x00CF0000
#define MAXIMIZE 0x01000000
#define VISIBLE 0x10000000
#define WM_SYSCOMMAND 0x112
#define SC_MAXIMIZE 0xF030

static int failed, activated, client_w;

static void out(const char *s) {
    U32 n = 0, w;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &w, 0);
}
static void number(int v) {
    char b[16], *p = b + 15;
    unsigned u = v < 0 ? -v : v;
    *p = 0;
    do *--p = '0' + u % 10; while (u /= 10);
    if (v < 0) *--p = '-';
    out(p), out(" ");
}
static void check(const char *what, int ok) {
    if (ok) return;
    failed++;
    out("FAIL "), out(what), out("\n");
}
static void rect_is(const char *what, RECT r, int l, int t, int rr, int b) {
    if (r.l == l && r.t == t && r.r == rr && r.b == b) return;
    check(what, 0);
    out("  "), number(r.l), number(r.t), number(r.r), number(r.b), out("\n");
}
static long long proc(H h, U32 m, U64 w, long long l) {
    if (m == 6 && (w & 0xFFFF)) activated++;
    if (m == 5) client_w = l & 0xFFFF;
    return DefWindowProcW(h, m, w, l);
}
static H make(U32 style) {
    activated = client_w = 0;
    return CreateWindowExW(0, L"max1", L"max1", OVERLAPPEDWINDOW | style, 100, 100, 500, 400, 0, 0, GetModuleHandleW(0), 0);
}
static RECT at(H h) { RECT r = {0}; GetWindowRect(h, &r); return r; }
static PLACEMENT place(H h) { PLACEMENT p = {sizeof p}; GetWindowPlacement(h, &p); return p; }

void start(void) {
    CLASS c = {0};
    c.proc = proc, c.name = L"max1", c.inst = GetModuleHandleW(0);
    RegisterClassW(&c);

    // Made hidden. (Its own place can be a tile: Settings, tiling.)
    H h = make(MAXIMIZE);
    check("made: maximized", IsZoomed(h));
    check("made: its style says so", GetWindowLongW(h, -16) & MAXIMIZE);
    check("made: hidden", !IsWindowVisible(h));
    check("made: not activated", !activated && GetActiveWindow() != h);
    RECT big = at(h);
    check("made: as large as the screen", big.r - big.l > 900 && big.b - big.t > 600);
    check("made: told its size", client_w > 900);
    check("made: has a smaller place of its own", place(h).normal.r - place(h).normal.l < 800);

    SendMessageW(h, WM_SYSCOMMAND, SC_MAXIMIZE, 0);
    check("SC_MAXIMIZE: still hidden", !IsWindowVisible(h));
    check("SC_MAXIMIZE: not activated", !activated && GetActiveWindow() != h);
    check("SC_MAXIMIZE: still maximized", IsZoomed(h));

    PLACEMENT p = place(h);
    p.show = 3;
    p.normal = (RECT){120, 130, 720, 530};
    SetWindowPlacement(h, &p);
    check("placed: shown", IsWindowVisible(h));
    check("placed: activated", activated == 1 && GetActiveWindow() == h);
    check("placed: maximized", IsZoomed(h));
    rect_is("placed: as large as before", at(h), big.l, big.t, big.r, big.b);
    rect_is("placed: its own place", place(h).normal, 120, 130, 720, 530);
    ShowWindow(h, 0);
    ShowWindow(h, 5);
    check("hidden and shown: maximized", IsZoomed(h));
    rect_is("hidden and shown: as large", at(h), big.l, big.t, big.r, big.b);
    ShowWindow(h, 9);
    check("restored", !IsZoomed(h) && !(GetWindowLongW(h, -16) & MAXIMIZE));
    rect_is("restored: its own place", at(h), 120, 130, 720, 530);
    SendMessageW(h, WM_SYSCOMMAND, SC_MAXIMIZE, 0);
    check("SC_MAXIMIZE: maximized again", IsZoomed(h));
    rect_is("SC_MAXIMIZE: as large", at(h), big.l, big.t, big.r, big.b);
    DestroyWindow(h);

    // Made hidden, then shown each way.
    h = make(MAXIMIZE);
    ShowWindow(h, 5); // SW_SHOW
    check("SW_SHOW: maximized", IsWindowVisible(h) && IsZoomed(h));
    rect_is("SW_SHOW: as large", at(h), big.l, big.t, big.r, big.b);
    DestroyWindow(h);
    h = make(MAXIMIZE);
    ShowWindow(h, 1); // SW_SHOWNORMAL
    check("SW_SHOWNORMAL: not maximized", IsWindowVisible(h) && !IsZoomed(h));
    check("SW_SHOWNORMAL: at a smaller place of its own", at(h).r - at(h).l < 800);
    DestroyWindow(h);

    // Made shown.
    h = make(MAXIMIZE | VISIBLE);
    check("made shown: maximized", IsWindowVisible(h) && IsZoomed(h) && activated == 1);
    rect_is("made shown: as large", at(h), big.l, big.t, big.r, big.b);
    DestroyWindow(h);

    // An ordinary one that's hidden is shown by it.
    h = make(0);
    check("ordinary: not maximized", !IsZoomed(h));
    SendMessageW(h, WM_SYSCOMMAND, SC_MAXIMIZE, 0);
    check("ordinary: SC_MAXIMIZE shows it", IsWindowVisible(h) && IsZoomed(h));
    DestroyWindow(h);

    out(failed ? "max1: FAILED\n" : "max1: all passed\n");
    ExitProcess(failed);
}
