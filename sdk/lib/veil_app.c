/* veil_app.h's functions (text is in veil_text.c, sound in veil_sound.c). `veilpack build` compiles this into every C and
 * C++ app; the linker leaves out what the app doesn't use. */
#include "veil_app.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

void veil_set_last_error(long long s); /* veil_libc.c */

const char *va_error(VeilStatus s) {
    static const char *const names[] = {
        "VEIL_OK", "VEIL_INVALID_ARGUMENT", "VEIL_BAD_POINTER", "VEIL_NOT_IMPLEMENTED", "VEIL_UNKNOWN_CALL",
        "VEIL_DENIED", "VEIL_NOT_FOUND", "VEIL_NO_MEMORY", "VEIL_TOO_SMALL", "VEIL_IO_ERROR", "VEIL_ALREADY_EXISTS",
        "VEIL_BAD_HANDLE", "VEIL_IS_FOLDER", "VEIL_BUSY", "VEIL_TIMEOUT", "VEIL_RUN_LOCALLY", "VEIL_GONE",
        "VEIL_BROKEN", "VEIL_REFUSED", "VEIL_UNREACHABLE", "VEIL_IN_USE", "VEIL_RESET", "VEIL_NOT_CONNECTED",
        "VEIL_DAMAGED",
    };
    if (s >= 0) return names[0];
    return -s < (VeilStatus)(sizeof names / sizeof *names) ? names[-s] : "an unknown error";
}

/* ---------- the window ---------- */

VeilHandle va_open(const char *title, int width, int height) {
    if (!title) title = "";
    /* KEY_DOWN and KEY_UP, where VEILOS has them: an older one refuses. */
    uint32_t abi = 0;
    veil_sys_version(&abi);
    VeilWindowSpec spec = { sizeof spec, abi >= 0x1000f ? VEIL_WINDOW_KEYS : 0, (uint32_t)width, (uint32_t)height, title, strlen(title) };
    VeilHandle win = 0;
    VeilStatus s = veil_ui_open(&spec, &win);
    if (s < 0) {
        printf("The window didn't open: %s%s\n", va_error(s), s == VEIL_DENIED ? " (is ui.script in veil.toml's abilities?)" : "");
        return 0;
    }
    return win;
}

static void set(VeilHandle win, const char *name, const VeilValue *v) {
    VeilStatus s = veil_ui_set(win, name, strlen(name), v);
    if (s < 0) printf("Setting %s failed: %s\n", name, va_error(s));
}
void va_set_int(VeilHandle win, const char *name, int64_t value) {
    VeilValue v = { VEIL_VALUE_INT, 0, value, 0, 0, 0 };
    set(win, name, &v);
}
void va_set_float(VeilHandle win, const char *name, double value) {
    VeilValue v = { VEIL_VALUE_FLOAT, 0, 0, value, 0, 0 };
    set(win, name, &v);
}
void va_set_bool(VeilHandle win, const char *name, int value) {
    VeilValue v = { VEIL_VALUE_BOOL, 0, value != 0, 0, 0, 0 };
    set(win, name, &v);
}
void va_set_text(VeilHandle win, const char *name, const char *text) {
    VeilValue v = { VEIL_VALUE_STRING, 0, 0, 0, text, strlen(text) };
    set(win, name, &v);
}
void va_set_textf(VeilHandle win, const char *name, const char *format, ...) {
    char text[1024];
    va_list args;
    va_start(args, format);
    vsnprintf(text, sizeof text, format, args);
    va_end(args);
    va_set_text(win, name, text);
}

/* The keys that are down, by name. */
static struct { char name[16]; } held[24];

static int held_at(const char *name, size_t n) {
    for (int i = 0; i < (int)(sizeof held / sizeof *held); i++)
        if (strlen(held[i].name) == n && !memcmp(held[i].name, name, n)) return i;
    return -1;
}

