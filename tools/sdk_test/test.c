/* See run.sh. */
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <float.h>
#include "../../sdk/include/veil.h"

int v_snprintf(char *, size_t, const char *, ...);
double v_strtod(const char *, char **);
long long v_strtoll(const char *, char **, int);
void *v_malloc(size_t), *v_realloc(void *, size_t), *v_memmove(void *, const void *, size_t);
void v_free(void *);
void v_qsort(void *, size_t, size_t, int (*)(const void *, const void *));
char *v_strtok(char *, const char *), *v_strstr(const char *, const char *);
void *v_fopen(const char *, const char *);
int v_fclose(void *), v_fseek(void *, long long, int), v_fprintf(void *, const char *, ...);
long long v_ftell(void *);
char *v_fgets(char *, int, void *);
char *v_va_read_file(const char *, size_t *);
int64_t v_va_write_file(const char *, const void *, size_t);
typedef struct { uint32_t *px; int width, height; } Canvas;
int v_va_resize(Canvas *, int, int);
void v_va_clear(Canvas *, uint32_t), v_va_rect(Canvas *, int, int, int, int, uint32_t), v_va_circle(Canvas *, int, int, int, uint32_t);
void v_va_line(Canvas *, int, int, int, int, uint32_t), v_va_text(Canvas *, int, int, int, uint32_t, const char *);

int v_va_next(VeilHandle, VeilUiEvent *, int), v_va_held(const char *), v_va_pressed(const VeilUiEvent *, const char *);
int v_va_released(const VeilUiEvent *, const char *), v_va_shortcut(const VeilUiEvent *, const char *), v_va_key(const VeilUiEvent *, const char *);
VeilHandle v_va_open(const char *, int, int);
VeilFileEntry *v_va_list_folder(const char *, int *);
char *v_va_clipboard_text(void);
VeilStatus v_va_copy_text(const char *, size_t);
long long v_veil_last_error(void);
void *v_va_load_sound(const char *), *v_va_sound_from_wav(const void *, size_t), *v_va_tone(double, double, int);
uint64_t v_va_play(const void *, int), v_va_play_loop(const void *, int);
void v_va_free_sound(void *);

static int failed, checks;
#define CHECK(c, ...) do { checks++; if (!(c)) { failed++; printf("line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

