// Virtual memory as Windows keeps it (BROWSER_DESIGN.md, B2): commit state and
// protection for each page, memory that costs nothing until it's touched,
// guard pages, and changes that every CPU sees.
// mem1: every check. No C runtime and no SDK, so it builds anywhere with
// clang (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef unsigned short W;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)
typedef struct { U64 base, alloc; U32 aprot, pad; U64 size; U32 state, prot, type, pad2; } MBI;

IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP int ReadFile(H, void *, U32, U32 *, void *);
IMP int CreatePipe(H *, H *, void *, U32);
IMP void ExitProcess(U32);
IMP U32 GetLastError(void);
IMP void SetLastError(U32);
IMP void *VirtualAlloc(void *, U64, U32, U32);
IMP int VirtualFree(void *, U64, U32);
IMP int VirtualProtect(void *, U64, U32, U32 *);
IMP U64 VirtualQuery(const void *, MBI *, U64);
IMP H AddVectoredExceptionHandler(U32, long (*)(void ***));
IMP H CreateThread(void *, U64, U32 (*)(void *), void *, U32, U32 *);
IMP U32 WaitForSingleObject(H, U32);
IMP int QueryPerformanceCounter(U64 *);
IMP int QueryPerformanceFrequency(U64 *);
IMP int GlobalMemoryStatusEx(void *);
IMP void Sleep(U32);

#define COMMIT 0x1000
#define RESERVE 0x2000
#define DECOMMIT 0x4000
#define RELEASE 0x8000
#define FREE 0x10000
#define RO 2
#define RW 4
#define GUARD 0x100
#define PG 0x1000ull
#define MB 0x100000ull

static int failed;
int _fltused;
void *memset(void *d, int c, U64 n) { U8 *p = d; while (n--) *p++ = c; return d; }

static void out(const char *s) {
    U32 n = 0, w;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &w, 0);
}
static char *hex(char *p, U64 v) {
    for (int i = 60; i >= 0; i -= 4) if (v >> i || !i) *p++ = "0123456789abcdef"[v >> i & 15];
    return p;
}
static void check(const char *what, int ok, U64 got) {
    char b[160], *p = b;
    if (ok) return;
    failed++;
    for (const char *s = "FAIL "; *s;) *p++ = *s++;
    while (*what) *p++ = *what++;
    for (const char *s = ": got "; *s;) *p++ = *s++;
    p = hex(p, got);
    *p++ = '\n', *p = 0;
    out(b);
}
#define IS(what, v, want) do { U64 v_ = (U64)(v); check(what, v_ == (U64)(want), v_); } while (0)
#define ERR(what, v, want) do { SetLastError(0); U64 v_ = (U64)(v); U32 e_ = GetLastError(); check(what, !v_ && e_ == (want), v_ ? v_ : e_); } while (0)

// What's at p: from its page on, that much, in that state.
static void at(const char *what, U8 *p, U64 size, U32 state, U32 prot) {
    MBI m;
    memset(&m, 0xCC, sizeof m);
    VirtualQuery(p, &m, sizeof m);
    if (m.base == ((U64)p & ~(PG - 1)) && m.size == size && m.state == state && m.prot == prot) return;
    char b[200], *q = b;
    failed++;
    for (const char *s = "FAIL "; *s;) *q++ = *s++;
    while (*what) *q++ = *what++;
    for (const char *s = ": base+"; *s;) *q++ = *s++;
    q = hex(q, m.base - ((U64)p & ~(PG - 1)));
    for (const char *s = " size "; *s;) *q++ = *s++;
    q = hex(q, m.size);
    for (const char *s = " state "; *s;) *q++ = *s++;
    q = hex(q, m.state);
    for (const char *s = " protect "; *s;) *q++ = *s++;
    q = hex(q, m.prot);
    *q++ = '\n', *q = 0;
    out(b);
}

// -----| touching memory that may not be there |-----
//
// The handler steps over the access: the two that can fault are 2 bytes each.

static volatile U32 raised;
static volatile U64 raised_flags;
static volatile U64 raised_at;
static long handler(void ***info) {
    { U64 f; __asm__ volatile("pushfq; popq %0" : "=r"(f)); raised_flags = f; }
    U32 *rec = (U32 *)info[0];
    U64 *ctx = (U64 *)info[1];
    raised = rec[0];
    raised_at = *(U64 *)(rec + 10);
    ctx[0xF8 / 8] += 2;
    return -1;
}
static __attribute__((noinline)) U32 peek(volatile void *p) {
    raised = 0;
    __asm__ volatile(".byte 0x8a, 0x01" : : "c"(p) : "rax", "memory"); // mov al, [rcx]
    return raised;
}
static __attribute__((noinline)) U32 poke(volatile void *p, U8 v) {
    raised = 0;
    __asm__ volatile(".byte 0x88, 0x01" : : "c"(p), "a"(v) : "memory"); // mov [rcx], al
    return raised;
}

