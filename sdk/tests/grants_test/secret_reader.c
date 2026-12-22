/* secret_reader: the other side of grant_secret (NATIVE_ABI_DESIGN.md §10,
 * sec.secret). A plain Windows console program, no manifest. It reads
 * grant_secret's pid and page addresses from C:\home\tester\grant_secret.addr,
 * opens the process and reads both pages with ReadProcessMemory, and prints
 * what it got: the plain page must read (its text shows on the console,
 * and so in the kernel log), the secret page must be refused. In
 * grant_secret's control run (`plain`), both read.
 * Exits with 0 when what happened is what the pages are; 1 otherwise. */
#include <stdint.h>

typedef void *HANDLE;
#define WINAPI __stdcall
#define STD_OUTPUT_HANDLE ((uint32_t)-11)
#define GENERIC_READ 0x80000000u
#define OPEN_EXISTING 3u
#define FILE_ATTRIBUTE_NORMAL 0x80u
#define INVALID_HANDLE_VALUE ((HANDLE)(intptr_t)-1)
#define PROCESS_VM_READ 0x10u
#define PROCESS_QUERY_INFORMATION 0x400u
__declspec(dllimport) HANDLE WINAPI GetStdHandle(uint32_t which);
__declspec(dllimport) int WINAPI WriteFile(HANDLE h, const void *buf, uint32_t len, uint32_t *written, void *overlapped);
__declspec(dllimport) int WINAPI ReadFile(HANDLE h, void *buf, uint32_t len, uint32_t *read, void *overlapped);
__declspec(dllimport) HANDLE WINAPI CreateFileA(const char *name, uint32_t access, uint32_t share, void *sa, uint32_t disposition, uint32_t flags, HANDLE tmpl);
__declspec(dllimport) int WINAPI CloseHandle(HANDLE h);
__declspec(dllimport) HANDLE WINAPI OpenProcess(uint32_t access, int inherit, uint32_t pid);
__declspec(dllimport) int WINAPI ReadProcessMemory(HANDLE p, const void *at, void *buf, uint64_t n, uint64_t *read);
__declspec(dllimport) uint32_t WINAPI GetLastError(void);
__declspec(dllimport) void WINAPI ExitProcess(uint32_t code);

int _fltused = 0;

static HANDLE out;

static uint32_t text_len(const char *s) {
    uint32_t n = 0;
    while (s[n]) n++;
    return n;
}

static void put_n(const char *s, uint32_t n) {
    uint32_t w;
    WriteFile(out, s, n, &w, 0);
}

static void put(const char *s) { put_n(s, text_len(s)); }

static void put_dec(uint64_t v) {
    char b[24];
    int i = 23;
    b[i] = 0;
    do { b[--i] = (char)('0' + v % 10); v /= 10; } while (v);
    put(b + i);
}

/* A number at *p (decimal, or hex after 0x); *p moves past it and spaces. */
static uint64_t number(const char **p) {
    const char *s = *p;
    while (*s == ' ') s++;
    uint64_t v = 0;
    if (s[0] == '0' && s[1] == 'x') {
        s += 2;
        for (;;) {
            char c = *s;
            int d = c >= '0' && c <= '9' ? c - '0' : c >= 'a' && c <= 'f' ? c - 'a' + 10 : -1;
            if (d < 0) break;
            v = v * 16 + (uint64_t)d;
            s++;
        }
    } else {
        while (*s >= '0' && *s <= '9') v = v * 10 + (uint64_t)(*s++ - '0');
    }
    while (*s == ' ') s++;
    *p = s;
    return v;
}

/* Read one page of `proc` at `at`; print what came back. 1 if it read. */
static int read_page(HANDLE proc, uint64_t at, const char *which) {
    static char buf[4096];
    uint64_t got = 0;
    int ok = ReadProcessMemory(proc, (const void *)at, buf, sizeof buf, &got);
    put(which);
    if (ok) {
        put(": read ");
        put_dec(got);
        put(" bytes: ");
        put_n(buf, 40);
        put("\n");
    } else {
        put(": refused (error ");
        put_dec(GetLastError());
        put(", ");
        put_dec(got);
        put(" bytes)\n");
    }
    return ok;
}

void start(void) {
    out = GetStdHandle(STD_OUTPUT_HANDLE);
    HANDLE f = CreateFileA("C:\\home\\tester\\grant_secret.addr", GENERIC_READ, 1, 0, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, 0);
    if (f == INVALID_HANDLE_VALUE) {
        put("secret_reader: no C:\\home\\tester\\grant_secret.addr (start grant_secret.exe first)\n");
        ExitProcess(2);
    }
    char line[128];
    uint32_t n = 0;
    ReadFile(f, line, sizeof line - 1, &n, 0);
    CloseHandle(f);
    line[n] = 0;
    const char *p = line;
    uint64_t pid = number(&p), first = number(&p), plain = number(&p);
    put("secret_reader: pid ");
    put_dec(pid);
    put("\n");
    HANDLE proc = OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION, 0, (uint32_t)pid);
    if (!proc) {
        put("secret_reader: OpenProcess failed, error ");
        put_dec(GetLastError());
        put("\n");
        ExitProcess(3);
    }
    int read_plain = read_page(proc, plain, "plain page");
    int read_first = read_page(proc, first, "first page");
    CloseHandle(proc);
    /* The first page holds "OPENMARK__" in the control run: readable. */
    put(read_plain ? "secret_reader: done\n" : "secret_reader: FAIL: the plain page didn't read\n");
    ExitProcess(read_plain ? (uint32_t)read_first : 1);
}
