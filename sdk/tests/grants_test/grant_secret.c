/* grant_secret: step N9's test of sec.secret, sec.seal and sec.drop
 * (NATIVE_ABI_DESIGN.md §10). A Windows console program (kernel32) using
 * veil.dll through the bridge, packed with a manifest that declares the
 * three grants. Run it in Performance Mode (so the RWX check can be made).
 *
 *  1. Two pages from veil_mem_alloc: one secret (VEIL_MEM_SECRET), filled
 *     with "SECRETMARK", one plain, filled with "PLAINMARK_". With `plain`
 *     on the command line the first page isn't secret and is filled with
 *     "OPENMARK__" instead: the control run.
 *  2. Their addresses and its pid go to C:\home\tester\grant_secret.addr,
 *     for secret_reader.exe.
 *  3. sec.seal: a sealed data page can't be made read-only, executable or
 *     freed (through veil.dll or Win32); its own code page can be sealed and
 *     then not made writable; a writable and executable page can't be
 *     sealed; a page that isn't its own can't be.
 *  4. sec.drop: it drops sec.seal, and a seal is then refused.
 *  5. It waits 60 s (run secret_reader.exe meanwhile, or switch it to
 *     Security Mode, which wipes secret memory: it then says whether the
 *     first page is all zeros), then copies the first
 *     page onto its stack, loads its first words into registers and faults:
 *     the kernel logs an exception delivered to a program, registers and
 *     stack included, unless the program holds secret memory.
 *
 * Results go to the console and to C:\home\tester\grant_secret.txt (once it
 * holds secret memory its console output is no longer copied to the
 * kernel log, so the file is where to read them). */
#include <veil.h>

typedef void *HANDLE;
#define WINAPI __stdcall
#define STD_OUTPUT_HANDLE ((uint32_t)-11)
#define GENERIC_WRITE 0x40000000u
#define CREATE_ALWAYS 2u
#define FILE_ATTRIBUTE_NORMAL 0x80u
#define INVALID_HANDLE_VALUE ((HANDLE)(intptr_t)-1)
#define MEM_COMMIT 0x1000u
#define MEM_RESERVE 0x2000u
#define MEM_RELEASE 0x8000u
#define PAGE_READONLY 0x02u
#define PAGE_READWRITE 0x04u
#define PAGE_EXECUTE_READ 0x20u
#define PAGE_EXECUTE_READWRITE 0x40u
__declspec(dllimport) HANDLE WINAPI GetStdHandle(uint32_t which);
__declspec(dllimport) int WINAPI WriteFile(HANDLE h, const void *buf, uint32_t len, uint32_t *written, void *overlapped);
__declspec(dllimport) HANDLE WINAPI CreateFileA(const char *name, uint32_t access, uint32_t share, void *sa, uint32_t disposition, uint32_t flags, HANDLE tmpl);
__declspec(dllimport) int WINAPI CloseHandle(HANDLE h);
__declspec(dllimport) void *WINAPI VirtualAlloc(void *at, uint64_t size, uint32_t type, uint32_t protect);
__declspec(dllimport) int WINAPI VirtualProtect(void *at, uint64_t size, uint32_t protect, uint32_t *old);
__declspec(dllimport) int WINAPI VirtualFree(void *at, uint64_t size, uint32_t type);
__declspec(dllimport) uint32_t WINAPI GetCurrentProcessId(void);
__declspec(dllimport) const char *WINAPI GetCommandLineA(void);
__declspec(dllimport) void WINAPI Sleep(uint32_t ms);
__declspec(dllimport) void WINAPI ExitProcess(uint32_t code);

int _fltused = 0;

/* ----- output: the console and the result file ----- */

static HANDLE out, file;

static uint32_t text_len(const char *s) {
    uint32_t n = 0;
    while (s[n]) n++;
    return n;
}

static void put(const char *s) {
    uint32_t w;
    WriteFile(out, s, text_len(s), &w, 0);
    if (file != INVALID_HANDLE_VALUE) WriteFile(file, s, text_len(s), &w, 0);
}

