/* tlb1: the Windows-side twin of sdk/tests/crew_bench/tlb_probe.c. Checks
 * that NtFreeVirtualMemory and NtProtectVirtualMemory reach every CPU
 * running the process (smp::flush_others), not just the one that made the
 * call.
 *
 * A second thread (on another CPU: VEILOS puts each new thread on the least
 * loaded one, nt/process.rs start_thread) touches a page, so the page's
 * translation is in that CPU's TLB, and spins in user mode, where nothing
 * reloads CR3. The main thread then changes the page, and lets the reader
 * touch it again, which must fault:
 *
 *   tlb1free.exe  VirtualFree(MEM_RELEASE), then the memory reused
 *   tlb1dcmt.exe  VirtualFree(MEM_DECOMMIT), then the memory reused
 *   tlb1prot.exe  VirtualProtect(PAGE_READONLY), after the reader wrote it
 *
 * Passes by faulting: the reader takes an access violation, nothing handles
 * it, and the process ends with 0xC0000005 (serial log: "[EXCEPTION] pid N
 * 0xc0000005 ..."). If the reader gets through, its CPU used a stale
 * translation, and the main thread prints "FAIL" (serial log: "[DEBUG N]
 * FAIL ...") and exits with 1. Built without a C runtime (build.sh).
 *
 * Meaningful with two CPUs or more for the process's threads (QEMU -smp 4):
 * with one, both threads share a CPU, whose own flush always happened. */

#if !defined(MODE_FREE) && !defined(MODE_DECOMMIT) && !defined(MODE_PROTECT)
#error "build with -DMODE_FREE, -DMODE_DECOMMIT or -DMODE_PROTECT"
#endif

typedef unsigned char u8;
typedef unsigned int u32;
typedef unsigned long long u64;
typedef void *HANDLE;

#define MEM_COMMIT 0x1000
#define MEM_RESERVE 0x2000
#define MEM_DECOMMIT 0x4000
#define MEM_RELEASE 0x8000
#define PAGE_READONLY 0x02
#define PAGE_READWRITE 0x04

__declspec(dllimport) void *__stdcall VirtualAlloc(void *address, u64 size, u32 type, u32 protect);
__declspec(dllimport) int __stdcall VirtualFree(void *address, u64 size, u32 type);
__declspec(dllimport) int __stdcall VirtualProtect(void *address, u64 size, u32 protect, u32 *old);
__declspec(dllimport) HANDLE __stdcall CreateThread(void *sa, u64 stack, u32 (__stdcall *start)(void *), void *param, u32 flags, u32 *tid);
__declspec(dllimport) u32 __stdcall WaitForSingleObject(HANDLE h, u32 ms);
__declspec(dllimport) void __stdcall OutputDebugStringA(const char *text);
__declspec(dllimport) void __stdcall ExitProcess(u32 code);

#if defined(MODE_FREE)
#define MODE "free (VirtualFree MEM_RELEASE)"
#elif defined(MODE_DECOMMIT)
#define MODE "decommit (VirtualFree MEM_DECOMMIT)"
#else
#define MODE "protect (VirtualProtect PAGE_READONLY)"
#endif

#define LOAD(p) __atomic_load_n((p), __ATOMIC_SEQ_CST)
#define STORE(p, v) __atomic_store_n((p), (v), __ATOMIC_SEQ_CST)

static volatile u8 *volatile page;
static volatile u32 ready, go, through;
#if !defined(MODE_PROTECT)
static volatile u32 seen;
#endif

static void say(const char *a, u64 v, const char *b) {
    char line[160];
    u32 n = 0;
    while (*a && n < 100) line[n++] = *a++;
    char hex[18];
    int i = 17;
    hex[i] = 0;
    do { hex[--i] = "0123456789abcdef"[v & 15]; v >>= 4; } while (v);
    hex[--i] = 'x';
    hex[--i] = '0';
    for (const char *h = hex + i; *h; h++) line[n++] = *h;
    while (*b && n < 158) line[n++] = *b++;
    line[n] = 0;
    OutputDebugStringA(line);
}

static u32 __stdcall reader(void *arg) {
    (void)arg;
#if defined(MODE_PROTECT)
    /* A write, so the cached translation is writable and dirty (a write
     * through a clean entry walks the tables again, and would see the
     * change without any shootdown). */
    page[0] = 0x55;
#else
    seen = page[0];
#endif
    STORE(&ready, 1);
    while (LOAD(&go) == 0) __builtin_ia32_pause();
#if defined(MODE_PROTECT)
    page[0] = 0x77; /* must fault: the page is read-only now */
#else
    seen = page[0]; /* must fault: the page is gone */
#endif
    STORE(&through, 1);
    return 0;
}

void start(void) {
    u8 *p = VirtualAlloc(0, 4096, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    if (!p) {
        OutputDebugStringA("tlb1: FAIL: no memory");
        ExitProcess(2);
    }
    p[0] = 0xAA;
    page = p;
    u32 tid = 0;
    HANDLE h = CreateThread(0, 0, reader, 0, 0, &tid);
    if (!h) {
        OutputDebugStringA("tlb1: FAIL: couldn't start the reader");
        ExitProcess(2);
    }
    while (!LOAD(&ready)) __builtin_ia32_pause();

#if defined(MODE_PROTECT)
    u32 old = 0;
    if (!VirtualProtect(p, 4096, PAGE_READONLY, &old)) {
        OutputDebugStringA("tlb1: FAIL: VirtualProtect failed");
        ExitProcess(2);
    }
#else
#if defined(MODE_FREE)
    int ok = VirtualFree(p, 0, MEM_RELEASE);
#else
    int ok = VirtualFree(p, 4096, MEM_DECOMMIT);
#endif
    if (!ok) {
        OutputDebugStringA("tlb1: FAIL: VirtualFree failed");
        ExitProcess(2);
    }
#if defined(MODE_FREE)
    /* Its address stays empty: a free address is handed out again, and the
     * reader would rightly find the new memory there. */
    if (VirtualAlloc(p, 4096, MEM_RESERVE, PAGE_READWRITE) != p) {
        OutputDebugStringA("tlb1: FAIL: couldn't reserve the page again");
        ExitProcess(2);
    }
#endif
    /* Put the memory to other use: freed frames go back to the allocator,
     * and new allocations take them. */
    for (int i = 0; i < 16; i++) {
        volatile u8 *d = VirtualAlloc(0, 4096, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        if (d) d[0] = 0x33;
    }
#endif
    say("tlb1 " MODE ": done on one CPU, reader (thread ", tid,
        ") touches the page again: the process must now end with 0xC0000005");
    STORE(&go, 1);

    WaitForSingleObject(h, 5000);
    if (LOAD(&through)) {
#if defined(MODE_PROTECT)
        say("tlb1: FAIL: the reader wrote a read-only page through a stale TLB entry (page now holds ",
            p[0], ")");
#else
        say("tlb1: FAIL: the reader read a freed page through a stale TLB entry (it saw ", seen, ")");
#endif
        ExitProcess(1);
    }
    OutputDebugStringA("tlb1: FAIL: the reader neither got through nor ended the process in 5 s");
    ExitProcess(3);
}
