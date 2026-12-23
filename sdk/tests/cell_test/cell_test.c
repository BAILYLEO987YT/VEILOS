/* cell_test: step N9's test of sec.cells (NATIVE_ABI_DESIGN.md §10), a
 * native app. Start it in Performance Mode (MODE PERFORMANCE, then
 * RUN /tests/cell_test.exe): some checks give a cell perf.writeback, which
 * is in its Performance profile only, and RWX memory, which only
 * Performance Mode allows.
 *
 *  1. veil_cell_start refuses what it should: a bad spec, sec.cells for
 *     the cell, an ability the app lacks, an export that isn't there or
 *     isn't code, a memory limit the cell's image doesn't fit in.
 *  2. A cell with no abilities: messages both ways; it sees no abilities
 *     and the app's mode; it can't open a file; it makes RWX memory as the
 *     mode allows (W^X is the mode's rule, not an ability).
 *  3. A cell given files.read reads a file and can't write one; what it
 *     drops is its own (the app still reads).
 *  4. The channel: the largest message and one more, a message bigger than
 *     the buffer stays, a receive times out, a filler tag is refused;
 *     3000 echoes of every size through the smallest pipe (every wrap and
 *     filler), 2000 messages into a cell that only counts them and 1000
 *     out of one (both sides wait for room); speed, printed.
 *  5. A memory limit: the cell gets what fits and no more.
 *  6. A cell that sends and returns: its code comes from veil_cell_wait,
 *     everything it sent is still read, then VEIL_GONE; a send is GONE.
 *  7. A cell that faults: a fault's code, then GONE.
 *  8. A hostile cell that writes impossible indices and frames into the
 *     channel: the app's send or receive says VEIL_BROKEN, every time.
 *  9. VEIL_CELL_MAX cells, one more is BUSY; closed, one can start again.
 * 10. A mode switch, done by hand in a terminal (MODE APP <pid> SECURITY,
 *     then PERFORMANCE): the cell follows the app; perf.writeback goes and
 *     comes back; RWX memory the cell made loses its write access. MODE APP
 *     on the cell's pid is refused (it is in its app's mode). Skipped if no
 *     switch comes within 2 minutes.
 * 11. What the app drops, the cell loses; without sec.cells no cell
 *     starts.
 * 12. It ends with two cells running: they end with it (the serial log
 *     says "cell ... ended with code 0xfffffff0", VEIL_GONE).
 * Prints "ok:" or "FAIL:" per check; exits with the number of failures. */
#include <veil.h>

/* The channel's layout (veil_abi::cell), which only veil.dll uses: the
 * hostile cell writes it by hand. */
#define CH_TO_CELL_HEAD 64
#define CH_TO_APP_TAIL 256

static uint64_t text_len(const char *s) {
    uint64_t n = 0;
    while (s[n]) n++;
    return n;
}

static void put(const char *s) { veil_console_write(s, text_len(s)); }

static void put_dec(int64_t v) {
    char b[24];
    int i = 23, neg = v < 0;
    uint64_t u = neg ? (uint64_t)-v : (uint64_t)v;
    b[i] = 0;
    do { b[--i] = (char)('0' + u % 10); u /= 10; } while (u);
    if (neg) b[--i] = '-';
    put(b + i);
}

static void put_hex(uint64_t v) {
    char b[19];
    int i = 18;
    b[i] = 0;
    do { b[--i] = "0123456789abcdef"[v & 15]; v >>= 4; } while (v);
    b[--i] = 'x';
    b[--i] = '0';
    put(b + i);
}

static int failures;

static void check(int ok, const char *what, int64_t value) {
    put(ok ? "ok: " : "FAIL: ");
    put(what);
    put(" (");
    put_dec(value);
    put(")\n");
    if (!ok) failures++;
}

static uint64_t now_ns(void) {
    uint64_t ns = 0;
    veil_sys_clock(&ns);
    return ns;
}

static void hang(void) {
    static volatile uint32_t never;
    for (;;) veil_wait(&never, 0, VEIL_WAIT_FOREVER);
}

static void copy(void *to, const void *from, uint64_t n) {
    for (uint64_t i = 0; i < n; i++) ((uint8_t *)to)[i] = ((const uint8_t *)from)[i];
}

/* The bytes of message `k`. */
static uint8_t pattern(uint64_t k, uint64_t i) { return (uint8_t)(k * 7 + i * 13 + (i >> 8)); }

/* What a sink cell counts: the same on both sides. */
typedef struct {
    uint64_t messages, bytes, sum;
} Count;

static void count_add(Count *c, const uint8_t *d, uint64_t n) {
    c->messages++;
    c->bytes += n;
    for (uint64_t i = 0; i < n; i++) c->sum = c->sum * 31 + d[i];
}

/* ----- the cells: exports of this exe ----- */