static void follow_keys(const VeilUiEvent *ev) {
    /* A KEY_UP may be among what was lost; one still down comes again. */
    if (ev->flags & VEIL_UI_EVENT_LOST) memset(held, 0, sizeof held);
    if (!ev->name_len || ev->name_len >= sizeof held[0].name) return;
    int i = held_at(ev->name, ev->name_len);
    if (ev->kind == VEIL_UI_EVENT_KEY_UP && i >= 0) held[i].name[0] = 0;
    if (ev->kind == VEIL_UI_EVENT_KEY_DOWN && i < 0 && (i = held_at("", 0)) >= 0) {
        memcpy(held[i].name, ev->name, ev->name_len);
        held[i].name[ev->name_len] = 0;
    }
}

int va_held(const char *key) { return *key && held_at(key, strlen(key)) >= 0; }

int va_next(VeilHandle win, VeilUiEvent *ev, int timeout_ms) {
    ev->size = sizeof *ev;
    VeilStatus s = veil_ui_next_event(win, ev, timeout_ms < 0 ? VEIL_WAIT_FOREVER : (uint64_t)timeout_ms);
    if (s == VEIL_TIMEOUT) return 0;
    if (s < 0) return -1;
    follow_keys(ev);
    if (ev->kind == VEIL_UI_EVENT_ERROR) printf("ui: %.*s\n", (int)ev->text_len, ev->text);
    return 1;
}

static int named(const VeilUiEvent *ev, const char *name) {
    size_t n = strlen(name);
    return ev->name_len == n && !memcmp(ev->name, name, n);
}

int va_emitted(const VeilUiEvent *ev, const char *name) { return ev->kind == VEIL_UI_EVENT_EMIT && named(ev, name); }

int va_id(const VeilUiEvent *ev, const char *id) {
    return (ev->kind == VEIL_UI_EVENT_CANVAS || ev->kind == VEIL_UI_EVENT_POINTER || ev->kind == VEIL_UI_EVENT_FIELD) && named(ev, id);
}

uint32_t va_char(const VeilUiEvent *ev) {
    if (ev->kind != VEIL_UI_EVENT_KEY || !ev->text_len) return 0;
    return ev->int_value == '\r' ? '\n' : (uint32_t)ev->int_value;
}

int va_key(const VeilUiEvent *ev, const char *name) {
    if (ev->kind != VEIL_UI_EVENT_KEY) return 0;
    if (ev->name_len) return named(ev, name);
    uint32_t c = va_char(ev);
    if (name[0] && !name[1]) return c == (unsigned char)name[0];
    if (!strcmp(name, "enter")) return c == '\n';
    if (!strcmp(name, "backspace")) return c == '\b';
    if (!strcmp(name, "escape")) return c == 27;
    if (!strcmp(name, "delete")) return c == 127;
    return !strcmp(name, "tab") && c == '\t';
}

int va_shift(const VeilUiEvent *ev) { return (ev->flags & VEIL_UI_EVENT_SHIFT) != 0; }
int va_ctrl(const VeilUiEvent *ev) { return (ev->flags & VEIL_UI_EVENT_CTRL) != 0; }
int va_alt(const VeilUiEvent *ev) { return (ev->flags & VEIL_UI_EVENT_ALT) != 0; }

int va_pressed(const VeilUiEvent *ev, const char *key) {
    return ev->kind == VEIL_UI_EVENT_KEY_DOWN && !(ev->flags & VEIL_UI_EVENT_REPEAT) && named(ev, key);
}
int va_released(const VeilUiEvent *ev, const char *key) { return ev->kind == VEIL_UI_EVENT_KEY_UP && named(ev, key); }

int va_shortcut(const VeilUiEvent *ev, const char *keys) {
    if (ev->kind != VEIL_UI_EVENT_KEY_DOWN) return 0;
    static const struct { const char *name; uint32_t flag; } with[] = {
        { "ctrl+", VEIL_UI_EVENT_CTRL }, { "shift+", VEIL_UI_EVENT_SHIFT }, { "alt+", VEIL_UI_EVENT_ALT },
    };
    uint32_t want = 0;
    for (int i = 0; i < 3;) {
        size_t n = strlen(with[i].name);
        if (strncmp(keys, with[i].name, n)) i++;
        else want |= with[i].flag, keys += n, i = 0;
    }
    return (ev->flags & (VEIL_UI_EVENT_CTRL | VEIL_UI_EVENT_SHIFT | VEIL_UI_EVENT_ALT)) == want && named(ev, keys);
}

