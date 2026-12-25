/* What the G6 tests (gl4, gl5, gl6) share: a window with an OpenGL context,
 * the functions past GL 1.1, and the comparison of panels with a reference
 * image (a PPM recorded with Mesa's llvmpipe, build.sh).
 *
 *   glN                compare with glN.ref next to the program
 *   glN record FILE    write what this OpenGL draws as FILE
 *   glN stats          as glN, with each panel's differences counted
 *   glN save FILE      as glN, and write the image too
 *   glN only P         draw panel P only (with stats)
 *
 * Tolerance: a panel may have PANEL_BAD of its pixels (3%) off by more than
 * PANEL_OFF (6 of 255) in any channel. Edge pixels of triangles, whose
 * vertices round to subpixels by each implementation's own arithmetic, and
 * texels chosen at exact boundaries account for those; a panel may have a
 * tighter limit of its own where it has no such pixels.
 */
#include <windows.h>
#include <GL/gl.h>
#include <GL/glext.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define P 96
#define PANEL_OFF 6
#define PANEL_BAD 0.03

typedef struct { const char *name; void (*draw)(void); double bad; } Panel;

static HWND wnd;
static HDC dc;
static HGLRC rc;
static int cols, W, H;
static int cur_x, cur_y;

static void *need(const char *n)
{
    void *p = (void *)wglGetProcAddress(n);
    if (!p) { printf("missing: %s\n", n); exit(2); }
    return p;
}

typedef HGLRC (WINAPI *CREATE)(HDC, HGLRC, const int *);

/* A context: version 0 what wglCreateContext gives, else that version (and
 * WGL_CONTEXT_PROFILE_MASK_ARB value `profile`). */
static int start(int major, int minor, int profile, int w, int h)
{
    static const PIXELFORMATDESCRIPTOR pfd = {
        sizeof pfd, 1, PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER, PFD_TYPE_RGBA, 32,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 24, 8, 0, PFD_MAIN_PLANE, 0, 0, 0, 0 };
    WNDCLASSA wc;
    memset(&wc, 0, sizeof wc);
    wc.style = CS_OWNDC;
    wc.lpfnWndProc = DefWindowProcA;
    wc.hInstance = GetModuleHandleA(NULL);
    wc.lpszClassName = "glt";
    RegisterClassA(&wc);
    wnd = CreateWindowExA(0, "glt", "glt", WS_POPUP | WS_VISIBLE, 0, 0, w, h, NULL, NULL, wc.hInstance, NULL);
    dc = GetDC(wnd);
    if (!SetPixelFormat(dc, ChoosePixelFormat(dc, &pfd), &pfd)) return 0;
    rc = wglCreateContext(dc);
    if (!rc || !wglMakeCurrent(dc, rc)) return 0;
    if (major) {
        int a[] = { 0x2091, major, 0x2092, minor, 0x9126, profile, 0 };
        CREATE create = (CREATE)need("wglCreateContextAttribsARB");
        HGLRC n;
        if (!profile) a[4] = 0;
        n = create(dc, 0, a);
        if (!n) return 0;
        wglMakeCurrent(dc, n);
        wglDeleteContext(rc);
        rc = n;
    }
    return 1;
}

static unsigned char *load_ppm(const char *name, int w, int h)
{
    FILE *f = fopen(name, "rb");
    int a, b;
    unsigned char *p;
    if (!f) return NULL;
    if (fscanf(f, "P6 %d %d 255", &a, &b) != 2 || a != w || b != h) { fclose(f); return NULL; }
    fgetc(f);
    p = malloc(w * h * 3);
    if (fread(p, 3, w * h, f) != (size_t)(w * h)) { free(p); p = NULL; }
    fclose(f);
    return p;
}

static void save_ppm(const char *name, const unsigned char *p, int w, int h)
{
    FILE *f = fopen(name, "wb");
    if (!f) return;
    fprintf(f, "P6\n%d %d\n255\n", w, h);
    fwrite(p, 3, w * h, f);
    fclose(f);
}

/* Draw the panels and compare: `begin` readies panel n at window x, y. */
static int run(int argc, char **argv, const char *ref, Panel *panels, int n, int per_row, void (*begin)(int, int, int), void (*finish)(unsigned char *))
{
    const char *mode = argc > 1 ? argv[1] : "";
    int stats = !strcmp(mode, "stats") || !strcmp(mode, "only") || !strcmp(mode, "save"), only = !strcmp(mode, "only") && argc > 2 ? atoi(argv[2]) : -1;
    unsigned char *px, *up, *r;
    int i, x, y, failed = 0;
    cols = per_row;
    W = per_row * P;
    H = (n + per_row - 1) / per_row * P;
    {
        RECT c;
        GetClientRect(wnd, &c);
        if (c.right < W || c.bottom < H) { printf("the window is %ldx%ld, not %dx%d\n", c.right, c.bottom, W, H); return 2; }
    }
    for (i = 0; i < n; i++) {
        GLenum e;
        if (only >= 0 && i != only) continue;
        cur_x = i % cols * P;
        cur_y = i / cols * P;
        begin(i, cur_x, cur_y);
        panels[i].draw();
        e = glGetError();
        if (e) printf("panel %d (%s): error 0x%x\n", i, panels[i].name, e);
    }
    px = malloc(W * H * 3);
    up = malloc(W * H * 3);
    memset(up, 0, W * H * 3);
    finish(up);
    /* Bottom row first from GL, top first in the file. */
    for (y = 0; y < H; y++) memcpy(px + y * W * 3, up + (H - 1 - y) * W * 3, W * 3);
    if (!strcmp(mode, "record") && argc > 2) { save_ppm(argv[2], px, W, H); return 0; }
    if (!strcmp(mode, "save") && argc > 2) save_ppm(argv[2], px, W, H);
    r = load_ppm(ref, W, H);
    if (!r) { printf("no reference\n"); return 2; }
    for (i = 0; i < n; i++) {
        int bad = 0, most = 0, some = 0;
        double limit = panels[i].bad ? panels[i].bad : PANEL_BAD;
        if (only >= 0 && i != only) continue;
        for (y = 0; y < P; y++)
            for (x = 0; x < P; x++) {
                int k, d = 0, at = ((H - 1 - (i / cols * P + y)) * W + i % cols * P + x) * 3;
                for (k = 0; k < 3; k++) { int e = abs(px[at + k] - r[at + k]); if (e > d) d = e; }
                if (d > 0) some++;
                if (d > PANEL_OFF) bad++;
                if (d > most) most = d;
            }
        printf("panel %d (%s): %s\n", i, panels[i].name, bad <= (int)(P * P * limit) ? "ok" : "DIFFERENT");
        if (stats) printf("  %d pixels differ, %d by more than %d, largest difference %d\n", some, bad, PANEL_OFF, most);
        failed |= bad > (int)(P * P * limit);
    }
    return failed;
}

static const char *beside(char *buf, const char *argv0, const char *name)
{
    char *s;
    strcpy(buf, argv0);
    s = strrchr(buf, '\\');
    if (!s) s = strrchr(buf, '/');
    strcpy(s ? s + 1 : buf, name);
    return buf;
}
