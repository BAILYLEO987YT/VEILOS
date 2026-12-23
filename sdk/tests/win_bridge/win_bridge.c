/* win_bridge: step N7's test program (NATIVE_ABI_DESIGN.md §8). A Windows
 * console program, linked against kernel32 like any other, that also
 * imports veil.dll and carries a manifest (veilpack pack --windows) that
 * declares only the crew ability. It checks that:
 *  - the native calls answer through the bridge, and the ones a Windows
 *    program does through Win32 (files, console) say VEIL_NOT_IMPLEMENTED;
 *  - a crew job gives the same result as one thread, with the crew's
 *    workers started the way Windows threads are: each has its own static
 *    TLS (__declspec(thread) data, initialised) and the program's TLS
 *    callback hears DLL_THREAD_ATTACH for it;
 *  - a Win32 thread (CreateThread) still runs alongside;
 *  - a call it didn't declare (veil_mesh_submit: no mesh ability) is
 *    refused with VEIL_DENIED.
 * It prints "ok:" or "FAIL:" per check and exits with the number of
 * failures. The same program without its manifest (win_bridge_bare.exe) is
 * refused its first native call, says so and exits with 42. */
#include <veil.h>

/* ----- the few kernel32 functions it uses ----- */

typedef void *HANDLE;
#define WINAPI __stdcall
#define STD_OUTPUT_HANDLE ((uint32_t)-11)
#define INFINITE 0xFFFFFFFFu
__declspec(dllimport) HANDLE WINAPI GetStdHandle(uint32_t which);
__declspec(dllimport) int WINAPI WriteFile(HANDLE h, const void *buf, uint32_t len, uint32_t *written, void *overlapped);
__declspec(dllimport) void WINAPI ExitProcess(uint32_t code);
__declspec(dllimport) HANDLE WINAPI CreateThread(void *attr, uint64_t stack, uint32_t (WINAPI *start)(void *), void *param, uint32_t flags, uint32_t *tid);
__declspec(dllimport) uint32_t WINAPI WaitForSingleObject(HANDLE h, uint32_t ms);
__declspec(dllimport) int WINAPI GetExitCodeThread(HANDLE h, uint32_t *code);
__declspec(dllimport) int WINAPI CloseHandle(HANDLE h);

int _fltused = 0;

/* ----- output, through Win32 ----- */

static uint64_t text_len(const char *s) {
    uint64_t n = 0;
    while (s[n]) n++;
    return n;
}

static void put(const char *s) {
    uint32_t done = 0;
    WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), s, (uint32_t)text_len(s), &done, 0);
}

static void put_i64(int64_t v) {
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

static void check(int ok, const char *what) {
    put(ok ? "ok: " : "FAIL: ");
    put(what);
    put("\n");
    if (!ok) failures++;
}

#define LOAD(p) __atomic_load_n((p), __ATOMIC_SEQ_CST)
#define ADD(p, v) __atomic_fetch_add((p), (v), __ATOMIC_SEQ_CST)
#define OR(p, v) __atomic_fetch_or((p), (v), __ATOMIC_SEQ_CST)

/* ----- static TLS, without a C runtime to provide it ----- */
/* The TLS directory (`_tls_used`, which the linker points the PE at), its
 * index slot and the start and end of the template, as the CRT's tlssup.c
 * makes them; `.tls$` sorts between the two markers. */

uint32_t _tls_index = 0;
__attribute__((section(".tls"))) char _tls_start = 0;
__attribute__((section(".tls$ZZZ"))) char _tls_end = 0;

/* Every DLL_THREAD_ATTACH the program hears: one per thread started after
 * the first, the crew's workers included. */
static uint32_t thread_attaches;

static void __stdcall on_tls(void *module, uint32_t reason, void *reserved) {
    (void)module;
    (void)reserved;
    if (reason == 2) /* DLL_THREAD_ATTACH */
        ADD(&thread_attaches, 1);
}

__attribute__((section(".CRT$XLB"))) void (__stdcall *const tls_callbacks[2])(void *, uint32_t, void *) = {on_tls, 0};

typedef struct {
    uint64_t start, end, index, callbacks;
    uint32_t zero_fill, characteristics;
} TlsDirectory;

const TlsDirectory _tls_used = {
    (uint64_t)&_tls_start, (uint64_t)&_tls_end, (uint64_t)&_tls_index, (uint64_t)tls_callbacks, 0, 0,
};

/* Initialised, so a thread whose TLS wasn't made from the template reads
 * something else (or faults). */
__declspec(thread) uint64_t tls_marker = 0x5EED5EED5EEDull;
__declspec(thread) uint64_t tls_items;

/* ----- the crew job ----- */

#define ITEMS 4000000ull

static uint64_t mix(uint64_t i) {
    uint64_t x = i * 0x9E3779B97F4A7C15ull + 1;
    for (int r = 0; r < 24; r++) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
    }
    return x;
}