const char *va_text_of(VeilUiEvent *ev) {
    uint32_t n = ev->text_len < sizeof ev->text ? ev->text_len : (uint32_t)sizeof ev->text - 1;
    ev->text[n] = 0;
    return ev->text;
}

/* ---------- files and time ---------- */

char *va_read_file(const char *path, size_t *size) {
    FILE *f = fopen(path, "r");
    if (!f) return 0;
    size_t have = 0, room = 4096;
    char *data = malloc(room);
    while (data) {
        have += fread(data + have, 1, room - 1 - have, f);
        if (have < room - 1) break;
        char *more = realloc(data, room *= 2);
        if (!more) free(data);
        data = more;
    }
    if (ferror(f)) {
        free(data);
        data = 0;
    }
    fclose(f);
    if (data) data[have] = 0;
    if (size) *size = data ? have : 0;
    return data;
}

VeilStatus va_write_file(const char *path, const void *data, size_t size) {
    VeilHandle f;
    VeilStatus s = veil_file_open(path, strlen(path), VEIL_OPEN_WRITE | VEIL_OPEN_CREATE | VEIL_OPEN_TRUNCATE, &f);
    if (s < 0) return s;
    for (size_t at = 0; at < size;) {
        uint64_t n = 0;
        s = veil_file_write(f, at, (const char *)data + at, size - at, &n);
        if (s >= 0 && !n) s = VEIL_IO_ERROR;
        if (s < 0) break;
        at += n;
    }
    VeilStatus c = veil_file_close(f);
    return s < 0 ? s : c < 0 ? c : VEIL_OK;
}

VeilFileEntry *va_list_folder(const char *path, int *count) {
    size_t have = 0, room = 32;
    *count = 0;
    if (!*path) path = ".";
    VeilFileEntry *all = malloc(room * sizeof *all);
    while (all) {
        all[have].size = sizeof *all;
        VeilStatus n = veil_file_list(path, strlen(path), have, all + have, room - have);
        if (n < 0) {
            veil_set_last_error(n);
            free(all);
            return 0;
        }
        have += (size_t)n;
        if (have < room) break;
        VeilFileEntry *more = realloc(all, (room *= 2) * sizeof *all);
        if (!more) free(all);
        all = more;
    }
    if (!all) veil_set_last_error(VEIL_NO_MEMORY);
    else *count = (int)have;
    return all;
}

char *va_clipboard_text(void) {
    uint64_t n = 0;
    /* Again if what is on it changed in between. */
    for (int tries = 0; tries < 4; tries++) {
        uint64_t room = n;
        char *text = malloc(room + 1);
        if (!text) return 0;
        VeilStatus s = veil_clipboard_get(text, room, &n);
        if (s >= 0 && n) {
            text[n] = 0;
            return text;
        }
        free(text);
        if (s != VEIL_TOO_SMALL) return 0;
    }
    return 0;
}

VeilStatus va_copy_text(const char *text, size_t size) { return veil_clipboard_set(text, size); }

uint64_t va_now_ms(void) {
    uint64_t ns = 0;
    veil_sys_clock(&ns);
    return ns / 1000000;
}

void va_sleep_ms(uint32_t ms) {
    /* A wait nothing ends but its time. */
    uint32_t word = 0;
    veil_wait(&word, 0, ms);
}

/* ---------- drawing ---------- */

int va_resize(VaCanvas *c, int width, int height) {
    if (width < 0) width = 0;
    if (height < 0) height = 0;
    if (c->px && c->width == width && c->height == height) return 1;
    free(c->px);
    c->px = calloc((size_t)width * (size_t)height + 1, sizeof *c->px);
    c->width = c->px ? width : 0;
    c->height = c->px ? height : 0;
    return c->px != 0;
}

