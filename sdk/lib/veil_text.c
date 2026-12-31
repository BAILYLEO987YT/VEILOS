/* veil_app.h's text drawing, by itself so that an app that draws none leaves
 * out the font as well. */
#include "veil_app.h"
#include <stdio.h>
#include <string.h>

/* veil_app.c: `cover` (0 to 255) of one pixel, if it is on the canvas. */
void va_dot(VaCanvas *c, int x, int y, uint32_t color, uint32_t cover);

/* sdk/lib/mono.font (tools/veilpack/src/font.rs says what is in it). */
__asm__(".section .rdata,\"dr\"\n"
        "va_mono_font:\n"
        ".incbin \"mono.font\"\n"
        ".text\n");
extern const uint8_t va_mono_font[];

/* The next character of [*s, end) and past it; bad bytes are U+FFFD. */
static uint32_t next_char(const char **s, const char *end) {
    const unsigned char *p = (const unsigned char *)*s;
    size_t left = (size_t)(end - *s);
    int more = p[0] < 0x80 ? 0 : p[0] >> 5 == 6 ? 1 : p[0] >> 4 == 14 ? 2 : p[0] >> 3 == 30 ? 3 : -1;
    uint32_t v = more == 0 ? p[0] : more > 0 ? p[0] & (0x3f >> more) : 0xfffd;
    if (more < 0 || (size_t)more >= left) {
        ++*s;
        return more ? 0xfffd : v;
    }
    for (int i = 1; i <= more; i++) {
        if (p[i] >> 6 != 2) {
            ++*s;
            return 0xfffd;
        }
        v = v << 6 | (p[i] & 0x3f);
    }
    *s += more + 1;
    return v;
}

void va_text_n(VaCanvas *c, int x, int y, int scale, uint32_t color, const char *text, size_t n) {
    if (scale < 1) scale = 1;
    int left = x;
    for (const char *s = text, *end = text + n; s < end;) {
        uint32_t ch = next_char(&s, end);
        if (ch == '\n') {
            x = left;
            y += VA_CHAR_H * scale;
            continue;
        }
        if (ch == '\t') {
            x += 4 * VA_CHAR_W * scale;
            continue;
        }
        int at = ch >= 32 && ch < 127 ? (int)ch - 32 : ch >= 160 && ch < 256 ? (int)ch - 160 + 95 : -1;
        if (at < 0) {
            va_frame(c, x + scale, y + 4 * scale, (VA_CHAR_W - 2) * scale, (VA_CHAR_H - 8) * scale, scale, color);
        } else if (x < c->width && x + VA_CHAR_W * scale > 0) {
            const uint8_t *cell = va_mono_font + 6 + (size_t)at * VA_CHAR_W * VA_CHAR_H;
            for (int j = 0; j < VA_CHAR_H * scale; j++)
                for (int i = 0; i < VA_CHAR_W * scale; i++) {
                    uint32_t cover = cell[j / scale * VA_CHAR_W + i / scale];
                    if (cover) va_dot(c, x + i, y + j, color, cover);
                }
        }
        x += VA_CHAR_W * scale;
    }
}

void va_text(VaCanvas *c, int x, int y, int scale, uint32_t color, const char *text) {
    va_text_n(c, x, y, scale, color, text, strlen(text));
}

void va_textf(VaCanvas *c, int x, int y, int scale, uint32_t color, const char *format, ...) {
    char text[1024];
    va_list args;
    va_start(args, format);
    vsnprintf(text, sizeof text, format, args);
    va_end(args);
    va_text(c, x, y, scale, color, text);
}