typedef struct {
    uint64_t sum;       /* wraps; the same either way */
    uint64_t items;
    uint64_t bad_tls;   /* pieces whose thread saw the wrong marker */
    uint64_t cpus;      /* CPUs that ran a piece, as a mask */
} Job;

static void piece(void *ctx, uint64_t begin, uint64_t end) {
    Job *job = (Job *)ctx;
    if (tls_marker != 0x5EED5EED5EEDull)
        ADD(&job->bad_tls, 1);
    uint64_t s = 0;
    for (uint64_t i = begin; i < end; i++) s += mix(i);
    tls_items += end - begin;
    ADD(&job->sum, s);
    ADD(&job->items, end - begin);
    int32_t cpu = veil_thread_cpu();
    if (cpu >= 0 && cpu < 64)
        OR(&job->cpus, 1ull << cpu);
}

/* ----- a Win32 thread alongside ----- */

static uint32_t WINAPI win32_thread(void *param) {
    uint64_t n = (uint64_t)param, s = 0;
    for (uint64_t i = 0; i < n; i++) s += mix(i);
    return (uint32_t)(s & 0x7FFFFFFF) | (tls_marker == 0x5EED5EED5EEDull ? 0 : 0x80000000u);
}

void start(void) {
    put("win_bridge: a Windows console program using veil.dll\n");

    uint32_t abi = 0;
    VeilStatus v = veil_sys_version(&abi);
    if (v == VEIL_DENIED) {
        put("native calls refused: this program has no manifest\n");
        ExitProcess(42);
    }
    check(v == VEIL_OK, "veil_sys_version answers through the bridge");
    put("  native ABI ");
    put_i64(abi >> 16);
    put(".");
    put_i64(abi & 0xFFFF);
    put("\n");

    check(veil_sys_has(VEIL_CALL_CREW_CREATE) == 1, "veil_sys_has: crews are there");
    check(veil_sys_has(VEIL_CALL_FILE_OPEN) == 0, "veil_sys_has: native files aren't (a Windows program uses Win32's)");
    VeilHandle f = 0;
    check(veil_file_open("x", 1, VEIL_OPEN_READ, &f) == VEIL_NOT_IMPLEMENTED, "veil_file_open says VEIL_NOT_IMPLEMENTED");

    /* A Win32 thread, running while the crew works. */
    uint32_t tid = 0;
    HANDLE t = CreateThread(0, 0, win32_thread, (void *)200000ull, 0, &tid);
    check(t != 0, "CreateThread starts a Win32 thread");

    /* The same job on one thread, then on the crew. */
    uint64_t one = 0;
    for (uint64_t i = 0; i < ITEMS; i++) one += mix(i);
    uint64_t t0 = 0, t1 = 0, t2 = 0;
    veil_sys_clock(&t0);
    Job job = {0, 0, 0, 0};
    veil_crew_for_each(ITEMS, 0, piece, &job);
    veil_sys_clock(&t1);
    uint32_t workers = veil_crew_workers();
    put("  crew of ");
    put_i64(workers);
    put(" worker(s), CPUs ");
    put_hex(LOAD(&job.cpus));
    put(", ");
    put_i64((int64_t)((t1 - t0) / 1000000));
    put(" ms\n");
    check(workers >= 1, "the crew has workers (crew is declared)");
    check(LOAD(&job.items) == ITEMS, "the crew ran every item once");
    check(LOAD(&job.sum) == one, "the crew's result is the same as one thread's");
    check(LOAD(&job.bad_tls) == 0, "every piece saw its thread's own initialised TLS");
    check(LOAD(&thread_attaches) >= workers, "each worker was announced to the program (DLL_THREAD_ATTACH)");
    put("  DLL_THREAD_ATTACH heard ");
    put_i64(LOAD(&thread_attaches));
    put(" time(s)\n");

    if (t) {
        check(WaitForSingleObject(t, INFINITE) == 0, "the Win32 thread ends");
        uint32_t code = 0;
        GetExitCodeThread(t, &code);
        uint64_t s = 0;
        for (uint64_t i = 0; i < 200000; i++) s += mix(i);
        check(code == (uint32_t)(s & 0x7FFFFFFF), "the Win32 thread's result is right (and its TLS too)");
        CloseHandle(t);
    }

    /* Not declared: refused, and logged. */
    VeilMeshJob mj = {sizeof(VeilMeshJob), 0, "k", 1, "x", 1, 0};
    VeilHandle h = 0;
    VeilStatus m = veil_mesh_submit(&mj, &h);
    put("  veil_mesh_submit: ");
    put_i64(m);
    put("\n");
    check(m == VEIL_DENIED, "veil_mesh_submit is refused (mesh isn't declared)");

    veil_sys_clock(&t2);
    check(veil_crew_shutdown() == VEIL_OK, "the crew shuts down");
    put(failures ? "FAILED: " : "all passed: ");
    put_i64(failures);
    put(" failure(s)\n");
    ExitProcess((uint32_t)failures);
}
