/* See run.sh. */
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <float.h>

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
int64_t v_veil_ui_open(void *a, void *b) { return -5; }
int64_t v_veil_ui_set(uint64_t w, void *a, uint64_t n, void *v) { return 0; }
int64_t v_veil_ui_next_event(uint64_t w, void *e, uint64_t t) { return -14; }
int64_t v_veil_ui_canvas_present(uint64_t w, void *a, uint64_t n, void *i) { return 0; }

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