/* What the service cell does with a message, by its tag. Each one replies
 * with the same tag, except SINK (nothing) and FLOOD (FLOOD_ONE messages,
 * then FLOOD_END). */
enum {
    T_ECHO = 1,   /* the same bytes back */
    T_MODE,       /* VeilModeInfo's mode, how and abilities */
    T_OPEN,       /* a path: veil_file_open to read, its status */
    T_CREATE,     /* a path: veil_file_open to create, its status */
    T_DROP,       /* uint64_t: veil_ability_drop, its status */
    T_ALLOC,      /* uint64_t: veil_mem_alloc read/write, its status */
    T_RWX,        /* RWX memory, a `ret` in it, called: the status */
    T_SINK,       /* counted, no reply */
    T_COUNT,      /* the Count so far */
    T_FLOOD,      /* uint32_t count, size: that many messages back */
    T_FLOOD_ONE,
    T_FLOOD_END,
    T_EXIT,       /* int32_t: returns it */
};

typedef struct {
    uint32_t mode, how;
    uint64_t abilities;
} ModeReply;

static int32_t reply_status(VeilCellChannel *ch, uint32_t tag, VeilStatus s) {
    int32_t v = s;
    return veil_cell_send(ch, tag, &v, sizeof v, VEIL_WAIT_FOREVER);
}

__declspec(dllexport) int32_t cell_service(VeilCellStart *start) {
    VeilCellChannel *ch = &start->channel;
    uint64_t cap = VEIL_CELL_MESSAGE_MAX(ch->pipe_size);
    uint8_t *buf;
    if (start->size != sizeof *start || veil_mem_alloc(cap, VEIL_PROT_READ | VEIL_PROT_WRITE, (void **)&buf) != VEIL_OK)
        return 101;
    Count sunk = { 0 };
    for (;;) {
        uint32_t tag;
        uint64_t n;
        VeilStatus s = veil_cell_recv(ch, &tag, buf, cap, &n, VEIL_WAIT_FOREVER);
        if (s != VEIL_OK) return 200 - s;
        switch (tag) {
        case T_ECHO:
            s = veil_cell_send(ch, tag, buf, n, VEIL_WAIT_FOREVER);
            break;
        case T_MODE: {
            VeilModeInfo m = { .size = sizeof m };
            veil_mode_get(&m);
            ModeReply r = { m.mode, m.how, m.abilities };
            s = veil_cell_send(ch, tag, &r, sizeof r, VEIL_WAIT_FOREVER);
            break;
        }
        case T_OPEN:
        case T_CREATE: {
            VeilHandle f = 0;
            uint32_t how = tag == T_OPEN ? VEIL_OPEN_READ : VEIL_OPEN_WRITE | VEIL_OPEN_CREATE | VEIL_OPEN_TRUNCATE;
            VeilStatus r = veil_file_open((const char *)buf, n, how, &f);
            if (r == VEIL_OK) veil_file_close(f);
            s = reply_status(ch, tag, r);
            break;
        }
        case T_DROP:
        case T_ALLOC: {
            uint64_t v = 0;
            if (n == 8) copy(&v, buf, 8);
            VeilStatus r;
            if (tag == T_DROP) {
                r = veil_ability_drop(v);
            } else {
                void *p;
                r = veil_mem_alloc(v, VEIL_PROT_READ | VEIL_PROT_WRITE, &p);
                if (r == VEIL_OK) {
                    ((volatile uint8_t *)p)[0] = 1; /* it is really there */
                    veil_mem_free(p);
                }
            }
            s = reply_status(ch, tag, r);
            break;
        }
        case T_RWX: {
            void *p;
            VeilStatus r = veil_mem_alloc(4096, VEIL_PROT_READ | VEIL_PROT_WRITE | VEIL_PROT_EXECUTE, &p);
            if (r == VEIL_OK) {
                *(volatile uint8_t *)p = 0xC3; /* ret */
                ((void (*)(void))p)();
                veil_mem_free(p);
            }
            s = reply_status(ch, tag, r);
            break;
        }
        case T_SINK:
            count_add(&sunk, buf, n);
            break;
        case T_COUNT:
            s = veil_cell_send(ch, tag, &sunk, sizeof sunk, VEIL_WAIT_FOREVER);
            break;
        case T_FLOOD: {
            uint32_t a[2] = { 0, 0 };
            if (n == 8) copy(a, buf, 8);
            if (a[1] > cap) a[1] = (uint32_t)cap;
            for (uint32_t k = 0; k < a[0] && s == VEIL_OK; k++) {
                for (uint32_t i = 0; i < a[1]; i++) buf[i] = pattern(k, i);
                s = veil_cell_send(ch, T_FLOOD_ONE, buf, a[1], VEIL_WAIT_FOREVER);
            }
            if (s == VEIL_OK) s = veil_cell_send(ch, T_FLOOD_END, 0, 0, VEIL_WAIT_FOREVER);
            break;
        }
        case T_EXIT: {
            int32_t code = 0;
            if (n == 4) copy(&code, buf, 4);
            return code;
        }
        default:
            return 103;
        }
        if (s != VEIL_OK) return 300 - s;
    }
}