static U64 now_us(void) {
    U64 c, f;
    QueryPerformanceCounter(&c), QueryPerformanceFrequency(&f);
    return c * 1000000 / f;
}
static U64 available(void) {
    U64 m[8] = { 64 };
    GlobalMemoryStatusEx(m);
    return m[2];
}

static void pages(void) {
    U32 old = 0;
    U8 *p = VirtualAlloc(0, 16 * MB, RESERVE, RW);
    at("reserved", p, 16 * MB, RESERVE, 0);
    IS("touching it", peek(p), 0xC0000005);
    IS("committing 2 pages", VirtualAlloc(p + MB, 2 * PG, COMMIT, RW), p + MB);
    at("before them", p, MB, RESERVE, 0);
    at("them", p + MB, 2 * PG, COMMIT, RW);
    at("from the second", p + MB + PG + 123, PG, COMMIT, RW);
    at("after them", p + MB + 2 * PG, 15 * MB - 2 * PG, RESERVE, 0);
    IS("writing the first", poke(p + MB, 11), 0);
    IS("and the second", poke(p + MB + PG, 22), 0);
    IS("not the next", poke(p + MB + 2 * PG, 1), 0xC0000005);
    IS("at that address", raised_at, p + MB + 2 * PG);
    IS("across a page edge", VirtualAlloc(p + MB - 1, 2, COMMIT, RW), p + MB - PG);
    at("takes both pages", p + MB - PG, 3 * PG, COMMIT, RW);
    IS("and keeps what was there", p[MB], 11);

    IS("one read-only", VirtualProtect(p + MB, 1, RO, &old), 1);
    IS("it was", old, RW);
    at("split off", p + MB, PG, COMMIT, RO);
    at("the next as before", p + MB + PG, PG, COMMIT, RW);
    IS("reading it", peek(p + MB), 0);
    IS("writing it", poke(p + MB, 1), 0xC0000005);
    IS("no access", VirtualProtect(p + MB, PG, 1, &old), 1);
    IS("it was read-only", old, RO);
    IS("reading that", peek(p + MB), 0xC0000005);
    VirtualProtect(p + MB, PG, RW, &old);
    IS("back with its contents", p[MB], 11);
    ERR("protecting reserved pages", VirtualProtect(p, PG, RO, &old), 487);
    ERR("or some of each", VirtualProtect(p + MB + PG, 2 * PG, RO, &old), 487);
    at("which changes neither", p + MB + PG, PG, COMMIT, RW);
    IS("committing again, read-only", VirtualAlloc(p + MB, PG, COMMIT, RO), p + MB);
    at("changes the protection", p + MB, PG, COMMIT, RO);
    IS("not the contents", p[MB], 11);

    IS("decommitting one", VirtualFree(p + MB, PG, DECOMMIT), 1);
    at("reserved again", p + MB, PG, RESERVE, 0);
    IS("not there", peek(p + MB), 0xC0000005);
    IS("the next still is", p[MB + PG], 22);
    VirtualAlloc(p + MB, PG, COMMIT, RW);
    IS("back as zeros", p[MB], 0);
    IS("decommitting all of it", VirtualFree(p, 0, DECOMMIT), 1);
    at("one reservation", p, 16 * MB, RESERVE, 0);
    ERR("releasing with a size", VirtualFree(p, 16 * MB, RELEASE), 87);
    ERR("releasing from the middle", VirtualFree(p + MB, 0, RELEASE), 487);
    IS("releasing", VirtualFree(p, 0, RELEASE), 1);
    MBI m;
    VirtualQuery(p, &m, sizeof m);
    check("free", m.state == FREE && m.size >= 16 * MB && !m.alloc && m.prot == 1, m.size);
    ERR("again", VirtualFree(p, 0, RELEASE), 487);
    ERR("committing what isn't reserved", VirtualAlloc(p, PG, COMMIT, RW), 487);
    ERR("protecting it", VirtualProtect(p, PG, RO, &old), 487);
    IS("reserving it by address", VirtualAlloc(p + 0x1234, PG, RESERVE, RO), p);
    at("from the 64 KiB before", p, 3 * PG, RESERVE, 0);
    VirtualQuery(p, &m, sizeof m);
    IS("the protection asked for", m.aprot, RO);
    ERR("reserving it twice", VirtualAlloc(p, PG, RESERVE, RW), 487);
    VirtualFree(p, 0, RELEASE);
    ERR("no size", VirtualAlloc(0, 0, RESERVE, RW), 87);
    ERR("a protection there isn't", VirtualAlloc(0, PG, RESERVE, 3), 87);
    ERR("too much to commit", VirtualAlloc(0, 1ull << 40, RESERVE | COMMIT, RW), 1455);
}

