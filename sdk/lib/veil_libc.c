/* The part of the C library native VEILOS apps get: strings, memory, printf,
 * files, numbers and maths, over the calls in veil.h. `veilpack build`
 * compiles it into every C and C++ app; the linker leaves out what the app
 * doesn't use. The headers are in sdk/include/libc.
 *
 * It is a convenience, not a C runtime: no stdin, locale, errno, signals,
 * time() or setjmp, and one thread at a time may use a given FILE. malloc
 * and printf may be called from any thread.
 *
 * tools/sdk_test/run.sh checks it against the computer's own. */
#include "veil.h"
#include <assert.h>
#include <ctype.h>
#include <float.h>
#include <limits.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* =====================================================================
 * -----| memory and strings |-----
 * ================================================================== */

/* clang calls these four by itself, whatever the program includes. */
void *memcpy(void *to, const void *from, size_t n) {
    void *start = to;
    __asm__ volatile("rep movsb" : "+D"(to), "+S"(from), "+c"(n) : : "memory");
    return start;
}

typedef uint64_t __attribute__((aligned(1), may_alias)) AnyWord;

void *memmove(void *to, const void *from, size_t n) {
    unsigned char *t = to;
    const unsigned char *f = from;
    if (t <= f || t >= f + n) return memcpy(to, from, n);
    while (n >= 8) {
        n -= 8;
        *(AnyWord *)(t + n) = *(const AnyWord *)(f + n);
    }
    while (n--) t[n] = f[n];
    return to;
}

void *memset(void *to, int byte, size_t n) {
    void *start = to;
    __asm__ volatile("rep stosb" : "+D"(to), "+c"(n) : "a"(byte) : "memory");
    return start;
}

int memcmp(const void *a, const void *b, size_t n) {
    const unsigned char *x = a, *y = b;
    for (; n; n--, x++, y++)
        if (*x != *y) return *x < *y ? -1 : 1;
    return 0;
}

void *memchr(const void *p, int byte, size_t n) {
    for (const unsigned char *s = p; n; n--, s++)
        if (*s == (unsigned char)byte) return (void *)s;
    return 0;
}

size_t strlen(const char *s) {
    size_t n = 0;
    while (s[n]) n++;
    return n;
}

size_t strnlen(const char *s, size_t max) {
    size_t n = 0;
    while (n < max && s[n]) n++;
    return n;
}

int strncmp(const char *a, const char *b, size_t n) {
    for (; n; n--, a++, b++) {
        if (*a != *b) return (unsigned char)*a < (unsigned char)*b ? -1 : 1;
        if (!*a) break;
    }
    return 0;
}

int strcmp(const char *a, const char *b) { return strncmp(a, b, (size_t)-1); }

char *strcpy(char *to, const char *from) {
    memcpy(to, from, strlen(from) + 1);
    return to;
}

char *strncpy(char *to, const char *from, size_t n) {
    size_t len = strnlen(from, n);
    memcpy(to, from, len);
    memset(to + len, 0, n - len);
    return to;
}

char *strcat(char *to, const char *from) {
    strcpy(to + strlen(to), from);
    return to;
}

char *strncat(char *to, const char *from, size_t n) {
    char *at = to + strlen(to);
    size_t len = strnlen(from, n);
    memcpy(at, from, len);
    at[len] = 0;
    return to;
}

char *strchr(const char *s, int c) {
    for (;; s++) {
        if (*s == (char)c) return (char *)s;
        if (!*s) return 0;
    }
}

char *strrchr(const char *s, int c) {
    const char *found = 0;
    for (;; s++) {
        if (*s == (char)c) found = s;
        if (!*s) return (char *)found;
    }
}

char *strstr(const char *s, const char *find) {
    size_t n = strlen(find);
    for (;; s++) {
        if (!strncmp(s, find, n)) return (char *)s;
        if (!*s) return 0;
    }
}

size_t strspn(const char *s, const char *set) {
    size_t n = 0;
    while (s[n] && strchr(set, s[n])) n++;
    return n;
}

size_t strcspn(const char *s, const char *set) {
    size_t n = 0;
    while (s[n] && !strchr(set, s[n])) n++;
    return n;
}

char *strpbrk(const char *s, const char *set) {
    s += strcspn(s, set);
    return *s ? (char *)s : 0;
}

char *strtok(char *s, const char *set) {
    static char *rest;
    if (!s) s = rest;
    if (!s) return 0;
    s += strspn(s, set);
    if (!*s) return rest = 0;
    char *end = s + strcspn(s, set);
    rest = *end ? end + 1 : 0;
    *end = 0;
    return s;
}

char *strdup(const char *s) {
    size_t n = strlen(s) + 1;
    char *p = malloc(n);
    return p ? memcpy(p, s, n) : 0;
}