/* The kernel's calls: one file in memory. */
static char file[1 << 20];
static size_t file_len;
int64_t v_veil_mem_alloc(uint64_t n, uint32_t p, void **out) { return (*out = aligned_alloc(4096, (n + 4095) & ~4095ull)) ? 0 : -7; }
int64_t v_veil_mem_free(void *p) { free(p); return 0; }
int64_t v_veil_thread_yield(void) { return 0; }
int64_t v_veil_exit(int c) { printf("exit(%d)\n", c); exit(1); }
int64_t v_veil_console_write(const char *t, uint64_t n) { fwrite(t, 1, n, stdout); return 0; }
int64_t v_veil_file_open(const char *p, uint64_t n, uint32_t flags, uint64_t *h) { if (flags & 8) file_len = 0; *h = 5; return 0; }
int64_t v_veil_file_close(uint64_t h) { return 0; }
int64_t v_veil_file_sync(uint64_t h) { return 0; }
int64_t v_veil_file_stat(const char *p, uint64_t n, uint64_t *info) { info[1] = file_len; return 0; }
int64_t v_veil_file_read(uint64_t h, uint64_t at, void *to, uint64_t n, uint64_t *done) {
    *done = at >= file_len ? 0 : n < file_len - at ? n : file_len - at;
    memcpy(to, file + at, *done);
    return 0;
}
int64_t v_veil_file_write(uint64_t h, uint64_t at, const void *from, uint64_t n, uint64_t *done) {
    memcpy(file + at, from, n);
    if (at + n > file_len) file_len = at + n;
    *done = n;
    return 0;
}
int64_t v_veil_wait(void *w, uint32_t e, uint64_t ms) { return 0; }
int64_t v_veil_sys_clock(uint64_t *ns) { return *ns = 0; }
static uint32_t abi = VEIL_ABI_VERSION, opened_with;
int64_t v_veil_sys_version(uint32_t *v) { *v = abi; return 0; }
int64_t v_veil_ui_open(const VeilWindowSpec *s, uint64_t *h) { opened_with = s->flags; *h = 1; return 0; }
int64_t v_veil_ui_set(uint64_t w, void *a, uint64_t n, void *v) { return 0; }
static VeilUiEvent coming;
int64_t v_veil_ui_next_event(uint64_t w, void *e, uint64_t t) {
    if (!coming.kind) return -14;
    memcpy(e, &coming, sizeof coming);
    coming.kind = 0;
    return 0;
}
/* A folder of `folder_files` files, 000 up. */
static int folder_files;
int64_t v_veil_file_list(const char *p, uint64_t n, uint64_t first, VeilFileEntry *out, uint64_t max) {
    if (n == 4) return VEIL_NOT_FOUND;
    CHECK(out->size == sizeof *out, "va_list_folder set no size");
    int64_t i = 0;
    for (; i < (int64_t)max && first + i < (uint64_t)folder_files; i++) {
        out[i] = (VeilFileEntry){ sizeof *out, VEIL_FILE_KIND_FILE, 0, 0, 3, 0, "" };
        sprintf(out[i].name, "%03d", (int)first + (int)i);
    }
    return i;
}
static char clip[100];
int64_t v_veil_clipboard_get(char *to, uint64_t room, uint64_t *n) {
    *n = strlen(clip);
    if (!*n) return VEIL_NOT_FOUND;
    if (*n > room) return VEIL_TOO_SMALL;
    memcpy(to, clip, *n);
    return 0;
}
int64_t v_veil_clipboard_set(const char *t, uint64_t n) { memcpy(clip, t, n); clip[n] = 0; return 0; }
static VeilSoundClip played;
static uint32_t gain_l, gain_r, play_flags;
static const void *forgot;
int64_t v_veil_voice_play(const VeilSoundClip *c, uint32_t l, uint32_t r, uint32_t f) { played = *c; gain_l = l, gain_r = r, play_flags = f; return 7; }
void v_veil_voice_stop(uint64_t v) {}
void v_veil_voice_forget(const void *s) { forgot = s; }
void v_veil_voice_volume(uint64_t v, uint32_t l, uint32_t r) {}
uint32_t v_veil_voice_playing(uint64_t v) { return 0; }
int64_t v_veil_ui_canvas_present(uint64_t w, void *a, uint64_t n, void *i) { return 0; }

/* Hands va_next one event. */
static VeilUiEvent *send(uint32_t kind, const char *name, uint32_t flags) {
    static VeilUiEvent got;
    memset(&coming, 0, sizeof coming);
    coming = (VeilUiEvent){ .size = sizeof coming, .kind = kind, .flags = flags, .name_len = (uint32_t)strlen(name) };
    strcpy(coming.name, name);
    CHECK(v_va_next(1, &got, 0) == 1, "va_next");
    return &got;
}

static void keys(void) {
    enum { DOWN = VEIL_UI_EVENT_KEY_DOWN, UP = VEIL_UI_EVENT_KEY_UP, S = VEIL_UI_EVENT_SHIFT, C = VEIL_UI_EVENT_CTRL, A = VEIL_UI_EVENT_ALT };
    CHECK(v_va_open(0, 1, 1) && opened_with == VEIL_WINDOW_KEYS, "va_open asks for keys");
    abi = 0x1000e;
    CHECK(v_va_open(0, 1, 1) && opened_with == 0, "va_open on ABI 1.14");
    CHECK(v_va_pressed(send(DOWN, "left", 0), "left") && v_va_held("left") && !v_va_held("up") && !v_va_held(""), "pressed");
    CHECK(!v_va_pressed(send(DOWN, "left", VEIL_UI_EVENT_REPEAT), "left") && v_va_held("left"), "a repeat is no press");
    send(DOWN, "a", 0);
    CHECK(v_va_released(send(UP, "left", 0), "left") && !v_va_held("left") && v_va_held("a"), "released");
    send(DOWN, "b", VEIL_UI_EVENT_LOST);
    CHECK(!v_va_held("a") && v_va_held("b"), "after a loss");
    CHECK(v_va_shortcut(send(DOWN, "s", C), "ctrl+s") && !v_va_shortcut(send(DOWN, "s", C | S), "ctrl+s"), "ctrl+s");
    CHECK(v_va_shortcut(send(DOWN, "s", C | S), "ctrl+shift+s") && v_va_shortcut(send(DOWN, "s", C | S), "shift+ctrl+s"), "ctrl+shift+s");
    CHECK(v_va_shortcut(send(DOWN, "+", C), "ctrl++") && v_va_shortcut(send(DOWN, "enter", A), "alt+enter") && !v_va_shortcut(send(UP, "s", C), "ctrl+s"), "others");
    CHECK(!v_va_key(send(DOWN, "left", 0), "left"), "va_key is for KEY events");
}