static void guard(void) {
    U8 *p = VirtualAlloc(0, 4 * PG, RESERVE | COMMIT, RW);
    U32 old = 0;
    VirtualProtect(p + PG, PG, RW | GUARD, &old);
    at("a guard page", p + PG, PG, COMMIT, RW | GUARD);
    IS("the first touch", poke(p + PG + 5, 1), 0x80000001);
    IS("where", raised_at, p + PG + 5);
    IS("the second", poke(p + PG + 5, 1), 0);
    at("no guard now", p + PG, 3 * PG, COMMIT, RW);
    VirtualFree(p, 0, RELEASE);
}

static void lazy(void) {
    U64 free0 = available(), t = now_us();
    U8 *p = VirtualAlloc(0, 256 * MB, RESERVE | COMMIT, RW);
    t = now_us() - t;
    check("256 MB committed", p != 0, GetLastError());
    check("within 50 ms", t < 50000, t);
    U64 free1 = available();
    check("using next to none", free0 - free1 < 4 * MB || free1 > free0, free0 - free1);
    U64 sum = 0;
    for (U64 i = 0; i < 256 * MB; i += MB) sum += p[i], p[i] = 1;
    IS("zeros", sum, 0);
    IS("the kernel's writes land too", VirtualFree(p, 0, RELEASE), 1);
    U64 free2 = available();
    check("all given back", free0 - free2 < 4 * MB || free2 > free0, free0 - free2);

    // V8's cage: a huge reservation with a little of it used.
    t = now_us();
    p = VirtualAlloc(0, 1ull << 40, RESERVE, 1);
    check("1 TB reserved", p != 0, GetLastError());
    IS("a page in its middle", VirtualAlloc(p + (1ull << 39), PG, COMMIT, RW), p + (1ull << 39));
    p[1ull << 39] = 1;
    at("found from the start", p, 1ull << 39, RESERVE, 0);
    IS("released", VirtualFree(p, 0, RELEASE), 1);
    t = now_us() - t;
    check("within 100 ms", t < 100000, t);

    // The kernel writing to pages nothing has touched.
    H r, w;
    U32 n;
    CreatePipe(&r, &w, 0, 0);
    WriteFile(w, "hello", 5, &n, 0);
    p = VirtualAlloc(0, 2 * PG, RESERVE | COMMIT, RW);
    IS("reading into fresh memory", ReadFile(r, p + PG - 2, 5, &n, 0), 1);
    check("across its pages", n == 5 && p[PG - 2] == 'h' && p[PG + 2] == 'o', n);
    WriteFile(w, "hello", 5, &n, 0);
    VirtualFree(p, 2 * PG, DECOMMIT);
    ERR("into none", ReadFile(r, p, 5, &n, 0), 998);
    VirtualFree(p, 0, RELEASE);
}

// -----| another CPU |-----

// Spin while `cond`. A short wait stays in user mode, so what this CPU
// remembers of the page tables isn't dropped by a switch; a long one means
// there's only one CPU for programs, which the other thread needs.
#define WAIT(cond) do { for (U32 n_ = 0; cond; n_++) if (n_ >> 14) Sleep(0); } while (0)

static U8 *volatile shared;
static volatile U32 stop, turn, wrong, rounds;
static U32 other(void *arg) {
    // Keeps the page in its TLB, and looks again after each change.
    U32 seen = 0, idle = 0;
    while (!stop) {
        U8 v = shared[0];
        if (turn != seen) {
            seen = turn;
            v = *(volatile U8 *)shared;
            if (v != (U8)seen) wrong++;
            shared[1] = seen;
            rounds = seen;
        } else if (++idle >> 20) {
            Sleep(0);
        }
    }
    return 0;
}

static void cpus(void) {
    U32 lost = 0;
    U8 *p = VirtualAlloc(0, 2 * PG, RESERVE | COMMIT, RW);
    // Both CPUs have the page all along; its protection changes and comes back.
    shared = p;
    H t = CreateThread(0, 0, other, 0, 0, 0);
    Sleep(50);
    U32 stale = 0;
    for (U32 i = 1; i <= 64; i++) {
        // Protection taken away while the other thread is reading.
        U32 old;
        VirtualProtect(p, PG, RO, &old);
        VirtualProtect(p, PG, RW, &old);
        p[0] = i;
        turn = i;
        U64 end = now_us() + 2000000;
        WAIT(rounds != i && now_us() < end);
        if (rounds != i) { lost++; break; }
        if (p[1] != (U8)i) stale++;
    }
    stop = 1;
    WaitForSingleObject(t, 5000);
    IS("it kept up", lost, 0);
    IS("and saw each change", wrong, 0);
    IS("and was seen", stale, 0);
    VirtualFree(p, 0, RELEASE);
}