/* Sends `arg` messages (tag 7, 4 bytes: its number), then returns 42. */
__declspec(dllexport) int32_t cell_returns(VeilCellStart *start) {
    for (uint32_t k = 0; k < (uint32_t)start->arg; k++) {
        if (veil_cell_send(&start->channel, 7, &k, sizeof k, VEIL_WAIT_FOREVER) != VEIL_OK) return 1;
    }
    return 42;
}

/* Writes where nothing is. */
__declspec(dllexport) int32_t cell_faults(VeilCellStart *start) {
    (void)start;
    *(volatile uint32_t *)8 = 1;
    return 1;
}

/* Never returns: closed, or ended with its app. */
__declspec(dllexport) int32_t cell_hangs(VeilCellStart *start) {
    (void)start;
    hang();
    return 0;
}

/* Makes RWX code in Performance Mode, says so, then on any message writes
 * to it again: after a switch to Security Mode that write faults. */
__declspec(dllexport) int32_t cell_jit(VeilCellStart *start) {
    VeilCellChannel *ch = &start->channel;
    volatile uint8_t *p;
    VeilStatus s = veil_mem_alloc(4096, VEIL_PROT_READ | VEIL_PROT_WRITE | VEIL_PROT_EXECUTE, (void **)&p);
    if (s == VEIL_OK) {
        p[0] = 0xC3;
        ((void (*)(void))p)();
    }
    veil_cell_send(ch, 1, &s, sizeof s, VEIL_WAIT_FOREVER);
    uint32_t tag;
    uint64_t n;
    uint8_t b[8];
    if (veil_cell_recv(ch, &tag, b, sizeof b, &n, VEIL_WAIT_FOREVER) != VEIL_OK || s != VEIL_OK) return 2;
    p[1] = 0xC3; /* faults once its write access is gone */
    veil_cell_send(ch, 2, 0, 0, VEIL_WAIT_FOREVER);
    hang();
    return 0;
}

/* Writes what no honest veil.dll writes into the channel (arg says what),
 * wakes the app, then waits to be closed. */
__declspec(dllexport) int32_t cell_hostile(VeilCellStart *start) {
    uint8_t *base = (uint8_t *)start->channel.base;
    uint32_t P = start->channel.pipe_size;
    volatile uint32_t *tail = (volatile uint32_t *)(base + CH_TO_APP_TAIL);
    volatile uint32_t *data = (volatile uint32_t *)(base + VEIL_CELL_DATA_OFFSET + P);
    switch (start->arg) {
    case 1: /* a tail that isn't a whole number of frames */
        *tail = 12;
        break;
    case 2: /* more than the pipe holds */
        *tail = 2 * P;
        break;
    case 3: /* a frame longer than the largest message */
        data[0] = 0xFFFF0000u;
        data[1] = 1;
        *tail = 8;
        break;
    case 4: /* a frame running past what was published */
        data[0] = 100;
        data[1] = 1;
        *tail = 8;
        break;
    case 5: /* a filler that doesn't reach the end of the pipe */
        data[0] = 0;
        data[1] = VEIL_CELL_TAG_PAD;
        *tail = 8;
        break;
    case 6: /* the app's send: a head it never reached; then an honest
               message, so the app knows the head is written */
        *(volatile uint32_t *)(base + CH_TO_CELL_HEAD) = 0x10000000u;
        veil_cell_send(&start->channel, 9, 0, 0, VEIL_WAIT_FOREVER);
        break;
    }
    veil_wake(tail, 1);
    hang();
    return 0;
}

/* Data, not code: an export veil_cell_start must refuse. */
__declspec(dllexport) uint32_t cell_not_code = 5;

/* ----- the app ----- */

static VeilStatus start_cell(const char *name, uint64_t abilities, uint64_t arg, uint32_t pipe, uint64_t memory, VeilCellInfo *info) {
    VeilCellSpec spec = { .size = sizeof spec, .export_name = name, .export_len = text_len(name),
                          .abilities = abilities, .arg = arg, .pipe_size = pipe, .memory_max = memory };
    info->size = sizeof *info;
    return veil_cell_start(&spec, info);
}

static uint8_t *rbuf; /* replies: the largest message there is */

/* Sends a message to a service cell and takes its reply (same tag). */
static VeilStatus ask(VeilCellInfo *c, uint32_t tag, const void *d, uint64_t n, uint64_t *got) {
    VeilStatus s = veil_cell_send(&c->channel, tag, d, n, 5000);
    if (s != VEIL_OK) return s;
    uint32_t t;
    s = veil_cell_recv(&c->channel, &t, rbuf, VEIL_CELL_PIPE_MAX, got, 5000);
    if (s == VEIL_OK && t != tag) return -1000;
    return s;
}