static size_t wav(unsigned char *to, int format, int channels, int bits, const void *data, uint32_t n) {
    unsigned char *p = to;
#define PUT(v, b) for (int i_ = 0; i_ < (b); i_++) *p++ = (unsigned char)((uint32_t)(v) >> 8 * i_)
    memcpy(p, "RIFF....WAVELIST\3\0\0\0abc", 23), p += 23;
    PUT(0, 1); /* LIST was odd */
    memcpy(p, "fmt ", 4), p += 4;
    PUT(16, 4); PUT(format, 2); PUT(channels, 2); PUT(44100, 4); PUT(0, 4); PUT(0, 2); PUT(bits, 2);
    memcpy(p, "data", 4), p += 4;
    PUT(n, 4);
    memcpy(p, data, n);
    return (size_t)(p + n - to);
}

static void sounds(void) {
    static unsigned char w[400];
    int16_t two[] = { 1000, -2000, 3000, -4000 };
    size_t n = wav(w, 1, 2, 16, two, 8);
    memcpy(file, w, file_len = n);
    void *s = v_va_load_sound("x.wav");
    CHECK(s && v_va_play(s, 100) == 7 && played.size == sizeof played && played.rate == 44100 && played.channels == 2 && played.bits == 16
          && played.length == 8 && !memcmp(played.samples, two, 8) && gain_l == VEIL_SOUND_FULL && gain_r == gain_l && !play_flags, "16-bit stereo");
    v_va_play_loop(s, 50);
    CHECK(gain_l == VEIL_SOUND_FULL / 4 && play_flags == VEIL_VOICE_LOOP, "volume 50");
    v_va_free_sound(s);
    CHECK(forgot == played.samples, "va_free_sound stops it");
    float f[] = { 0.5f, -1, 7, NAN };
    s = v_va_sound_from_wav(w, wav(w, 3, 1, 32, f, 16));
    v_va_play(s, 1);
    const int16_t *g = played.samples;
    CHECK(played.length == 8 && g[0] == 16383 && g[1] == -32767 && g[2] == 32767 && g[3] == -32767, "float: %d %d %d %d", g[0], g[1], g[2], g[3]);
    unsigned char t24[] = { 99, 0x34, 0x12, 1, 0, 0x80, 5 };
    s = v_va_sound_from_wav(w, wav(w, 1, 1, 24, t24, 7));
    v_va_play(s, 1);
    g = played.samples;
    CHECK(played.length == 4 && g[0] == 0x1234 && g[1] == -32768, "24-bit");
    n = wav(w, 1, 1, 8, "abcd", 4);
    s = v_va_sound_from_wav(w, n - 2); /* cut short */
    v_va_play(s, 1);
    CHECK(played.bits == 8 && played.length == 2, "a cut file: %d", (int)played.length);
    CHECK(!v_va_sound_from_wav(w, 11) && !v_va_sound_from_wav("nonsense, not a sound at all", 28) && !v_va_sound_from_wav(w, wav(w, 2, 1, 4, "abcd", 4))
          && !v_va_sound_from_wav(w, wav(w, 1, 6, 16, "abcdabcdabcd", 12)), "files it refuses");
    CHECK(!v_va_play(0, 100), "no sound");
    /* Every length of a cut file: no reading past its end. */
    n = wav(w, 1, 2, 16, two, 8);
    for (size_t i = 0; i <= n; i++) {
        unsigned char *cut = malloc(i ? i : 1);
        memcpy(cut, w, i);
        v_va_free_sound(v_va_sound_from_wav(cut, i));
        free(cut);
    }
    s = v_va_tone(440, 440, 100);
    v_va_play(s, 100);
    g = played.samples;
    int crossings = 0, most = 0;
    for (int i = 1; i < 4800; i++) crossings += (g[i] >= 0) != (g[i - 1] >= 0), most = abs(g[i]) > most ? abs(g[i]) : most;
    CHECK(played.length == 9600 && played.rate == 48000 && crossings >= 86 && crossings <= 89 && most > 12000 && abs(g[4799]) < 50, "a tone: %d crossings, %d high", crossings, most);
}

