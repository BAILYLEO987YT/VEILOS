/* tlb_probe: step N2's test of the TLB shootdown behind veil_mem_free
 * (NATIVE_ABI_DESIGN.md §4). It passes by crashing.
 *
 * A thread pinned to another CPU reads a page, so the page's translation is
 * in that CPU's TLB, and spins in user mode (nothing there reloads CR3).
 * The main thread frees the page and reuses the memory, then lets the
 * reader look again. With the shootdown, the reader's CPU has forgotten the
 * page: its read faults and, as a native app takes no exceptions, the whole
 * process ends with 0xC0000005 (the serial log says "[EXCEPTION] pid N
 * 0xc0000005 ..." and "last thread ... exited with -1073741819"). Without
 * it, the reader reads freed memory through the stale entry and the probe
 * prints "FAIL" and exits with 1.
 *
 * Its manifest declares crew and crew.all_cpus, to pin the reader. */
#include <veil.h>

static uint64_t text_len(const char *s) {
    uint64_t n = 0;
    while (s[n]) n++;
    return n;
}

static void put(const char *s) { veil_console_write(s, text_len(s)); }

static void put_hex(uint64_t v) {
    char b[19];
    int i = 18;
    b[i] = 0;
    do { b[--i] = "0123456789abcdef"[v & 15]; v >>= 4; } while (v);
    b[--i] = 'x';
    b[--i] = '0';
    put(b + i);
}

#define LOAD(p) __atomic_load_n((p), __ATOMIC_SEQ_CST)
#define STORE(p, v) __atomic_store_n((p), (v), __ATOMIC_SEQ_CST)

static volatile uint8_t *volatile page;
static volatile uint32_t ready, go;
static volatile uint32_t seen;

static uint32_t reader(void *arg, uint32_t worker) {
    (void)arg; (void)worker;
    uint32_t first = page[0];
    STORE(&ready, 1);
    while (LOAD(&go) == 0) __builtin_ia32_pause();
    seen = page[0]; /* must fault */
    return first;
}

static int probe(void) {
    VeilTopology *topo = 0;
    if (veil_mem_alloc(sizeof *topo, VEIL_PROT_READ | VEIL_PROT_WRITE, (void **)&topo) != VEIL_OK) {
        put("FAIL: no memory\n");
        return 2;
    }
    topo->size = sizeof *topo;
    int64_t mine = veil_thread_cpu();
    int other = -1;
    if (veil_sys_topology(topo) == VEIL_OK)
        for (uint32_t c = 0; c < topo->count; c++)
            if ((topo->allowed & (1ull << c)) && (int64_t)c != mine) { other = (int)c; break; }
    if (other < 0) {
        put("tlb_probe: skipped (needs a second CPU it may use)\n");
        return 0;
    }

    void *r = 0;
    veil_mem_alloc(4096, VEIL_PROT_READ | VEIL_PROT_WRITE, &r);
    ((volatile uint8_t *)r)[0] = 0xAA;
    page = (volatile uint8_t *)r;
    VeilHandle h = 0;
    if (veil_thread_start(reader, 0, (uint32_t)other, &h) != VEIL_OK) {
        put("FAIL: couldn't start the reader\n");
        return 2;
    }
    while (!LOAD(&ready)) __builtin_ia32_pause();

    /* Free the page the reader has in its TLB, then put the memory to other
     * use: freed frames go back to the allocator, and new regions take them. */
    veil_mem_free(r);
    for (int i = 0; i < 16; i++) {
        void *d = 0;
        if (veil_mem_alloc(4096, VEIL_PROT_READ | VEIL_PROT_WRITE, &d) == VEIL_OK)
            ((volatile uint8_t *)d)[0] = 0x33;
    }
    put("tlb_probe: page freed on CPU "); put_hex((uint64_t)mine);
    put(", reader on CPU "); put_hex((uint64_t)other);
    put(" looks again: the process must now end with 0xC0000005\n");
    STORE(&go, 1);

    uint32_t first = 0;
    VeilStatus s = veil_thread_join(h, 5000, &first);
    /* Only reached if the reader's read didn't fault. */
    put("FAIL: the reader read a freed page through a stale TLB entry (it saw ");
    put_hex(seen);
    put(", join ");
    put_hex((uint64_t)s);
    put(")\n");
    return 1;
}

VEIL_APP_MAIN(probe)