static char *fmt_hex(char *b, uint64_t v) {
    int i = 18;
    b[i] = 0;
    do { b[--i] = "0123456789abcdef"[v & 15]; v >>= 4; } while (v);
    b[--i] = 'x';
    b[--i] = '0';
    return b + i;
}

static char *fmt_dec(char *b, int64_t v) {
    int i = 23, neg = v < 0;
    uint64_t u = neg ? (uint64_t)-v : (uint64_t)v;
    b[i] = 0;
    do { b[--i] = (char)('0' + u % 10); u /= 10; } while (u);
    if (neg) b[--i] = '-';
    return b + i;
}

static void put_hex(uint64_t v) { char b[20]; put(fmt_hex(b, v)); }
static void put_dec(int64_t v) { char b[24]; put(fmt_dec(b, v)); }

static int failures;

static void check(int ok, const char *what, int64_t status) {
    put(ok ? "ok: " : "FAIL: ");
    put(what);
    put(" (");
    put_dec(status);
    put(")\n");
    if (!ok) failures++;
}

static void fill(uint8_t *p, const char *mark) {
    uint32_t n = text_len(mark);
    for (uint32_t i = 0; i < 4096; i++) p[i] = (uint8_t)mark[i % n];
}

static int has_word(const char *s, const char *w) {
    for (; *s; s++) {
        uint32_t i = 0;
        while (w[i] && s[i] == w[i]) i++;
        if (!w[i]) return 1;
    }
    return 0;
}

__declspec(noinline) static int code_here(int x) { return x * 3 + 1; }

