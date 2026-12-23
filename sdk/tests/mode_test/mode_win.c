/* mode_win: step N9's test of a program's own mode (NATIVE_ABI_DESIGN.md
 * §10), a plain Windows console program (kernel32, ws2_32; no manifest).
 * Run it twice on a system in Performance Mode, once as it is (RUN, it
 * follows the system) and once held in Security Mode (RUN SECURITY, or
 * "Open in Security Mode" in its menu). It reports what its mode gave it:
 *  - W^X: whether it may have a page writable and executable at once;
 *  - the firewall: whether it may listen on the network (port 47100);
 *  - the disk: it writes C:\home\tester\mode_win_<pid>.txt, and MODE in
 *    the terminal then shows how many KiB it wrote through and how many it
 *    left in the cache.
 * Then it waits three minutes (for MODE) and ends. */

#include <stdint.h>

typedef void *HANDLE;
#define WINAPI __stdcall
#define STD_OUTPUT_HANDLE ((uint32_t)-11)
#define GENERIC_WRITE 0x40000000u
#define CREATE_ALWAYS 2u
#define FILE_ATTRIBUTE_NORMAL 0x80u
#define INVALID_HANDLE_VALUE ((HANDLE)(intptr_t)-1)
#define MEM_COMMIT 0x1000u
#define MEM_RESERVE 0x2000u
#define PAGE_EXECUTE_READWRITE 0x40u
__declspec(dllimport) HANDLE WINAPI GetStdHandle(uint32_t which);
__declspec(dllimport) int WINAPI WriteFile(HANDLE h, const void *buf, uint32_t len, uint32_t *written, void *overlapped);
__declspec(dllimport) HANDLE WINAPI CreateFileA(const char *name, uint32_t access, uint32_t share, void *sa, uint32_t disposition, uint32_t flags, HANDLE tmpl);
__declspec(dllimport) int WINAPI CloseHandle(HANDLE h);
__declspec(dllimport) void *WINAPI VirtualAlloc(void *at, uint64_t size, uint32_t type, uint32_t protect);
__declspec(dllimport) uint32_t WINAPI GetCurrentProcessId(void);
__declspec(dllimport) uint32_t WINAPI GetLastError(void);
__declspec(dllimport) void WINAPI Sleep(uint32_t ms);
__declspec(dllimport) void WINAPI ExitProcess(uint32_t code);

typedef uintptr_t SOCKET;
#define INVALID_SOCKET ((SOCKET)~0ull)
#define AF_INET 2
#define SOCK_STREAM 1
#define IPPROTO_TCP 6
struct sockaddr_in { uint16_t sin_family; uint16_t sin_port; uint32_t sin_addr; char sin_zero[8]; };
typedef struct { uint16_t wVersion, wHighVersion; uint16_t iMaxSockets, iMaxUdpDg; char *lpVendorInfo; char szDescription[257]; char szSystemStatus[129]; } WSADATA;
__declspec(dllimport) int WINAPI WSAStartup(uint16_t version, WSADATA *data);
__declspec(dllimport) SOCKET WINAPI socket(int af, int type, int protocol);
__declspec(dllimport) int WINAPI bind(SOCKET s, const void *addr, int len);
__declspec(dllimport) int WINAPI listen(SOCKET s, int backlog);
__declspec(dllimport) int WINAPI closesocket(SOCKET s);
__declspec(dllimport) int WINAPI WSAGetLastError(void);
__declspec(dllimport) int WINAPI WSACleanup(void);

int _fltused = 0;

static HANDLE out;

static uint32_t text_len(const char *s) {
    uint32_t n = 0;
    while (s[n]) n++;
    return n;
}

static void put(const char *s) {
    uint32_t w;
    WriteFile(out, s, text_len(s), &w, 0);
}

static char *fmt_u32(char *b, uint32_t v) {
    char t[12];
    int i = 0;
    do { t[i++] = (char)('0' + v % 10); v /= 10; } while (v);
    while (i) *b++ = t[--i];
    *b = 0;
    return b;
}

static void put_u32(uint32_t v) {
    char b[12];
    fmt_u32(b, v);
    put(b);
}

void start(void) {
    out = GetStdHandle(STD_OUTPUT_HANDLE);
    uint32_t pid = GetCurrentProcessId();
    put("mode_win: pid "); put_u32(pid); put("\n");

    /* W^X */
    void *p = VirtualAlloc(0, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
    put(p ? "mode_win: writable+executable page: allowed\n" : "mode_win: writable+executable page: refused (W^X)\n");

    /* The firewall: listening on the network. */
    WSADATA wsa;
    WSAStartup(0x0202, &wsa);
    SOCKET s = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    struct sockaddr_in a = {0};
    a.sin_family = AF_INET;
    a.sin_port = (uint16_t)((47100 >> 8) | ((47100 & 0xFF) << 8));
    a.sin_addr = 0; /* 0.0.0.0: the network, not only this machine */
    int b = bind(s, &a, sizeof a);
    int l = b == 0 ? listen(s, 4) : -1;
    if (l == 0) {
        put("mode_win: listening on port 47100: allowed\n");
    } else {
        put("mode_win: listening on port 47100: refused, error ");
        put_u32((uint32_t)WSAGetLastError());
        put("\n");
    }

    /* The disk: 64 KiB to a file of its own. */
    char name[64] = "C:\\home\\tester\\mode_win_";
    char *e = fmt_u32(name + text_len(name), pid);
    e[0] = '.'; e[1] = 't'; e[2] = 'x'; e[3] = 't'; e[4] = 0;
    HANDLE f = CreateFileA(name, GENERIC_WRITE, 0, 0, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, 0);
    if (f == INVALID_HANDLE_VALUE) {
        put("mode_win: couldn't create "); put(name); put(", error "); put_u32(GetLastError()); put("\n");
    } else {
        static char block[4096];
        for (int i = 0; i < 4096; i++) block[i] = (char)('a' + i % 26);
        uint32_t total = 0, w;
        for (int i = 0; i < 16; i++) {
            if (WriteFile(f, block, sizeof block, &w, 0)) total += w;
        }
        CloseHandle(f);
        put("mode_win: wrote "); put_u32(total); put(" bytes to "); put(name); put(" (MODE shows how)\n");
    }
    put("mode_win: waiting 180 s\n");
    Sleep(180000);
    if (l == 0 || b == 0) closesocket(s);
    WSACleanup();
    put("mode_win: done\n");
    ExitProcess(0);
}