static int by_int(const void *a, const void *b) { return *(const int *)a - *(const int *)b; }
static double any_double(int range) {
    double m = (double)rand() / RAND_MAX + (double)rand() / RAND_MAX / 2147483648.0;
    return (rand() & 1 ? -m : m) * pow(10, rand() % (2 * range + 1) - range);
}

#define SAME(...) do { \
    char a[800], b[800]; \
    int n = snprintf(a, sizeof a, __VA_ARGS__), m = v_snprintf(b, sizeof b, __VA_ARGS__); \
    CHECK(n == m && !strcmp(a, b), "printf(%s): \"%s\" (%d), not \"%s\" (%d)", #__VA_ARGS__, b, m, a, n); \
} while (0)

int main(void) {
    SAME("%d %i %u %5d|%-5d|%05d|%+d|% d", 1, -2, 3u, 42, 42, -42, 7, 7);
    SAME("%x %X %#x %08x %o %#o %#x", 255, 255, 255, 48879, 8, 8, 0);
    SAME("%ld %lld %llu %zu %hhd %hd", -5L, -9223372036854775807LL - 1, 18446744073709551615ull, (size_t)9, 300, 70000);
    SAME("%s|%10s|%-10s|%.3s|%.*s|%c|%%", "abc", "abc", "abc", "abcdef", 2, "xyz", 'q');
    SAME("%.5d|%8.5d|%-8.3d|%.0d|", 42, 42, 7, 0);
    SAME("%f %.0f %.1f %.2f %10.3f|%-10.2f|%+.1f %08.2f", 3.14159, 2.5, 0.05, 1.005, -2.5, 2.25, 1.0, -3.14159);
    SAME("%f %.1f %.2f %.0f %.0f %.0f", 0.0, 9.96, 99.999, 0.5, 1.5, 0.4);
    SAME("%e %.2e %E %g %g %g %g %G", 12345.678, 0.00012345, 1e100, 100000.0, 1000000.0, 0.0001, 0.00001, 1e-10);
    SAME("%g %g %g %.3g %#g", 0.1, 123.456, 1e20, 1234.5, 1.0);
    SAME("%f %f %e %5.1f", INFINITY, -INFINITY, INFINITY, INFINITY);
    char small[4];
    CHECK(v_snprintf(small, 4, "hello") == 5 && !strcmp(small, "hel"), "cut text: %s", small);
    for (int i = 0; i < 200000; i++) {
        double x = any_double(12);
        char a[128], b[128];
        int p = rand() % 5;
        snprintf(a, sizeof a, "%.*f", p, x), v_snprintf(b, sizeof b, "%.*f", p, x);
        /* The last place may differ where x is a hair from halfway. */
        CHECK(fabs(atof(a) - atof(b)) <= 1.01 * pow(10, -p) && (strcmp(a, b) == 0 || fabs(fmod(fabs(x) * pow(10, p), 1) - 0.5) < 1e-3 || fabs(x) > 1e11), "%%.%df of %.17g: %s not %s", p, x, b, a);
        snprintf(a, sizeof a, "%.12e", x);
        CHECK(fabs(v_strtod(a, 0) - strtod(a, 0)) <= 4e-16 * fabs(x) + DBL_MIN, "strtod(%s)", a);
        v_snprintf(b, sizeof b, "%.16e", x);
        CHECK(fabs(atof(b) - x) <= 1e-15 * fabs(x), "%%.16e of %.17g: %s", x, b);
    }
    char *end;
    CHECK(v_strtod("1e400", 0) == INFINITY && v_strtod("abc", &end) == 0 && *end == 'a', "strtod's ends");
    CHECK(v_strtoll("-0x1F", 0, 0) == -31 && v_strtoll("99999999999999999999", 0, 10) == INT64_MAX && v_strtoll("017", 0, 0) == 15, "strtoll");

#define MATH1(f, range, most) do { \
    double v_##f(double); \
    double worst = 0, at = 0; \
    for (int i = 0; i < 300000; i++) { \
        double x = any_double(range), want = f(x), got = v_##f(x); \
        if (isnan(want) && isnan(got)) continue; \
        double e = want == got ? 0 : fabs(got - want) / fmax(fabs(want), most > 1e-15 ? 1e-3 : 0); \
        if (!(e <= worst)) worst = e, at = x; \
    } \
    CHECK(worst <= most, #f "(%.17g) is off by %g: %.17g not %.17g", at, worst, v_##f(at), f(at)); \
} while (0)
    MATH1(floor, 17, 0); MATH1(ceil, 17, 0); MATH1(trunc, 17, 0); MATH1(round, 17, 0); MATH1(sqrt, 20, 0); MATH1(fabs, 20, 0);
    MATH1(sin, 5, 2e-13); MATH1(cos, 5, 2e-13); MATH1(tan, 2, 1e-11); MATH1(atan, 8, 1e-14); MATH1(asin, 0, 1e-13); MATH1(acos, 0, 1e-12);
    MATH1(exp, 2, 1e-13); MATH1(log, 20, 1e-13); MATH1(log2, 20, 1e-12); MATH1(log10, 20, 1e-12);
    double v_pow(double, double), v_atan2(double, double), v_fmod(double, double), v_hypot(double, double);
    for (int i = 0; i < 300000; i++) {
        double x = any_double(4), y = any_double(1), a, b;
        a = pow(x, y), b = v_pow(x, y);
        CHECK((isnan(a) && isnan(b)) || a == b || fabs(a - b) <= 1e-12 * fabs(a), "pow(%g, %g) is %.17g not %.17g", x, y, b, a);
        a = atan2(x, y), b = v_atan2(x, y);
        CHECK(fabs(a - b) <= 1e-14, "atan2(%g, %g) is %.17g not %.17g", x, y, b, a);
        a = fmod(x, y), b = v_fmod(x, y);
        CHECK(a == b, "fmod(%.17g, %.17g) is %.17g not %.17g", x, y, b, a);
        a = hypot(x, y), b = v_hypot(x, y);
        CHECK(fabs(a - b) <= 1e-15 * a, "hypot(%g, %g)", x, y);
    }
    CHECK(v_pow(-2, 3) == -8 && v_pow(0, 0) == 1 && v_atan2(0, -1) == M_PI, "special cases");

    int list[1000], sorted[1000];
    for (int i = 0; i < 1000; i++) list[i] = sorted[i] = rand() % 500;
    v_qsort(list, 1000, 4, by_int), qsort(sorted, 1000, 4, by_int);
    CHECK(!memcmp(list, sorted, sizeof list), "qsort");

    /* malloc: blocks keep what is in them, and don't overlap. */
    static struct { unsigned char *p; size_t n; } held[500];
    for (int i = 0; i < 100000; i++) {
        int k = rand() % 500;
        for (size_t j = 0; j < held[k].n; j += 97) CHECK(held[k].p[j] == (unsigned char)k, "a block was changed");
        size_t n = rand() % 50 ? rand() % 3000 : rand() % 200000;
        if (rand() & 1) {
            unsigned char *q = v_realloc(held[k].p, n);
            for (size_t j = 0; j < n && j < held[k].n; j += 97) CHECK(q[j] == (unsigned char)k, "realloc lost bytes");
            held[k].p = q;
        } else {
            v_free(held[k].p);
            held[k].p = v_malloc(n);
        }
        CHECK(((uintptr_t)held[k].p & 15) == 0, "not aligned");
        held[k].n = n;
        memset(held[k].p, k, n);
    }
    char move[16] = "0123456789";
    v_memmove(move + 2, move, 10);
    CHECK(!strcmp(move, "010123456789"), "memmove: %s", move);
    char words[] = " a, bc ,d";
    CHECK(!strcmp(v_strtok(words, " ,"), "a") && !strcmp(v_strtok(0, " ,"), "bc") && !strcmp(v_strtok(0, " ,"), "d") && !v_strtok(0, " ,"), "strtok");
    CHECK(!strcmp(v_strstr("hello there", "the"), "there") && !v_strstr("a", "b"), "strstr");

    void *f = v_fopen("x", "w");
    for (int i = 0; i < 2000; i++) v_fprintf(f, "line %d\n", i);
    CHECK((size_t)v_ftell(f) == file_len && file_len > 10000, "ftell");
    v_fclose(f);
    f = v_fopen("x", "r");
    char line[64], want[64];
    int lines = 0;
    for (; v_fgets(line, sizeof line, f); lines++) {
        sprintf(want, "line %d\n", lines);
        CHECK(!strcmp(line, want), "fgets: %s", line);
    }
    CHECK(lines == 2000 && !v_fseek(f, -5, SEEK_END) && v_fgets(line, 64, f) && !strcmp(line, "1999\n"), "fseek: %s", line);
    v_fclose(f);
    size_t n;
    char *all = v_va_read_file("x", &n);
    CHECK(n == file_len && !memcmp(all, file, n) && !all[n], "va_read_file");
    CHECK(!v_va_write_file("x", "abc", 3) && file_len == 3, "va_write_file");

    keys();
    int count;
    for (folder_files = 0; folder_files < 200; folder_files += 32) {
        VeilFileEntry *l = v_va_list_folder("a", &count);
        CHECK(l && count == folder_files && (!count || atoi(l[count - 1].name) == count - 1), "va_list_folder: %d", count);
        v_free(l);
    }
    CHECK(!v_va_list_folder("gone", &count) && v_veil_last_error() == VEIL_NOT_FOUND, "va_list_folder of no folder");
    CHECK(!v_va_clipboard_text() && !v_va_copy_text("hello", 5) && !strcmp(v_va_clipboard_text(), "hello"), "the clipboard");
    sounds();

    /* Drawing off every edge writes nothing outside (px is the size of the
     * canvas and one more, checked). */
    Canvas c = { 0 };
    v_va_resize(&c, 40, 30);
    c.px[40 * 30] = 0x12345678;
    v_va_clear(&c, 0xff000000);
    for (int i = 0; i < 20000; i++) {
        int x = rand() % 120 - 50, y = rand() % 120 - 50;
        v_va_rect(&c, x, y, rand() % 60, rand() % 60, 0x80ff0000);
        v_va_circle(&c, x, y, rand() % 30, 0xff00ff00);
        v_va_line(&c, x, y, rand() % 120 - 50, rand() % 120 - 50, 0xffffffff);
        v_va_text(&c, x, y, 1 + rand() % 3, 0xffffffff, "Ab\xc3\xa9\xf0\x9f\x98\x80\n\xff");
    }
    CHECK(c.px[40 * 30] == 0x12345678, "drew past the end");
    v_va_clear(&c, 0xff000000);
    v_va_text(&c, 0, 0, 1, 0xffffffff, "|");
    int lit = 0;
    for (int i = 0; i < 40 * 30; i++) lit += (c.px[i] & 255) > 128;
    CHECK(lit > 10 && lit < 40, "a letter has %d pixels", lit);

    printf("%d checks, %d failed\n", checks, failed);
    return failed != 0;
}