// A page taken from under a thread that's using it. It must fault, and never
// reach whoever has the frame next.
static volatile U32 ready, gone, wrote;
static U8 *victim;
static U32 writer(void *arg) {
    for (U32 i = 1; i <= 100; i++) {
        WAIT(ready != i && !stop);
        if (stop) break;
        *(volatile U8 *)victim = 0xEE; // in this CPU's TLB now
        gone = i;
        // Until it's told the page has been taken: then one more write.
        WAIT(wrote == i - 1 && !stop);
        __asm__ volatile(".byte 0x88, 0x01" : : "c"(victim + 8), "a"(0xEE) : "memory");
        gone = i | 0x10000;
        WAIT(ready == i && !stop);
    }
    return 0;
}
static void taken(void) {
    U32 hit = 0, late = 0;
    U8 *pool = VirtualAlloc(0, 256 * PG, RESERVE, RW);
    victim = VirtualAlloc(0, PG, RESERVE | COMMIT, RW);
    stop = 0;
    H t = CreateThread(0, 0, writer, 0, 0, 0);
    for (U32 i = 1; i <= 100; i++) {
        ready = i;
        U64 end = now_us() + 2000000;
        WAIT(gone != i && now_us() < end);
        VirtualFree(victim, PG, DECOMMIT);
        // Whoever asks next is likely to get its frame.
        U8 *next = VirtualAlloc(pool, 16 * PG, COMMIT, RW);
        for (int k = 0; k < 16; k++) next[k * PG] = 1;
        raised = 0;
        wrote = i;
        WAIT(gone != (i | 0x10000) && now_us() < end);
        if (gone != (i | 0x10000)) { late++; break; }
        if (raised != 0xC0000005) hit++;
        for (int k = 0; k < 16; k++) if (next[k * PG + 8]) { hit += 1000; next[k * PG + 8] = 0; }
        VirtualFree(pool, 16 * PG, DECOMMIT);
        VirtualAlloc(victim, PG, COMMIT, RW);
    }
    stop = 1;
    WaitForSingleObject(t, 5000);
    IS("the writer kept up", late, 0);
    IS("no write got through (0x3e8 each: into other memory)", hit, 0);
    VirtualFree(victim, 0, RELEASE), VirtualFree(pool, 0, RELEASE);
}

/* A copy that goes backwards (memmove's, with the direction flag set) into
 * pages that aren't there yet: each arrives as zeros, and only it does. */
static void backwards(void) {
    enum { N = 256 };
    static U8 from[64];
    U8 *p = VirtualAlloc(0, N * PG, RESERVE | COMMIT, RW);
    U32 lost = 0, dirty = 0;
    for (int i = 0; i < 64; i++) from[i] = 0xA5;
    for (int k = 0; k < N; k++) {
        U8 *to = p + k * PG + PG - 1, *src = from + 63;
        U64 n = 64;
        __asm__ volatile("std; rep movsb; cld" : "+D"(to), "+S"(src), "+c"(n) : : "memory");
        for (int i = 0; i < PG - 64; i += 8) if (*(U64 *)(p + k * PG + i)) { dirty++; break; }
        /* All of it is in use from here on. */
        for (int i = 0; i < PG; i++) p[k * PG + i] = 0xA5;
    }
    for (int k = 0; k < N; k++) for (int i = 0; i < PG; i++) if (p[k * PG + i] != 0xA5) { lost++; break; }
    IS("backwards: pages wiped", lost, 0);
    IS("backwards: new pages that weren't zeros", dirty, 0);
    VirtualFree(p, 0, RELEASE);
    /* A handler starts with the flag clear, as compiled code expects. */
    raised = 0;
    raised_flags = ~0ull;
    __asm__ volatile("std");
    peek((void *)16);
    __asm__ volatile("cld");
    IS("backwards: raised", raised, 0xC0000005);
    IS("backwards: the handler goes forwards", raised_flags & 0x400, 0);
}

void start(void) {
    AddVectoredExceptionHandler(1, handler);
    pages();
    guard();
    lazy();
    cpus();
    taken();
    backwards();
    if (!failed) out("mem1: every check passed\n");
    ExitProcess(failed);
}