/* The status a service cell replied, or the failure of asking. */
static VeilStatus ask_status(VeilCellInfo *c, uint32_t tag, const void *d, uint64_t n) {
    uint64_t got;
    VeilStatus s = ask(c, tag, d, n, &got);
    if (s != VEIL_OK) return -2000 + s;
    int32_t v = -3000;
    if (got == 4) copy(&v, rbuf, 4);
    return v;
}

static VeilStatus ask_u64(VeilCellInfo *c, uint32_t tag, uint64_t v) { return ask_status(c, tag, &v, sizeof v); }

static int ask_mode(VeilCellInfo *c, ModeReply *r) {
    uint64_t got;
    if (ask(c, T_MODE, 0, 0, &got) != VEIL_OK || got != sizeof *r) return 0;
    copy(r, rbuf, sizeof *r);
    return 1;
}

static int ask_count(VeilCellInfo *c, Count *r) {
    uint64_t got;
    if (ask(c, T_COUNT, 0, 0, &got) != VEIL_OK || got != sizeof *r) return 0;
    copy(r, rbuf, sizeof *r);
    return 1;
}

static const char self_exe[] = "cell_test.exe";

static int end_of(VeilCellInfo *c, int32_t *code) {
    return veil_cell_wait(c->handle, 10000, code) == VEIL_OK;
}

