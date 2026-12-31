/* veil_app.h: short forms of what nearly every app does, over veil.h:
 * windows, script variables, events, whole files, time, and drawing into a
 * canvas (shapes, sprites and text, for games, editors and charts).
 *
 * `veilpack build` links it in (sdk/lib/veil_app.c); what an app doesn't use
 * is left out. Everything here can be done with veil.h alone, and the two mix
 * freely: a window opened here is an ordinary VeilHandle.
 *
 * Text is UTF-8 and NUL-terminated. Colours are 0xAARRGGBB: VA_RGB(255,0,0)
 * or 0xffff0000 is red; the top byte is opacity (ff: solid). */
#ifndef VEIL_APP_H
#define VEIL_APP_H

#include "veil.h"
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ---------- the window (ui.script in veil.toml) ---------- */

/* Opens a window with the scripts `ui` names in veil.toml. `title` 0 or "":
 * the app's name. 0 if it can't (what went wrong is printed). */
VeilHandle va_open(const char *title, int width, int height);

/* Set the script variable `name`; what the script shows of it updates by
 * itself. Its type in the script must be int, float, bool or string. */
void va_set_int(VeilHandle win, const char *name, int64_t value);
void va_set_float(VeilHandle win, const char *name, double value);
void va_set_bool(VeilHandle win, const char *name, int value);
void va_set_text(VeilHandle win, const char *name, const char *text);
/* The same with a printf format (cut at 1023 bytes). */
void va_set_textf(VeilHandle win, const char *name, const char *format, ...) __attribute__((format(printf, 3, 4)));

/* Waits up to `timeout_ms` (0: not at all; -1: for ever) for the next event.
 * 1: there is one in *ev; 0: none came; -1: the window is gone. Script
 * errors are printed as they pass. */
int va_next(VeilHandle win, VeilUiEvent *ev, int timeout_ms);

/* Is it emit("name", ...) from the script? */
int va_emitted(const VeilUiEvent *ev, const char *name);
/* The key's name if it is a key without a character ("left", "up", "f5",
 * "delete"...), or a character key by itself ("a", " ", "enter", "backspace",
 * "escape", "tab"). */
int va_key(const VeilUiEvent *ev, const char *name);
/* The character typed (a Unicode code point), or 0: Enter is '\n',
 * Backspace '\b', Escape 27. */
uint32_t va_char(const VeilUiEvent *ev);
/* Is it for the canvas or field with this id? */
int va_id(const VeilUiEvent *ev, const char *id);
/* An emitted string, or a field's text, NUL-terminated (in ev). */
const char *va_text_of(VeilUiEvent *ev);

/* ---------- files (files.read, files.write) ---------- */

/* The whole file, with a NUL after it; free() it. 0 if it can't be read
 * (veil_last_error() in stdio.h says why). `size` may be 0. */
char *va_read_file(const char *path, size_t *size);
/* Makes or replaces the file. VEIL_OK, or an error below 0. */
VeilStatus va_write_file(const char *path, const void *data, size_t size);
/* A status's name, "VEIL_NOT_FOUND". */
const char *va_error(VeilStatus s);

/* ---------- time ---------- */

/* Milliseconds since the computer started. */
uint64_t va_now_ms(void);
/* Sleeps. Prefer va_next's timeout in a window's loop. */
void va_sleep_ms(uint32_t ms);

/* ---------- drawing into an element.canvas ---------- */

typedef struct VaCanvas {
    uint32_t *px; /* width * height pixels, rows top to bottom, 0xAARRGGBB */
    int width, height;
} VaCanvas;

#define VA_RGB(r, g, b) (0xff000000u | (uint32_t)(r) << 16 | (uint32_t)(g) << 8 | (uint32_t)(b))
#define VA_RGBA(r, g, b, a) ((uint32_t)(a) << 24 | (uint32_t)(r) << 16 | (uint32_t)(g) << 8 | (uint32_t)(b))

/* Makes the canvas this size (its picture is lost). Call it for each
 * VEIL_UI_EVENT_CANVAS with ev.width and ev.height. 0 if there's no memory.
 * Start with a zeroed VaCanvas. */
int va_resize(VaCanvas *c, int width, int height);
void va_clear(VaCanvas *c, uint32_t color);
/* All of these are cut to the canvas and mix with it where the colour isn't
 * solid. */
void va_rect(VaCanvas *c, int x, int y, int w, int h, uint32_t color);
void va_frame(VaCanvas *c, int x, int y, int w, int h, int thickness, uint32_t color);
void va_circle(VaCanvas *c, int cx, int cy, int radius, uint32_t color);
void va_line(VaCanvas *c, int x0, int y0, int x1, int y1, uint32_t color);
/* A picture of w * h pixels, each drawn as a square of `scale` pixels. */
void va_sprite(VaCanvas *c, int x, int y, const uint32_t *px, int w, int h, int scale);

/* Text in a fixed-width font: each character is VA_CHAR_W wide and a line
 * VA_CHAR_H high, times `scale`. x, y is its top-left. ASCII and Western
 * European letters; others are shown as a box. '\n' starts a new line. */
#define VA_CHAR_W 9
#define VA_CHAR_H 19
void va_text(VaCanvas *c, int x, int y, int scale, uint32_t color, const char *text);
/* The first `n` bytes of `text`. */
void va_text_n(VaCanvas *c, int x, int y, int scale, uint32_t color, const char *text, size_t n);
void va_textf(VaCanvas *c, int x, int y, int scale, uint32_t color, const char *format, ...) __attribute__((format(printf, 6, 7)));

/* Shows it in the canvas element with this id. */
VeilStatus va_show(VeilHandle win, const char *canvas_id, const VaCanvas *c);

#ifdef __cplusplus
}
#endif

#endif /* VEIL_APP_H */