/* `color` over the pixel `to`, `cover` (0 to 255) of it. */
static inline uint32_t mix(uint32_t to, uint32_t color, uint32_t cover) {
    uint32_t a = (color >> 24) * cover / 255, b = 255 - a;
    if (a == 255) return color;
    if (!a) return to;
    uint32_t rb = ((color & 0xff00ff) * a + (to & 0xff00ff) * b + 0x800080) >> 8 & 0xff00ff;
    uint32_t g = ((color >> 8 & 0xff) * a + (to >> 8 & 0xff) * b + 0x80) >> 8;
    uint32_t alpha = a + (to >> 24) * b / 255;
    return alpha << 24 | rb | g << 8;
}

void va_clear(VaCanvas *c, uint32_t color) {
    size_t n = (size_t)c->width * (size_t)c->height;
    for (size_t i = 0; i < n; i++) c->px[i] = color;
}

void va_rect(VaCanvas *c, int x, int y, int w, int h, uint32_t color) {
    int right = x + w < c->width ? x + w : c->width, bottom = y + h < c->height ? y + h : c->height;
    if (x < 0) x = 0;
    if (y < 0) y = 0;
    int solid = color >> 24 == 255;
    for (int j = y; j < bottom; j++) {
        uint32_t *row = c->px + (size_t)j * (size_t)c->width;
        for (int i = x; i < right; i++) row[i] = solid ? color : mix(row[i], color, 255);
    }
}

void va_frame(VaCanvas *c, int x, int y, int w, int h, int t, uint32_t color) {
    if (2 * t >= w || 2 * t >= h) {
        va_rect(c, x, y, w, h, color);
        return;
    }
    va_rect(c, x, y, w, t, color);
    va_rect(c, x, y + h - t, w, t, color);
    va_rect(c, x, y + t, t, h - 2 * t, color);
    va_rect(c, x + w - t, y + t, t, h - 2 * t, color);
}

void va_dot(VaCanvas *c, int x, int y, uint32_t color, uint32_t cover) {
    if (x >= 0 && y >= 0 && x < c->width && y < c->height) {
        uint32_t *p = c->px + (size_t)y * (size_t)c->width + x;
        *p = mix(*p, color, cover);
    }
}

void va_circle(VaCanvas *c, int cx, int cy, int radius, uint32_t color) {
    if (radius <= 0) return;
    for (int y = -radius - 1; y <= radius + 1; y++) {
        if (cy + y < 0 || cy + y >= c->height) continue;
        for (int x = -radius - 1; x <= radius + 1; x++) {
            /* How far the edge is, in 256ths of a pixel: a smooth rim. */
            int in = ((radius * radius - (x * x + y * y)) * 128) / radius + 128;
            if (in > 0) va_dot(c, cx + x, cy + y, color, in > 255 ? 255 : (uint32_t)in);
        }
    }
}

void va_line(VaCanvas *c, int x0, int y0, int x1, int y1, uint32_t color) {
    int dx = x1 > x0 ? x1 - x0 : x0 - x1, dy = y1 > y0 ? y0 - y1 : y1 - y0;
    int sx = x0 < x1 ? 1 : -1, sy = y0 < y1 ? 1 : -1, e = dx + dy;
    for (;;) {
        va_dot(c, x0, y0, color, 255);
        if (x0 == x1 && y0 == y1) break;
        int e2 = 2 * e;
        if (e2 >= dy) {
            e += dy;
            x0 += sx;
        }
        if (e2 <= dx) {
            e += dx;
            y0 += sy;
        }
    }
}

void va_sprite(VaCanvas *c, int x, int y, const uint32_t *px, int w, int h, int scale) {
    if (scale < 1) scale = 1;
    for (int j = 0; j < h; j++)
        for (int i = 0; i < w; i++) {
            uint32_t p = px[(size_t)j * (size_t)w + i];
            if (p >> 24) va_rect(c, x + i * scale, y + j * scale, scale, scale, p);
        }
}

VeilStatus va_show(VeilHandle win, const char *canvas_id, const VaCanvas *c) {
    if (!c->width || !c->height) return VEIL_OK;
    VeilImage img = { sizeof img, VEIL_PIXEL_BGRA8, (uint32_t)c->width, (uint32_t)c->height, (uint64_t)c->width * 4, c->px };
    return veil_ui_canvas_present(win, canvas_id, strlen(canvas_id), &img);
}