void start(void) {
    out = GetStdHandle(STD_OUTPUT_HANDLE);
    file = INVALID_HANDLE_VALUE;
    int plain = has_word(GetCommandLineA(), " plain");
    uint32_t pid = GetCurrentProcessId();
    put(plain ? "grant_secret (control run: no secret memory)\n" : "grant_secret\n");

    /* 1. the two pages */
    uint8_t *secret = 0, *open = 0;
    VeilStatus s = veil_mem_alloc(4096, VEIL_PROT_READ | VEIL_PROT_WRITE | (plain ? 0 : VEIL_MEM_SECRET), (void **)&secret);
    check(s == VEIL_OK, plain ? "a plain page in place of the secret one" : "secret memory (VEIL_MEM_SECRET)", s);
    s = veil_mem_alloc(4096, VEIL_PROT_READ | VEIL_PROT_WRITE, (void **)&open);
    check(s == VEIL_OK, "a plain page", s);
    if (!secret || !open) ExitProcess(100);
    fill(secret, plain ? "OPENMARK__" : "SECRETMARK");
    fill(open, "PLAINMARK_");
    void *bad = 0;
    s = veil_mem_alloc(4096, VEIL_PROT_READ | VEIL_PROT_EXECUTE | VEIL_MEM_SECRET, &bad);
    check(s == VEIL_INVALID_ARGUMENT, "secret memory can't be code", s);

    /* The result file, now that its console isn't logged. */
    file = CreateFileA("C:\\home\\tester\\grant_secret.txt", GENERIC_WRITE, 0, 0, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, 0);
    put(plain ? "grant_secret (control run)\n" : "grant_secret\n");

    /* 2. where they are, for secret_reader */
    HANDLE a = CreateFileA("C:\\home\\tester\\grant_secret.addr", GENERIC_WRITE, 0, 0, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, 0);
    if (a != INVALID_HANDLE_VALUE) {
        char line[96], b[24];
        uint32_t n = 0, w;
        const char *parts[6] = { fmt_dec(b, pid), 0, 0, 0, 0, 0 };
        for (const char *p = parts[0]; *p; p++) line[n++] = *p;
        line[n++] = ' ';
        for (const char *p = fmt_hex(b, (uint64_t)secret); *p; p++) line[n++] = *p;
        line[n++] = ' ';
        for (const char *p = fmt_hex(b, (uint64_t)open); *p; p++) line[n++] = *p;
        line[n++] = '\n';
        WriteFile(a, line, n, &w, 0);
        CloseHandle(a);
    }
    put("pid ");
    put_dec(pid);
    put(", first page ");
    put_hex((uint64_t)secret);
    put(", plain page ");
    put_hex((uint64_t)open);
    put("\n");

    /* 3. sec.seal */
    uint8_t *data = 0;
    veil_mem_alloc(4096, VEIL_PROT_READ | VEIL_PROT_WRITE, (void **)&data);
    data[0] = 1;
    s = veil_mem_seal(data, 4096);
    check(s == VEIL_OK, "a data page sealed", s);
    s = veil_mem_protect(data, 4096, VEIL_PROT_READ);
    check(s == VEIL_DENIED, "a sealed page can't be made read-only (veil_mem_protect)", s);
    uint32_t old = 0;
    int r = VirtualProtect(data, 4096, PAGE_EXECUTE_READ, &old);
    check(!r, "a sealed page can't be made executable (VirtualProtect)", r);
    s = veil_mem_free(data);
    check(s == VEIL_DENIED, "a sealed page can't be freed (veil_mem_free)", s);
    r = VirtualFree(data, 0, MEM_RELEASE);
    check(!r, "a sealed page can't be freed (VirtualFree)", r);
    data[1] = 2; /* still writable: the seal kept what it had */
    check(data[0] == 1 && data[1] == 2, "a sealed data page is still writable", 0);

    uint8_t *code = (uint8_t *)((uint64_t)&code_here & ~0xFFFull);
    s = veil_mem_seal(code, 4096);
    check(s == VEIL_OK, "its own code page sealed", s);
    r = VirtualProtect(code, 4096, PAGE_EXECUTE_READWRITE, &old);
    check(!r, "a sealed code page can't be made writable", r);
    check(code_here(4) == 13, "sealed code still runs", 0);

    void *rwx = VirtualAlloc(0, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
    if (rwx) {
        s = veil_mem_seal(rwx, 4096);
        check(s == VEIL_DENIED, "a writable and executable page can't be sealed", s);
    } else {
        put("(no writable and executable page here: Security Mode; that check skipped)\n");
    }
    s = veil_mem_seal((void *)0x10000000000ull, 4096);
    check(s == VEIL_INVALID_ARGUMENT, "memory it doesn't have can't be sealed", s);

    /* 4. sec.drop */
    s = veil_ability_drop(VEIL_ABILITY_SEC_SEAL);
    check(s == VEIL_OK, "sec.seal dropped", s);
    uint8_t *later = 0;
    veil_mem_alloc(4096, VEIL_PROT_READ | VEIL_PROT_WRITE, (void **)&later);
    s = veil_mem_seal(later, 4096);
    check(s == VEIL_DENIED, "a seal after dropping sec.seal is refused", s);
    s = veil_ability_drop(1ull << 63);
    check(s == VEIL_INVALID_ARGUMENT, "an undefined ability can't be dropped", s);

    put("failures: ");
    put_dec(failures);
    put("\nwaiting 60 s for secret_reader.exe, then a fault with the first page in registers\n");
    Sleep(60000);

    /* A switch to Security Mode meanwhile (MODE APP <pid> SECURITY) wipes
     * secret memory: the first page is then all zeros. */
    uint32_t nonzero = 0;
    for (int i = 0; i < 4096; i++) nonzero += secret[i] != 0;
    put(nonzero ? "first page: intact\n" : "first page: wiped (all zeros)\n");

    /* 5. the fault: the first page's words on the stack and in registers */
    volatile uint64_t copy[32];
    const uint64_t *w = (const uint64_t *)secret;
    for (int i = 0; i < 32; i++) copy[i] = w[i];
    if (file != INVALID_HANDLE_VALUE) CloseHandle(file);
    __asm__ volatile(
        "mov %0, %%rbx\n\t"
        "mov %1, %%rsi\n\t"
        "mov %2, %%rdi\n\t"
        "mov %3, %%r12\n\t"
        "mov %4, %%rcx\n\t"
        "xor %%eax, %%eax\n\t"
        "movq (%%rax), %%rax\n\t"
        :
        : "r"(w[0]), "r"(w[1]), "r"(w[2]), "r"(w[3]), "m"(copy[0])
        : "rbx", "rsi", "rdi", "r12", "rcx", "rax", "memory");
    ExitProcess((uint32_t)failures);
}