static int app_main(void) {
    VeilStatus s;
    VeilModeInfo mode = { .size = sizeof mode };
    veil_mode_get(&mode);
    int perf = mode.mode == VEIL_MODE_PERFORMANCE;
    put("cell_test: in ");
    put(perf ? "Performance" : "Security");
    put(" Mode\n");
    if (veil_mem_alloc(VEIL_CELL_PIPE_MAX, VEIL_PROT_READ | VEIL_PROT_WRITE, (void **)&rbuf) != VEIL_OK) {
        put("FAIL: no memory\n");
        return 1;
    }
    uint8_t *sbuf;
    if (veil_mem_alloc(VEIL_CELL_PIPE_MAX, VEIL_PROT_READ | VEIL_PROT_WRITE, (void **)&sbuf) != VEIL_OK) return 1;

    /* 1. refusals */
    VeilCellInfo c;
    VeilCellSpec bad = { .size = sizeof bad, .export_name = "cell_service", .export_len = 12 };
    VeilCellInfo info = { .size = sizeof info };
    bad.flags = 1;
    check(veil_cell_start(&bad, &info) == VEIL_INVALID_ARGUMENT, "flags: refused", 0);
    bad.flags = 0;
    bad.export_len = 0;
    check(veil_cell_start(&bad, &info) == VEIL_INVALID_ARGUMENT, "no export name: refused", 0);
    bad.export_len = VEIL_CELL_EXPORT_MAX + 1;
    check(veil_cell_start(&bad, &info) == VEIL_INVALID_ARGUMENT, "too long an export name: refused", 0);
    bad.export_len = 12;
    bad.pipe_size = 5000;
    check(veil_cell_start(&bad, &info) == VEIL_INVALID_ARGUMENT, "a pipe that isn't a power of two: refused", 0);
    bad.pipe_size = VEIL_CELL_PIPE_MAX * 2;
    check(veil_cell_start(&bad, &info) == VEIL_INVALID_ARGUMENT, "too big a pipe: refused", 0);
    bad.pipe_size = 0;
    bad.memory_max = VEIL_CELL_MEMORY_MAX + 1;
    check(veil_cell_start(&bad, &info) == VEIL_INVALID_ARGUMENT, "too big a memory limit: refused", 0);
    bad.memory_max = 0;
    VeilCellInfo small = { .size = 8 };
    check(veil_cell_start(&bad, &small) == VEIL_TOO_SMALL, "a too-small info: TOO_SMALL", 0);
    bad.size = 8;
    check(veil_cell_start(&bad, &info) == VEIL_TOO_SMALL, "a too-small spec: TOO_SMALL", 0);
    s = start_cell("cell_service", VEIL_ABILITY_SEC_CELLS, 0, 0, 0, &c);
    check(s == VEIL_INVALID_ARGUMENT, "sec.cells for a cell: refused", s);
    if (s == VEIL_OK) veil_cell_close(c.handle);
    s = start_cell("cell_service", VEIL_ABILITY_NET_CONNECT, 0, 0, 0, &c);
    check(s == VEIL_DENIED, "an ability the app doesn't have: DENIED", s);
    if (s == VEIL_OK) veil_cell_close(c.handle);
    s = start_cell("no_such_cell", 0, 0, 0, 0, &c);
    check(s == VEIL_NOT_FOUND, "an export that isn't there: NOT_FOUND", s);
    if (s == VEIL_OK) veil_cell_close(c.handle);
    s = start_cell("cell_not_code", 0, 0, 0, 0, &c);
    check(s == VEIL_NOT_FOUND, "an export that isn't code: NOT_FOUND", s);
    if (s == VEIL_OK) veil_cell_close(c.handle);
    s = start_cell("cell_service", 0, 0, 0, 64 * 1024, &c);
    check(s == VEIL_NO_MEMORY, "a memory limit its image doesn't fit in: NO_MEMORY", s);
    if (s == VEIL_OK) veil_cell_close(c.handle);

    /* 2. a cell with no abilities */
    VeilCellInfo a;
    s = start_cell("cell_service", 0, 0, 0, 0, &a);
    check(s == VEIL_OK && a.pid != 0 && a.channel.side == VEIL_CELL_SIDE_APP && a.channel.pipe_size == VEIL_CELL_PIPE_DEFAULT,
          "a cell starts, with the default pipe", a.pid);
    put("cell_test: cell_service is pid ");
    put_dec(a.pid);
    put("\n");
    uint64_t got = 0;
    s = ask(&a, T_ECHO, "hello cell", 10, &got);
    check(s == VEIL_OK && got == 10 && rbuf[0] == 'h' && rbuf[9] == 'l', "a message there and back", s);
    ModeReply m;
    check(ask_mode(&a, &m) && m.abilities == 0 && m.mode == mode.mode, "the cell has no abilities, in the app's mode", (int64_t)m.abilities);
    s = ask_status(&a, T_OPEN, self_exe, sizeof self_exe - 1);
    check(s == VEIL_DENIED, "it can't open a file", s);
    s = ask_status(&a, T_RWX, 0, 0);
    check(perf ? s == VEIL_OK : s == VEIL_DENIED, "RWX memory as the app's mode allows", s);

    /* 3. a cell given files.read */
    VeilCellInfo b;
    s = start_cell("cell_service", VEIL_ABILITY_FILES_READ, 0, 0, 0, &b);
    check(s == VEIL_OK, "a cell given files.read starts", s);
    s = ask_status(&b, T_OPEN, self_exe, sizeof self_exe - 1);
    check(s == VEIL_OK, "it reads a file in the app's folder", s);
    s = ask_status(&b, T_CREATE, "cell_test.dat", 13);
    check(s == VEIL_DENIED, "it can't write one (files.write wasn't given)", s);
    s = ask_u64(&b, T_DROP, VEIL_ABILITY_FILES_READ);
    check(s == VEIL_DENIED, "it can't drop without sec.drop", s);
    check(veil_cell_close(b.handle) == VEIL_OK, "closed", 0);
    s = start_cell("cell_service", VEIL_ABILITY_FILES_READ | VEIL_ABILITY_SEC_DROP, 0, 0, 0, &b);
    check(s == VEIL_OK, "a cell given files.read and sec.drop starts", s);
    s = ask_u64(&b, T_DROP, VEIL_ABILITY_FILES_READ);
    check(s == VEIL_OK, "it drops files.read", s);
    s = ask_status(&b, T_OPEN, self_exe, sizeof self_exe - 1);
    check(s == VEIL_DENIED, "then it can't read", s);
    VeilHandle f = 0;
    s = veil_file_open(self_exe, sizeof self_exe - 1, VEIL_OPEN_READ, &f);
    check(s == VEIL_OK, "what the cell dropped, the app still has", s);
    if (s == VEIL_OK) veil_file_close(f);
    check(veil_cell_close(b.handle) == VEIL_OK, "closed", 0);
    check(veil_cell_close(b.handle) == VEIL_BAD_HANDLE, "closed twice: BAD_HANDLE", 0);

    /* 4. the channel */
    VeilCellInfo p;
    s = start_cell("cell_service", 0, 0, VEIL_CELL_PIPE_MIN, 0, &p);
    check(s == VEIL_OK && p.channel.pipe_size == VEIL_CELL_PIPE_MIN, "a cell with the smallest pipe", s);
    uint64_t max = VEIL_CELL_MESSAGE_MAX(VEIL_CELL_PIPE_MIN);
    for (uint64_t i = 0; i < max + 1; i++) sbuf[i] = pattern(1, i);
    s = veil_cell_send(&p.channel, T_ECHO, sbuf, max + 1, 1000);
    check(s == VEIL_TOO_SMALL, "one byte over the largest message: TOO_SMALL", s);
    s = veil_cell_send(&p.channel, VEIL_CELL_TAG_PAD, sbuf, 1, 1000);
    check(s == VEIL_INVALID_ARGUMENT, "the filler's tag: refused", s);
    s = veil_cell_send(&p.channel, T_ECHO, sbuf, max, 1000);
    check(s == VEIL_OK, "the largest message", s);
    uint32_t tag = 0;
    s = veil_cell_recv(&p.channel, &tag, rbuf, 100, &got, 5000);
    check(s == VEIL_TOO_SMALL && got == max && tag == T_ECHO, "its echo, into too small a buffer: TOO_SMALL with its size", s);
    s = veil_cell_recv(&p.channel, &tag, rbuf, max, &got, 5000);
    int same = s == VEIL_OK && got == max;
    for (uint64_t i = 0; same && i < max; i++) same = rbuf[i] == pattern(1, i);
    check(same, "it stayed: read again whole", s);
    s = veil_cell_recv(&p.channel, &tag, rbuf, max, &got, 50);
    check(s == VEIL_TIMEOUT, "nothing more: TIMEOUT", s);
    int echoed = 0;
    for (uint64_t k = 0; k < 3000; k++) {
        uint64_t n = (k * 37) % (max + 1);
        for (uint64_t i = 0; i < n; i++) sbuf[i] = pattern(k, i);
        if (ask(&p, T_ECHO, sbuf, n, &got) != VEIL_OK || got != n) break;
        uint64_t i = 0;
        while (i < n && rbuf[i] == pattern(k, i)) i++;
        if (i != n) break;
        echoed++;
    }
    check(echoed == 3000, "3000 echoes of every size through a 4 KiB pipe", echoed);
    Count mine = { 0 };
    int sent = 0;
    for (uint64_t k = 0; k < 2000; k++) {
        uint64_t n = 300 + k % 900;
        for (uint64_t i = 0; i < n; i++) sbuf[i] = pattern(k, i);
        if (veil_cell_send(&p.channel, T_SINK, sbuf, n, 5000) != VEIL_OK) break;
        count_add(&mine, sbuf, n);
        sent++;
    }
    Count theirs = { 0 };
    check(sent == 2000 && ask_count(&p, &theirs) && theirs.messages == mine.messages && theirs.bytes == mine.bytes && theirs.sum == mine.sum,
          "2000 messages into a cell that only counts them: all there, the same bytes", (int64_t)theirs.messages);
    uint32_t flood[2] = { 1000, 1500 };
    s = veil_cell_send(&p.channel, T_FLOOD, flood, sizeof flood, 5000);
    int flooded = 0, intact = 1;
    while (s == VEIL_OK) {
        s = veil_cell_recv(&p.channel, &tag, rbuf, max, &got, 5000);
        if (s != VEIL_OK || tag != T_FLOOD_ONE) break;
        for (uint64_t i = 0; i < got; i++) intact &= rbuf[i] == pattern(flooded, i);
        flooded++;
    }
    check(s == VEIL_OK && tag == T_FLOOD_END && flooded == 1000 && intact, "1000 messages out of a cell, in order and intact", flooded);
    check(veil_cell_close(p.handle) == VEIL_OK, "closed", 0);

    /* speed: a round trip, and bulk through the default pipe */
    uint64_t t0 = now_ns();
    int trips = 0;
    for (; trips < 2000; trips++) {
        if (ask(&a, T_ECHO, &t0, 8, &got) != VEIL_OK) break;
    }
    uint64_t t1 = now_ns();
    check(trips == 2000, "2000 round trips", trips);
    put("speed: ");
    put_dec((int64_t)((t1 - t0) / 2000 / 1000));
    put(" us a round trip of 8 bytes\n");
    flood[0] = 1000;
    flood[1] = 16384;
    t0 = now_ns();
    s = veil_cell_send(&a.channel, T_FLOOD, flood, sizeof flood, 5000);
    flooded = 0;
    while (s == VEIL_OK) {
        s = veil_cell_recv(&a.channel, &tag, rbuf, VEIL_CELL_PIPE_MAX, &got, 5000);
        if (s != VEIL_OK || tag != T_FLOOD_ONE) break;
        flooded++;
    }
    t1 = now_ns();
    check(flooded == 1000, "16 MB out of a cell", flooded);
    put("speed: ");
    put_dec((int64_t)(16384ull * 1000 * 1000 / ((t1 - t0) / 1000 + 1)));
    put(" KB/s from a cell in 16 KiB messages (with the cell writing a pattern)\n");

    /* 5. a memory limit */
    VeilCellInfo l;
    s = start_cell("cell_service", 0, 0, 0, 8 * 1024 * 1024, &l);
    check(s == VEIL_OK, "a cell with 8 MiB of memory", s);
    s = ask_u64(&l, T_ALLOC, 1024 * 1024);
    check(s == VEIL_OK, "it gets 1 MiB (and gives it back)", s);
    s = ask_u64(&l, T_ALLOC, 1024 * 1024);
    check(s == VEIL_OK, "and again", s);
    s = ask_u64(&l, T_ALLOC, 8 * 1024 * 1024);
    check(s == VEIL_NO_MEMORY, "not 8 MiB more: NO_MEMORY", s);
    check(veil_cell_close(l.handle) == VEIL_OK, "closed", 0);

    /* 6. a cell that returns */
    VeilCellInfo r;
    int32_t code = 0;
    s = start_cell("cell_returns", 0, 10, 0, 0, &r);
    check(s == VEIL_OK, "a cell that sends 10 messages and returns 42", s);
    int ended = end_of(&r, &code);
    check(ended && code == 42, "veil_cell_wait: its code", code);
    int drained = 0;
    while ((s = veil_cell_recv(&r.channel, &tag, rbuf, 64, &got, 1000)) == VEIL_OK) {
        uint32_t v = 99;
        copy(&v, rbuf, 4);
        if (tag != 7 || got != 4 || v != (uint32_t)drained) break;
        drained++;
    }
    check(drained == 10 && s == VEIL_GONE, "everything it sent is read, then GONE", s);
    s = veil_cell_send(&r.channel, 1, "x", 1, 1000);
    check(s == VEIL_GONE, "a send to it: GONE", s);
    check(veil_cell_wait(r.handle, 0, &code) == VEIL_OK && code == 42, "veil_cell_wait again, not waiting", code);
    check(veil_cell_close(r.handle) == VEIL_OK, "closed", 0);

    /* 7. a cell that faults */
    s = start_cell("cell_faults", 0, 0, 0, 0, &r);
    check(s == VEIL_OK, "a cell that faults", s);
    ended = end_of(&r, &code);
    check(ended && code != 0 && code != 1 && code != VEIL_GONE, "it ended with a fault's code", code);
    put("cell_test: a fault's code is ");
    put_hex((uint32_t)code);
    put("\n");
    s = veil_cell_recv(&r.channel, &tag, rbuf, 64, &got, 1000);
    check(s == VEIL_GONE, "a receive: GONE", s);
    check(veil_cell_close(r.handle) == VEIL_OK, "closed", 0);

    /* 8. a hostile cell */
    static const char *hostile[] = { 0, "a tail that isn't whole frames", "a tail past what the pipe holds",
                                     "a frame longer than the largest message", "a frame past what was published",
                                     "a filler short of the end", "a head the app never reached" };
    for (int k = 1; k <= 6; k++) {
        s = start_cell("cell_hostile", 0, (uint64_t)k, VEIL_CELL_PIPE_MIN, 0, &r);
        if (s != VEIL_OK) {
            check(0, "a hostile cell starts", s);
            continue;
        }
        if (k == 6) {
            s = veil_cell_recv(&r.channel, &tag, rbuf, 4096, &got, 5000);
            if (s == VEIL_OK) s = veil_cell_send(&r.channel, 1, "x", 1, 2000);
        } else {
            s = veil_cell_recv(&r.channel, &tag, rbuf, 4096, &got, 5000);
        }
        char what[96] = "hostile: ";
        uint64_t w = 9;
        for (const char *t = hostile[k]; *t && w < sizeof what - 10; t++) what[w++] = *t;
        copy(what + w, ": BROKEN", 9);
        check(s == VEIL_BROKEN, what, s);
        check(veil_cell_wait(r.handle, 0, &code) == VEIL_TIMEOUT, "it still runs", 0);
        check(veil_cell_close(r.handle) == VEIL_OK, "closed", 0);
    }

    /* 9. the most cells there are (a still runs) */
    VeilCellInfo many[VEIL_CELL_MAX];
    int made = 0;
    for (; made < (int)VEIL_CELL_MAX - 1; made++) {
        if (start_cell("cell_hangs", 0, 0, VEIL_CELL_PIPE_MIN, 0, &many[made]) != VEIL_OK) break;
    }
    check(made == (int)VEIL_CELL_MAX - 1, "VEIL_CELL_MAX cells at once", made + 1);
    s = start_cell("cell_hangs", 0, 0, VEIL_CELL_PIPE_MIN, 0, &r);
    check(s == VEIL_BUSY, "one more: BUSY", s);
    if (made > 0) {
        veil_cell_close(many[--made].handle);
        s = start_cell("cell_hangs", 0, 0, VEIL_CELL_PIPE_MIN, 0, &many[made]);
        check(s == VEIL_OK, "one closed: one more starts", s);
        if (s == VEIL_OK) made++;
    }
    int closed = 0;
    while (made > 0) closed += veil_cell_close(many[--made].handle) == VEIL_OK;
    check(closed == (int)VEIL_CELL_MAX - 1, "all closed while they ran", closed);

    /* 10. a mode switch, by hand */
    if (perf) {
        VeilCellInfo g, j;
        s = start_cell("cell_service", VEIL_ABILITY_PERF_WRITEBACK, 0, 0, 0, &g);
        check(s == VEIL_OK, "a cell given perf.writeback", s);
        check(ask_mode(&g, &m) && m.abilities == VEIL_ABILITY_PERF_WRITEBACK && m.mode == VEIL_MODE_PERFORMANCE,
              "it has it, in Performance Mode", (int64_t)m.abilities);
        uint64_t j0 = now_ns();
        s = start_cell("cell_jit", 0, 0, 0, 0, &j);
        uint64_t j1 = now_ns();
        VeilStatus jit = -1; /* what the cell sends: its VeilStatus, 8 bytes */
        VeilStatus js = s == VEIL_OK ? veil_cell_recv(&j.channel, &tag, &jit, sizeof jit, &got, 5000) : s;
        uint64_t j2 = now_ns();
        put("cell_test: cell_jit started in ");
        put_dec((int64_t)((j1 - j0) / 1000000));
        put(" ms, its first message: status ");
        put_dec(js);
        put(" after ");
        put_dec((int64_t)((j2 - j1) / 1000000));
        put(" ms\n");
        check(js == VEIL_OK && tag == 1 && jit == VEIL_OK, "a cell made RWX code and ran it", js == VEIL_OK ? jit : js);
        put("cell_test: cell_service (perf.writeback) is pid ");
        put_dec(g.pid);
        put("\ncell_test: now switch me to Security Mode (MODE APP ... SECURITY), then back\n");
        VeilModeEvent e = { .size = sizeof e };
        int to_security = 0;
        while (veil_mode_next_event(&e, 120000) == VEIL_OK) {
            if (e.kind == VEIL_MODE_CHANGED && e.to == VEIL_MODE_SECURITY) { to_security = 1; break; }
        }
        if (!to_security) {
            put("skipped: no switch to Security Mode in 2 minutes\n");
        } else {
            check(ask_mode(&g, &m) && m.mode == VEIL_MODE_SECURITY && m.abilities == 0, "the cell is in Security Mode too, without perf.writeback", (int64_t)m.abilities);
            check(ask_mode(&a, &m) && m.mode == VEIL_MODE_SECURITY, "and the other cell", m.mode);
            s = ask_status(&a, T_RWX, 0, 0);
            check(s == VEIL_DENIED, "no RWX memory for a cell now", s);
            veil_cell_send(&j.channel, 1, 0, 0, 1000);
            tag = 0;
            s = veil_cell_recv(&j.channel, &tag, rbuf, 64, &got, 5000);
            code = 0;
            ended = s == VEIL_GONE && end_of(&j, &code);
            check(ended && code == (int32_t)0xC0000005, "the RWX code it made lost its write access: a write faults", ended ? code : s * 1000 - (int64_t)tag);
            put("cell_test: waiting to be switched back (and MODE APP on a cell is refused meanwhile)\n");
            int back_perf = 0;
            while (veil_mode_next_event(&e, 120000) == VEIL_OK) {
                if (e.kind == VEIL_MODE_CHANGED && e.to == VEIL_MODE_PERFORMANCE) { back_perf = 1; break; }
            }
            if (!back_perf) {
                put("skipped: no switch back to Performance Mode in 2 minutes\n");
            } else {
                check(ask_mode(&g, &m) && m.mode == VEIL_MODE_PERFORMANCE && m.abilities == VEIL_ABILITY_PERF_WRITEBACK,
                      "back in Performance Mode: the cell has perf.writeback again", (int64_t)m.abilities);
            }
        }
        veil_cell_close(j.handle);
        veil_cell_close(g.handle);
    } else {
        put("skipped: the mode switch (start it in Performance Mode)\n");
    }

    /* 11. what the app drops */
    s = start_cell("cell_service", VEIL_ABILITY_FILES_READ, 0, 0, 0, &b);
    check(s == VEIL_OK && ask_status(&b, T_OPEN, self_exe, sizeof self_exe - 1) == VEIL_OK, "a cell reads", s);
    s = veil_ability_drop(VEIL_ABILITY_FILES_READ);
    check(s == VEIL_OK, "the app drops files.read", s);
    s = ask_status(&b, T_OPEN, self_exe, sizeof self_exe - 1);
    check(s == VEIL_DENIED, "the cell can't read either", s);
    s = start_cell("cell_service", VEIL_ABILITY_FILES_READ, 0, 0, 0, &c);
    check(s == VEIL_DENIED, "nor can the app give it now", s);
    s = veil_ability_drop(VEIL_ABILITY_SEC_CELLS);
    check(s == VEIL_OK, "the app drops sec.cells", s);
    s = start_cell("cell_service", 0, 0, 0, 0, &c);
    check(s == VEIL_DENIED, "no new cell", s);
    s = ask(&a, T_ECHO, "still", 5, &got);
    check(s == VEIL_OK, "the cells it has still run", s);

    /* 12. end with cells running */
    put("cell_test: ending with cells ");
    put_dec(a.pid);
    put(" and ");
    put_dec(b.pid);
    put(" running\ncell_test: ");
    put_dec(failures);
    put(" failures\n");
    return failures;
}

VEIL_APP_MAIN(app_main)