int isdigit(int c) { return c >= '0' && c <= '9'; }
int isupper(int c) { return c >= 'A' && c <= 'Z'; }
int islower(int c) { return c >= 'a' && c <= 'z'; }
int isalpha(int c) { return isupper(c) || islower(c); }
int isalnum(int c) { return isalpha(c) || isdigit(c); }
int isxdigit(int c) { return isdigit(c) || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F'); }
int isspace(int c) { return c == ' ' || (c >= '\t' && c <= '\r'); }
int isprint(int c) { return c >= 32 && c < 127; }
int isgraph(int c) { return c > 32 && c < 127; }
int iscntrl(int c) { return (c >= 0 && c < 32) || c == 127; }
int ispunct(int c) { return isgraph(c) && !isalnum(c); }
int toupper(int c) { return islower(c) ? c - 32 : c; }
int tolower(int c) { return isupper(c) ? c + 32 : c; }

/* =====================================================================
 * -----| malloc |-----
 * ================================================================== */

/* Blocks of 32 bytes to 64 KB, each size a power of two, from 1 MB regions;
 * a freed block goes on its size's list. Bigger ones are regions of their
 * own, given back when freed. 16 bytes before each block say its size. */
typedef struct Block {
    uint64_t size; /* the whole block's, header included */
    uint64_t magic;
} Block;
typedef struct Free {
    struct Free *next;
} Free;

#define MAGIC 0x5645494c48454150ull
#define FREED 0x46524545464f4f4cull
#define SMALLEST 5
#define LARGEST 16
#define REGION (1u << 20)

static Free *free_lists[LARGEST + 1];
static char *region_at, *region_end;
static volatile uint32_t heap_lock;

static void lock_heap(void) {
    while (__atomic_exchange_n(&heap_lock, 1, __ATOMIC_ACQUIRE)) veil_thread_yield();
}
static void unlock_heap(void) { __atomic_store_n(&heap_lock, 0, __ATOMIC_RELEASE); }

void *malloc(size_t n) {
    if (n > (size_t)1 << 46) return 0;
    uint64_t whole = n + sizeof(Block);
    Block *b = 0;
    if (whole > 1u << LARGEST) {
        void *p = 0;
        if (veil_mem_alloc(whole, VEIL_PROT_READ | VEIL_PROT_WRITE, &p) < 0) return 0;
        b = p;
        b->size = whole;
    } else {
        int k = SMALLEST;
        while ((uint64_t)1 << k < whole) k++;
        lock_heap();
        if (free_lists[k]) {
            b = (Block *)((char *)free_lists[k] - sizeof(Block));
            free_lists[k] = free_lists[k]->next;
        } else {
            if (!region_at || (size_t)(region_end - region_at) < (size_t)1 << k) {
                void *p = 0;
                if (veil_mem_alloc(REGION, VEIL_PROT_READ | VEIL_PROT_WRITE, &p) < 0) {
                    unlock_heap();
                    return 0;
                }
                region_at = p;
                region_end = region_at + REGION;
            }
            b = (Block *)region_at;
            region_at += (size_t)1 << k;
        }
        unlock_heap();
        b->size = (uint64_t)1 << k;
    }
    b->magic = MAGIC;
    return b + 1;
}

static Block *block_of(void *p, const char *what) {
    Block *b = (Block *)p - 1;
    if (b->magic != MAGIC) {
        printf("%s(%p): %s\n", what, p, b->magic == FREED ? "it was freed already" : "not from malloc, or written past the end of the block before it");
        abort();
    }
    return b;
}

void free(void *p) {
    if (!p) return;
    Block *b = block_of(p, "free");
    b->magic = FREED;
    if (b->size > 1u << LARGEST) {
        veil_mem_free(b);
        return;
    }
    int k = SMALLEST;
    while ((uint64_t)1 << k < b->size) k++;
    Free *f = p;
    lock_heap();
    f->next = free_lists[k];
    free_lists[k] = f;
    unlock_heap();
}

void *calloc(size_t count, size_t n) {
    if (n && count > (size_t)-1 / n) return 0;
    void *p = malloc(count * n);
    return p ? memset(p, 0, count * n) : 0;
}

void *realloc(void *p, size_t n) {
    if (!p) return malloc(n);
    uint64_t have = block_of(p, "realloc")->size - sizeof(Block);
    if (n <= have && (n >= have / 4 || have <= 64)) return p;
    void *q = malloc(n);
    if (!q) return 0;
    memcpy(q, p, n < have ? n : have);
    free(p);
    return q;
}

/* =====================================================================
 * -----| numbers |-----
 * ================================================================== */

void exit(int code) {
    for (;;) veil_exit(code);
}
void abort(void) { exit(134); }

void veil_assert_failed(const char *what, const char *file, int line) {
    printf("%s:%d: assert(%s) failed\n", file, line, what);
    abort();
}

int abs(int v) { return v < 0 ? -v : v; }
long labs(long v) { return v < 0 ? -v : v; }
long long llabs(long long v) { return v < 0 ? -v : v; }

/* The digits at *s in `base`, stopping at `max` if they pass it. */
static unsigned long long digits(const char *s, char **end, int base, int *negative, int *over) {
    const char *p = s;
    while (isspace((unsigned char)*p)) p++;
    *negative = *p == '-';
    if (*p == '-' || *p == '+') p++;
    if ((base == 0 || base == 16) && p[0] == '0' && (p[1] | 32) == 'x' && isxdigit((unsigned char)p[2])) {
        p += 2;
        base = 16;
    } else if (base == 0) {
        base = *p == '0' ? 8 : 10;
    }
    unsigned long long v = 0;
    int any = 0;
    *over = 0;
    for (;; p++) {
        int c = (unsigned char)*p;
        int d = isdigit(c) ? c - '0' : isalpha(c) ? tolower(c) - 'a' + 10 : 99;
        if (d >= base) break;
        any = 1;
        if (v > (ULLONG_MAX - (unsigned)d) / (unsigned)base) *over = 1;
        else v = v * (unsigned)base + (unsigned)d;
    }
    if (end) *end = (char *)(any ? p : s);
    return v;
}

long long strtoll(const char *s, char **end, int base) {
    int neg, over;
    unsigned long long v = digits(s, end, base, &neg, &over);
    if (over || v > (unsigned long long)LLONG_MAX + (unsigned)neg) return neg ? LLONG_MIN : LLONG_MAX;
    return neg ? (long long)(0 - v) : (long long)v;
}
unsigned long long strtoull(const char *s, char **end, int base) {
    int neg, over;
    unsigned long long v = digits(s, end, base, &neg, &over);
    return over ? ULLONG_MAX : neg ? 0 - v : v;
}
long strtol(const char *s, char **end, int base) {
    long long v = strtoll(s, end, base);
    return (long)(v > LONG_MAX ? LONG_MAX : v < LONG_MIN ? LONG_MIN : v);
}
unsigned long strtoul(const char *s, char **end, int base) {
    unsigned long long v = strtoull(s, end, base);
    return v > ULONG_MAX && (long long)v > 0 ? ULONG_MAX : (unsigned long)v;
}
int atoi(const char *s) { return (int)strtol(s, 0, 10); }
long atol(const char *s) { return strtol(s, 0, 10); }
long long atoll(const char *s) { return strtoll(s, 0, 10); }

/* x * 10^e without leaving the range on the way. */
static double scale10(double x, int e) {
    static const double powers[] = { 1e1, 1e2, 1e4, 1e8, 1e16, 1e32, 1e64, 1e128, 1e256 };
    int down = e < 0;
    unsigned n = (unsigned)(down ? -e : e);
    if (n > 700) n = 700;
    if (n >= 256) {
        x = down ? x / 1e256 : x * 1e256;
        n -= 256;
        if (n >= 256) {
            x = down ? x / 1e256 : x * 1e256;
            n -= 256;
        }
    }
    double p = 1;
    for (int i = 0; n; i++, n >>= 1)
        if (n & 1) p *= powers[i];
    return down ? x / p : x * p;
}

double strtod(const char *s, char **end) {
    const char *p = s;
    while (isspace((unsigned char)*p)) p++;
    int neg = *p == '-';
    if (*p == '-' || *p == '+') p++;
    uint64_t m = 0;
    int e = 0, any = 0;
    for (; isdigit((unsigned char)*p); p++, any = 1) {
        if (m < 100000000000000000ull) m = m * 10 + (unsigned)(*p - '0');
        else e++;
    }
    if (*p == '.') {
        for (p++; isdigit((unsigned char)*p); p++, any = 1) {
            if (m < 100000000000000000ull) {
                m = m * 10 + (unsigned)(*p - '0');
                e--;
            }
        }
    }
    if (!any) {
        if (end) *end = (char *)s;
        return 0;
    }
    if ((*p | 32) == 'e') {
        const char *q = p + 1;
        int down = *q == '-';
        if (*q == '-' || *q == '+') q++;
        if (isdigit((unsigned char)*q)) {
            int n = 0;
            for (; isdigit((unsigned char)*q); q++)
                if (n < 10000) n = n * 10 + (*q - '0');
            e += down ? -n : n;
            p = q;
        }
    }
    if (end) *end = (char *)p;
    double v = m ? scale10((double)m, e) : 0;
    return neg ? -v : v;
}
float strtof(const char *s, char **end) { return (float)strtod(s, end); }
double atof(const char *s) { return strtod(s, 0); }

static uint64_t rand_state = 0x9e3779b97f4a7c15ull;
void srand(unsigned seed) { rand_state = seed * 0x9e3779b97f4a7c15ull + 1; }
int rand(void) {
    /* splitmix64 */
    uint64_t z = rand_state += 0x9e3779b97f4a7c15ull;
    z = (z ^ (z >> 30)) * 0xbf58476d1ce4e5b9ull;
    z = (z ^ (z >> 27)) * 0x94d049bb133111ebull;
    return (int)((z ^ (z >> 31)) & RAND_MAX);
}

static void swap_items(char *a, char *b, size_t size) {
    while (size--) {
        char t = *a;
        *a++ = *b;
        *b++ = t;
    }
}

/* Heap sort: no recursion, no bad case. */
void qsort(void *base, size_t count, size_t size, int (*compare)(const void *, const void *)) {
    char *a = base;
    if (count < 2) return;
    for (size_t start = count / 2, end = count; end > 1;) {
        if (start > 0) start--;
        else swap_items(a, a + --end * size, size);
        for (size_t root = start, child; (child = 2 * root + 1) < end; root = child) {
            if (child + 1 < end && compare(a + child * size, a + (child + 1) * size) < 0) child++;
            if (compare(a + root * size, a + child * size) >= 0) break;
            swap_items(a + root * size, a + child * size, size);
        }
    }
}

void *bsearch(const void *key, const void *base, size_t count, size_t size, int (*compare)(const void *, const void *)) {
    size_t low = 0;
    while (low < count) {
        size_t mid = low + (count - low) / 2;
        const char *at = (const char *)base + mid * size;
        int c = compare(key, at);
        if (!c) return (void *)at;
        if (c > 0) low = mid + 1;
        else count = mid;
    }
    return 0;
}

/* =====================================================================
 * -----| printf |-----
 * ================================================================== */

typedef struct Out {
    char *to;
    size_t size, len;
} Out;

static void put(Out *o, char c) {
    if (o->len + 1 < o->size) o->to[o->len] = c;
    o->len++;
}

/* `text` in a field of `width`: `sign` first, then zeros or spaces. */
static void put_field(Out *o, const char *sign, const char *text, size_t n, int width, int left, int zeros) {
    int pad = width - (int)strlen(sign) - (int)n;
    if (!left && !zeros)
        for (; pad > 0; pad--) put(o, ' ');
    while (*sign) put(o, *sign++);
    if (!left)
        for (; pad > 0; pad--) put(o, '0');
    while (n--) put(o, *text++);
    for (; pad > 0; pad--) put(o, ' ');
}

/* v's first `count` digits (at most 17) with *exp10 so that
 * v = d.ddd * 10^*exp10. */
static void digits_of(double v, int count, char *out, int *exp10) {
    int e = 0;
    if (v > 0) {
        /* From the binary exponent, then put right. */
        uint64_t bits;
        memcpy(&bits, &v, 8);
        int e2 = (int)(bits >> 52 & 0x7ff) - 1023;
        if (e2 == -1023) e2 -= 10;
        e = (int)((double)e2 * 0.30102999566398120);
        double t = scale10(v, -e);
        while (t >= 10) t = scale10(v, -++e);
        while (t < 1) t = scale10(v, -(--e));
    }
    double scaled = v > 0 ? scale10(v, count - 1 - e) : 0;
    uint64_t m = (uint64_t)scaled;
    double rest = scaled - (double)m;
    if (rest > 0.5 || (rest == 0.5 && (m & 1))) m++;
    uint64_t top = 1;
    for (int i = 0; i < count; i++) top *= 10;
    if (m >= top) {
        m /= 10;
        e++;
    }
    for (int i = count; i--; m /= 10) out[i] = (char)('0' + m % 10);
    *exp10 = e;
}

static size_t fixed(double v, int prec, char *out) {
    size_t n = 0;
    char d[40];
    int e;
    if (v < 1e18 && prec <= 17) {
        /* The whole part and the fraction, each exact, as integers. */
        uint64_t whole = (uint64_t)v, unit = 1;
        for (int i = 0; i < prec; i++) unit *= 10;
        /* fraction = m / 2^down, and m * unit fits 128 bits. */
        uint64_t bits, m, part = 0;
        double fraction = v - (double)whole;
        memcpy(&bits, &fraction, 8);
        int down = 1075 - (int)(bits >> 52);
        m = (bits & 0xfffffffffffffull) | 1ull << 52;
        if (fraction > 0 && down < 127) {
            unsigned __int128 scaled = (unsigned __int128)m * unit, half = (unsigned __int128)1 << (down - 1);
            part = (uint64_t)(scaled >> down);
            unsigned __int128 rest = scaled & (half * 2 - 1);
            if (rest > half || (rest == half && ((prec ? part : whole) & 1))) part++;
        }
        if (part >= unit) {
            part -= unit;
            whole++;
        }
        for (e = 0; whole || !e; whole /= 10) d[e++] = (char)('0' + whole % 10);
        while (e) out[n++] = d[--e];
        if (!prec) return n;
        out[n++] = '.';
        for (int i = prec; i--; part /= 10) out[n + (size_t)i] = (char)('0' + part % 10);
        return n + (size_t)prec;
    }
    /* Bigger, or finer, than a double's 17 digits: then zeros. */
    digits_of(v, 17, d, &e);
    if (e < 0) out[n++] = '0';
    for (int i = 0; i <= e; i++) out[n++] = i < 17 ? d[i] : '0';
    if (prec) out[n++] = '.';
    for (int i = 0; i < prec; i++) {
        int at = e + 1 + i;
        out[n++] = at < 0 || at >= 17 ? '0' : d[at];
    }
    return n;
}

static size_t scientific(double v, int prec, char *out, int *exp10) {
    char d[17];
    int have = prec + 1 > 17 ? 17 : prec + 1;
    digits_of(v, have, d, exp10);
    size_t n = 0;
    out[n++] = d[0];
    if (prec) out[n++] = '.';
    for (int i = 1; i <= prec; i++) out[n++] = i < have ? d[i] : '0';
    int e = *exp10;
    out[n++] = 'e';
    out[n++] = e < 0 ? '-' : '+';
    if (e < 0) e = -e;
    if (e >= 100) out[n++] = (char)('0' + e / 100);
    out[n++] = (char)('0' + e / 10 % 10);
    out[n++] = (char)('0' + e % 10);
    return n;
}

int vsnprintf(char *to, size_t size, const char *format, va_list args) {
    Out o = { to, size, 0 };
    for (const char *f = format; *f; f++) {
        if (*f != '%') {
            put(&o, *f);
            continue;
        }
        f++;
        int left = 0, zeros = 0, plus = 0, space = 0, alt = 0;
        for (;; f++) {
            if (*f == '-') left = 1;
            else if (*f == '0') zeros = 1;
            else if (*f == '+') plus = 1;
            else if (*f == ' ') space = 1;
            else if (*f == '#') alt = 1;
            else break;
        }
        int width = 0, prec = -1, lng = 0;
        if (*f == '*') {
            width = va_arg(args, int);
            if (width < 0) {
                left = 1;
                width = -width;
            }
            f++;
        } else {
            while (isdigit(*f)) width = width * 10 + (*f++ - '0');
        }
        if (*f == '.') {
            prec = 0;
            if (*++f == '*') {
                prec = va_arg(args, int);
                f++;
            } else {
                while (isdigit(*f)) prec = prec * 10 + (*f++ - '0');
            }
        }
        /* lng: 1 for a long, 2 for 64 bits, -1 a short, -2 a char. */
        for (;; f++) {
            if (*f == 'l') lng++;
            else if (*f == 'h') lng--;
            else if (*f == 'z' || *f == 't' || *f == 'j') lng = 2;
            else break;
        }
        char buf[512];
        const char *sign = "";
        switch (*f) {
        case 0: goto done;
        case '%': put(&o, '%'); break;
        case 'c': {
            char c = (char)va_arg(args, int);
            put_field(&o, "", &c, 1, width, left, 0);
            break;
        }
        case 's': {
            const char *s = va_arg(args, const char *);
            if (!s) s = "(null)";
            put_field(&o, "", s, prec >= 0 ? strnlen(s, (size_t)prec) : strlen(s), width, left, 0);
            break;
        }
        case 'd': case 'i': case 'u': case 'x': case 'X': case 'o': case 'p': {
            unsigned long long v;
            unsigned base = *f == 'x' || *f == 'X' || *f == 'p' ? 16 : *f == 'o' ? 8 : 10;
            if (*f == 'p') {
                v = (uintptr_t)va_arg(args, void *);
                alt = 1;
            } else if (*f == 'd' || *f == 'i') {
                long long s = lng >= 2 ? va_arg(args, long long) : lng == 1 ? va_arg(args, long) : va_arg(args, int);
                if (lng == -1) s = (short)s;
                if (lng <= -2) s = (signed char)s;
                sign = s < 0 ? "-" : plus ? "+" : space ? " " : "";
                v = s < 0 ? 0 - (unsigned long long)s : (unsigned long long)s;
            } else {
                v = lng >= 2 ? va_arg(args, unsigned long long) : lng == 1 ? va_arg(args, unsigned long) : va_arg(args, unsigned);
                if (lng == -1) v = (unsigned short)v;
                if (lng <= -2) v = (unsigned char)v;
            }
            if (alt && base == 16 && v) sign = *f == 'X' ? "0X" : "0x";
            char *at = buf + sizeof buf;
            const char *set = *f == 'X' ? "0123456789ABCDEF" : "0123456789abcdef";
            int n = 0;
            for (; v; v /= base, n++) *--at = set[v % base];
            int least = prec < 0 ? 1 : prec > 400 ? 400 : prec;
            if (alt && base == 8 && least <= n) least = n + 1;
            for (; n < least; n++) *--at = '0';
            put_field(&o, sign, at, (size_t)n, width, left, zeros && prec < 0);
            break;
        }
        case 'f': case 'F': case 'e': case 'E': case 'g': case 'G': {
            double v = va_arg(args, double);
            int neg = __builtin_signbit(v) != 0;
            sign = neg ? "-" : plus ? "+" : space ? " " : "";
            if (neg) v = -v;
            if (!isfinite(v)) {
                put_field(&o, sign, isnan(v) ? "nan" : "inf", 3, width, left, 0);
                break;
            }
            if (prec < 0) prec = 6;
            if (prec > 100) prec = 100;
            size_t n;
            int e, kind = *f | 32;
            if (kind == 'g') {
                int p = prec ? prec : 1;
                scientific(v, p - 1, buf, &e);
                if (e < -4 || e >= p) n = scientific(v, p - 1, buf, &e);
                else n = fixed(v, p - 1 - e, buf);
                if (!alt) {
                    /* Zeros at the end of the fraction go. */
                    char *exp = memchr(buf, 'e', n), *point = memchr(buf, '.', n);
                    size_t tail = exp ? (size_t)(buf + n - exp) : 0, body = n - tail;
                    if (point) {
                        while (buf[body - 1] == '0') body--;
                        if (buf[body - 1] == '.') body--;
                    }
                    memmove(buf + body, buf + n - tail, tail);
                    n = body + tail;
                }
            } else if (kind == 'f') {
                n = fixed(v, prec, buf);
            } else {
                n = scientific(v, prec, buf, &e);
            }
            if (*f < 'a')
                for (size_t i = 0; i < n; i++) buf[i] = (char)toupper(buf[i]);
            put_field(&o, sign, buf, n, width, left, zeros);
            break;
        }
        default: /* not one of printf's: as it is */
            put(&o, '%');
            put(&o, *f);
        }
    }
done:
    if (size) to[o.len < size ? o.len : size - 1] = 0;
    return (int)o.len;
}

int snprintf(char *to, size_t size, const char *format, ...) {
    va_list args;
    va_start(args, format);
    int n = vsnprintf(to, size, format, args);
    va_end(args);
    return n;
}

int sprintf(char *to, const char *format, ...) {
    va_list args;
    va_start(args, format);
    int n = vsnprintf(to, (size_t)1 << 31, format, args);
    va_end(args);
    return n;
}

/* =====================================================================
 * -----| files |-----
 * ================================================================== */

struct VeilFile {
    VeilHandle handle; /* 0: the console */
    uint64_t at;
    int eof, error;
    char *path;
    /* What was read ahead: `have` bytes from `from` in the file. */
    uint64_t from;
    uint32_t have;
    unsigned char ahead[1024];
};

static struct VeilFile console;
FILE *const veil_stdout = &console;
static long long last_error;

long long veil_last_error(void) { return last_error; }
/* For veil_app.c. */
void veil_set_last_error(long long s) { last_error = s; }

FILE *fopen(const char *path, const char *mode) {
    int more = strchr(mode, '+') != 0;
    uint32_t flags;
    switch (mode[0]) {
    case 'r': flags = VEIL_OPEN_READ | (more ? VEIL_OPEN_WRITE : 0); break;
    case 'w': flags = VEIL_OPEN_WRITE | VEIL_OPEN_CREATE | VEIL_OPEN_TRUNCATE | (more ? VEIL_OPEN_READ : 0); break;
    case 'a': flags = VEIL_OPEN_WRITE | VEIL_OPEN_CREATE | (more ? VEIL_OPEN_READ : 0); break;
    default: last_error = VEIL_INVALID_ARGUMENT; return 0;
    }
    VeilHandle h;
    VeilStatus s = veil_file_open(path, strlen(path), flags, &h);
    if (s < 0) {
        last_error = s;
        return 0;
    }
    FILE *f = calloc(1, sizeof *f);
    if (!f) {
        veil_file_close(h);
        last_error = VEIL_NO_MEMORY;
        return 0;
    }
    f->handle = h;
    f->path = strdup(path);
    if (mode[0] == 'a') {
        VeilFileInfo info = { sizeof info, 0, 0, 0 };
        if (veil_file_stat(path, strlen(path), &info) >= 0) f->at = info.length;
    }
    return f;
}

int fclose(FILE *f) {
    if (!f || f == &console) return EOF;
    VeilStatus s = veil_file_close(f->handle);
    free(f->path);
    free(f);
    return s < 0 ? EOF : 0;
}

size_t fread(void *to, size_t size, size_t count, FILE *f) {
    if (!size || !count || f == &console) return 0;
    size_t want = size * count, done = 0;
    while (done < want) {
        if (f->at >= f->from && f->at < f->from + f->have) {
            size_t n = (size_t)(f->from + f->have - f->at);
            if (n > want - done) n = want - done;
            memcpy((char *)to + done, f->ahead + (f->at - f->from), n);
            f->at += n;
            done += n;
            continue;
        }
        uint64_t n = 0;
        VeilStatus s;
        int big = want - done >= sizeof f->ahead;
        if (big) s = veil_file_read(f->handle, f->at, (char *)to + done, want - done, &n);
        else s = veil_file_read(f->handle, f->at, f->ahead, sizeof f->ahead, &n);
        if (s < 0) {
            last_error = s;
            f->error = 1;
            break;
        }
        if (!n) {
            f->eof = 1;
            break;
        }
        if (big) {
            f->at += n;
            done += n;
        } else {
            f->from = f->at;
            f->have = (uint32_t)n;
        }
    }
    return done / size;
}

size_t fwrite(const void *from, size_t size, size_t count, FILE *f) {
    size_t want = size * count, done = 0;
    if (!want) return 0;
    if (f == &console) return veil_console_write(from, want) < 0 ? 0 : count;
    f->have = 0;
    while (done < want) {
        uint64_t n = 0;
        VeilStatus s = veil_file_write(f->handle, f->at, (const char *)from + done, want - done, &n);
        if (s < 0 || !n) {
            last_error = s < 0 ? s : VEIL_IO_ERROR;
            f->error = 1;
            break;
        }
        f->at += n;
        done += n;
    }
    return done / size;
}

int fgetc(FILE *f) {
    unsigned char c;
    return fread(&c, 1, 1, f) == 1 ? c : EOF;
}

char *fgets(char *to, int size, FILE *f) {
    int n = 0;
    while (n + 1 < size) {
        int c = fgetc(f);
        if (c == EOF) break;
        to[n++] = (char)c;
        if (c == '\n') break;
    }
    if (!n) return 0;
    to[n] = 0;
    return to;
}

int fseek(FILE *f, long long offset, int from) {
    if (f == &console) return -1;
    long long base = 0;
    if (from == SEEK_CUR) base = (long long)f->at;
    if (from == SEEK_END) {
        VeilFileInfo info = { sizeof info, 0, 0, 0 };
        VeilStatus s = f->path ? veil_file_stat(f->path, strlen(f->path), &info) : VEIL_NO_MEMORY;
        if (s < 0) {
            last_error = s;
            return -1;
        }
        base = (long long)info.length;
    }
    if (base + offset < 0) return -1;
    f->at = (uint64_t)(base + offset);
    f->eof = 0;
    return 0;
}

long long ftell(FILE *f) { return (long long)f->at; }
void rewind(FILE *f) {
    f->error = 0;
    fseek(f, 0, SEEK_SET);
}
int feof(FILE *f) { return f->eof; }
int ferror(FILE *f) { return f->error; }
int fflush(FILE *f) { return !f || f == &console || veil_file_sync(f->handle) >= 0 ? 0 : EOF; }

int fputs(const char *s, FILE *f) {
    size_t n = strlen(s);
    return !n || fwrite(s, 1, n, f) == n ? 0 : EOF;
}
int fputc(int c, FILE *f) {
    char b = (char)c;
    return fwrite(&b, 1, 1, f) == 1 ? (unsigned char)b : EOF;
}
int putchar(int c) { return fputc(c, &console); }

int vfprintf(FILE *f, const char *format, va_list args) {
    char small[512], *text = small;
    va_list again;
    va_copy(again, args);
    int n = vsnprintf(small, sizeof small, format, args);
    if ((size_t)n >= sizeof small && (text = malloc((size_t)n + 1))) vsnprintf(text, (size_t)n + 1, format, again);
    va_end(again);
    if (!text) return -1;
    size_t ok = n ? fwrite(text, 1, (size_t)n, f) : 0;
    if (text != small) free(text);
    return ok == (size_t)n ? n : -1;
}
int vprintf(const char *format, va_list args) { return vfprintf(&console, format, args); }
int fprintf(FILE *f, const char *format, ...) {
    va_list args;
    va_start(args, format);
    int n = vfprintf(f, format, args);
    va_end(args);
    return n;
}
int printf(const char *format, ...) {
    va_list args;
    va_start(args, format);
    int n = vfprintf(&console, format, args);
    va_end(args);
    return n;
}
int puts(const char *s) { return printf("%s\n", s) < 0 ? EOF : 0; }

/* =====================================================================
 * -----| maths |-----
 * ================================================================== */

static uint64_t bits_of(double x) {
    uint64_t b;
    memcpy(&b, &x, 8);
    return b;
}
static double from_bits(uint64_t b) {
    double x;
    memcpy(&x, &b, 8);
    return x;
}

double fabs(double x) { return from_bits(bits_of(x) & ~(1ull << 63)); }
double sqrt(double x) {
    __asm__("sqrtsd %0, %0" : "+x"(x));
    return x;
}
double trunc(double x) {
    /* Past 2^52 there is no fraction. */
    if (!(fabs(x) < 4503599627370496.0)) return x;
    double t = (double)(long long)x;
    return t == 0 ? from_bits(bits_of(x) & 1ull << 63) : t;
}
double floor(double x) {
    double t = trunc(x);
    return t > x ? t - 1 : t;
}
double ceil(double x) {
    double t = trunc(x);
    return t < x ? t + 1 : t;
}
double round(double x) {
    double t = trunc(x);
    return fabs(x - t) >= 0.5 ? t + (x < 0 ? -1 : 1) : t;
}
double fmin(double a, double b) { return isnan(a) || b < a ? b : a; }
double fmax(double a, double b) { return isnan(a) || b > a ? b : a; }

double fmod(double x, double y) {
    double a = fabs(x), b = fabs(y);
    if (!isfinite(x) || isnan(y) || b == 0) return NAN;
    while (a >= b) {
        /* b * 2^k, the largest not above a: each step is exact. */
        double t = b;
        int k = (int)(bits_of(a) >> 52) - (int)(bits_of(b) >> 52);
        if (k > 0 && bits_of(b) >> 52) t = from_bits(bits_of(b) + ((uint64_t)k << 52));
        else while (t + t <= a) t += t;
        if (t > a) t *= 0.5;
        a -= t;
    }
    return bits_of(x) >> 63 ? -a : a;
}

/* sin and cos on [-pi/4, pi/4]. */
static double sin_near(double x) {
    double z = x * x;
    return x + x * z * (-1.66666666666666324348e-01 + z * (8.33333333332248946124e-03 + z * (-1.98412698298579493134e-04 + z * (2.75573137070700676789e-06 + z * (-2.50507602534068634195e-08 + z * 1.58969099521155010221e-10)))));
}
static double cos_near(double x) {
    double z = x * x;
    return 1 - 0.5 * z + z * z * (4.16666666666666019037e-02 + z * (-1.38888888888741095749e-03 + z * (2.48015872894767294178e-05 + z * (-2.75573143513906633035e-07 + z * (2.08757232129817482790e-09 + z * -1.13596475577881948265e-11)))));
}
/* x less a whole number of quarter turns; which quarter. */
static int quarter(double *x) {
    if (!isfinite(*x)) {
        *x = NAN;
        return 0;
    }
    if (fabs(*x) > 1e9) *x = fmod(*x, 2 * M_PI);
    double n = floor(*x * (2 / M_PI) + 0.5);
    /* pi/2 in three parts, so that little is lost. */
    *x = ((*x - n * 1.57079632673412561417e+00) - n * 6.07710050630396597660e-11) - n * 2.02226624879595063154e-21;
    return (int)((long long)n & 3);
}
double sin(double x) {
    int q = quarter(&x);
    double v = q & 1 ? cos_near(x) : sin_near(x);
    return q & 2 ? -v : v;
}
double cos(double x) {
    int q = quarter(&x);
    double v = q & 1 ? sin_near(x) : cos_near(x);
    return q == 1 || q == 2 ? -v : v;
}
double tan(double x) {
    int q = quarter(&x);
    double s = sin_near(x), c = cos_near(x);
    return q & 1 ? -c / s : s / c;
}

double atan(double x) {
    if (isnan(x)) return x;
    double a = fabs(x), add = 0;
    if (a > 1) {
        add = M_PI_2;
        a = -1 / a;
    }
    /* Halve the angle twice, then the series. */
    a = a / (1 + sqrt(1 + a * a));
    a = a / (1 + sqrt(1 + a * a));
    double z = a * a, sum = 0;
    for (int k = 27; k >= 1; k -= 2) sum = 1.0 / k - z * sum;
    double v = add + 4 * a * sum;
    return x < 0 ? -v : v;
}
double atan2(double y, double x) {
    if (isnan(x) || isnan(y)) return NAN;
    if (y == 0 && x == 0) return bits_of(x) >> 63 ? (bits_of(y) >> 63 ? -M_PI : M_PI) : y;
    if (isinf(x) && isinf(y)) {
        x = x > 0 ? 1 : -1;
        y = y > 0 ? 1 : -1;
    }
    if (fabs(x) < fabs(y)) return (y > 0 ? M_PI_2 : -M_PI_2) - atan(x / y);
    double v = atan(y / x);
    return x > 0 ? v : bits_of(y) >> 63 ? v - M_PI : v + M_PI;
}
double asin(double x) { return fabs(x) > 1 ? NAN : atan2(x, sqrt((1 - x) * (1 + x))); }
double acos(double x) { return fabs(x) > 1 ? NAN : atan2(sqrt((1 - x) * (1 + x)), x); }

#define LN2_HIGH 6.93147180369123816490e-01
#define LN2_LOW 1.90821492927058770002e-10

double exp(double x) {
    if (isnan(x)) return x;
    if (x > 709.782712893384) return INFINITY;
    if (x < -745.133219101941) return 0;
    double n = floor(x / (LN2_HIGH + LN2_LOW) + 0.5);
    double r = (x - n * LN2_HIGH) - n * LN2_LOW, sum = 1;
    for (int k = 13; k >= 1; k--) sum = 1 + r * sum / k;
    int e = (int)n;
    /* In two steps: 2^e alone can be out of range. */
    int half = e / 2;
    return sum * from_bits((uint64_t)(1023 + half) << 52) * from_bits((uint64_t)(1023 + e - half) << 52);
}
double log(double x) {
    if (isnan(x) || x < 0) return NAN;
    if (x == 0) return -INFINITY;
    if (isinf(x)) return x;
    int e = 0;
    if (x < 2.2250738585072014e-308) {
        x *= 18014398509481984.0; /* 2^54 */
        e = -54;
    }
    e += (int)(bits_of(x) >> 52) - 1023;
    double m = from_bits((bits_of(x) & 0xfffffffffffffull) | 1023ull << 52);
    if (m > M_SQRT2) {
        m *= 0.5;
        e++;
    }
    double s = (m - 1) / (m + 1), z = s * s, sum = 0;
    for (int k = 21; k >= 1; k -= 2) sum = 1.0 / k + z * sum;
    return e * LN2_HIGH + (2 * s * sum + e * LN2_LOW);
}
double log2(double x) { return log(x) * 1.44269504088896340736; }
double log10(double x) { return log(x) * 0.43429448190325182765; }

double pow(double x, double y) {
    if (y == 0 || x == 1) return 1;
    if (isnan(x) || isnan(y)) return NAN;
    double whole = trunc(y);
    int odd = whole == y && fabs(y) < 9007199254740992.0 && ((long long)y & 1);
    /* Small whole powers exactly as multiplying does. */
    if (whole == y && fabs(y) <= 64) {
        double v = 1, b = x;
        for (int n = (int)fabs(y); n; n >>= 1, b *= b)
            if (n & 1) v *= b;
        return y < 0 ? 1 / v : v;
    }
    if (x < 0 && whole != y && isfinite(y)) return NAN;
    double a = fabs(x);
    double v = a == 0 ? (y < 0 ? INFINITY : 0) : a == 1 ? 1 : exp(y * log(a));
    return x < 0 && odd ? -v : v;
}
double hypot(double x, double y) {
    x = fabs(x);
    y = fabs(y);
    if (isinf(x) || isinf(y)) return INFINITY;
    double big = fmax(x, y), small = fmin(x, y);
    if (big == 0) return 0;
    small /= big;
    return big * sqrt(1 + small * small);
}

#define FLOAT1(name) \
    float name##f(float x) { return (float)name((double)x); }
#define FLOAT2(name) \
    float name##f(float x, float y) { return (float)name((double)x, (double)y); }
FLOAT1(fabs) FLOAT1(sqrt) FLOAT1(floor) FLOAT1(ceil) FLOAT1(trunc) FLOAT1(round)
FLOAT1(sin) FLOAT1(cos) FLOAT1(tan) FLOAT1(asin) FLOAT1(acos) FLOAT1(atan) FLOAT1(exp) FLOAT1(log)
FLOAT2(fmod) FLOAT2(fmin) FLOAT2(fmax) FLOAT2(atan2) FLOAT2(pow) FLOAT2(hypot)
