/* net_bridge: step N9's test of sec.endpoints and perf.flows for a Windows
 * program (NATIVE_ABI_DESIGN.md §8, §10). A Windows console program using
 * Winsock as any does, with a manifest (veilpack pack --windows) declaring
 * the endpoints tcp 10.0.2.2:7001 and tcp echo.test:7002, sec.endpoints in
 * its Security Mode profile and perf.flows in its Performance Mode one. It
 * runs on net_test's network (the host's echo servers on 7001 and 7002,
 * nothing on 7004, its DNS server for echo.test and other.test), and asks
 * veil_net_info, through the bridge, which profile is in force:
 *  - Security Mode: 10.0.2.2:7001 connects and echoes; 10.0.2.2:7002 is
 *    refused (WSAEACCES) until echo.test is looked up (getaddrinfo), then
 *    connects; other.test isn't looked up; 10.0.2.2:7004 is refused.
 *  - Performance Mode: 10.0.2.2:7001 connects without the firewall (fast);
 *    10.0.2.2:7004 goes through the firewall (checked) and is refused by
 *    the host (WSAECONNREFUSED), not by VEILOS.
 * It prints "ok:" or "FAIL:" per check and exits with the number of
 * failures. */
#include <veil.h>

typedef void *HANDLE;
typedef uint64_t SOCKET;
#define WINAPI __stdcall
#define STD_OUTPUT_HANDLE ((uint32_t)-11)
#define INVALID_SOCKET ((SOCKET)~0ull)
#define WSAEACCES 10013
#define WSAECONNREFUSED 10061

__declspec(dllimport) HANDLE WINAPI GetStdHandle(uint32_t which);
__declspec(dllimport) int WINAPI WriteFile(HANDLE h, const void *buf, uint32_t len, uint32_t *written, void *overlapped);
__declspec(dllimport) void WINAPI ExitProcess(uint32_t code);

struct sockaddr_in {
    uint16_t family;
    uint16_t port; /* network order */
    uint8_t addr[4];
    uint8_t zero[8];
};

struct addrinfo {
    int32_t flags, family, socktype, protocol;
    uint64_t addrlen;
    char *canonname;
    struct sockaddr_in *addr;
    struct addrinfo *next;
};

__declspec(dllimport) int WINAPI WSAStartup(uint16_t version, void *data);
__declspec(dllimport) int WINAPI WSAGetLastError(void);
__declspec(dllimport) SOCKET WINAPI socket(int af, int type, int protocol);
__declspec(dllimport) int WINAPI connect(SOCKET s, const struct sockaddr_in *to, int len);
__declspec(dllimport) int WINAPI send(SOCKET s, const char *buf, int len, int flags);
__declspec(dllimport) int WINAPI recv(SOCKET s, char *buf, int len, int flags);
__declspec(dllimport) int WINAPI closesocket(SOCKET s);
__declspec(dllimport) int WINAPI getaddrinfo(const char *node, const char *service, const struct addrinfo *hints, struct addrinfo **out);
__declspec(dllimport) void WINAPI freeaddrinfo(struct addrinfo *ai);

int _fltused = 0;

static uint64_t text_len(const char *s) {
    uint64_t n = 0;
    while (s[n]) n++;
    return n;
}

static void put(const char *s) {
    uint32_t done = 0;
    WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), s, (uint32_t)text_len(s), &done, 0);
}

static void put_dec(int64_t v) {
    char b[24];
    int i = 23, neg = v < 0;
    uint64_t u = neg ? (uint64_t)-v : (uint64_t)v;
    b[i] = 0;
    do { b[--i] = (char)('0' + u % 10); u /= 10; } while (u);
    if (neg) b[--i] = '-';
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

static VeilNetInfo info(void) {
    VeilNetInfo i = { .size = sizeof i };
    VeilStatus s = veil_net_info(&i);
    if (s != VEIL_OK) check(0, "veil_net_info through the bridge", s);
    return i;
}

/* Connects to 10.0.2.2:port: 0, or the Winsock error. `*out` the socket. */
static int connect_to(SOCKET *out, uint16_t port) {
    *out = socket(2, 1, 6);
    if (*out == INVALID_SOCKET) return WSAGetLastError();
    struct sockaddr_in a = { 2, (uint16_t)(port << 8 | port >> 8), { 10, 0, 2, 2 }, { 0 } };
    return connect(*out, &a, sizeof a) == 0 ? 0 : WSAGetLastError();
}

static int echoes(SOCKET s, const char *text) {
    int n = (int)text_len(text);
    if (send(s, text, n, 0) != n) return 0;
    char buf[64];
    int got = 0;
    while (got < n) {
        int r = recv(s, buf + got, (int)sizeof buf - got, 0);
        if (r <= 0) return 0;
        got += r;
    }
    for (int i = 0; i < n; i++)
        if (buf[i] != text[i]) return 0;
    return 1;
}

static void in_security(void) {
    VeilNetInfo i0 = info();
    check(i0.flags == VEIL_NET_RESTRICTED && i0.endpoints == 2, "sec.endpoints in force, two endpoints", i0.flags);
    SOCKET s;
    int e = connect_to(&s, 7001);
    check(e == 0, "10.0.2.2:7001 (declared) connects", e);
    if (e == 0) check(echoes(s, "win 7001"), "and echoes", 0);
    closesocket(s);

    e = connect_to(&s, 7002);
    check(e == WSAEACCES, "10.0.2.2:7002 refused before echo.test is looked up", e);
    closesocket(s);

    struct addrinfo *ai = 0;
    struct addrinfo hints = { 0, 2, 1, 6, 0, 0, 0, 0 };
    int r = getaddrinfo("other.test", "7002", &hints, &ai);
    check(r != 0, "other.test (not declared) isn't looked up", r);
    if (r == 0) freeaddrinfo(ai);

    ai = 0;
    r = getaddrinfo("echo.test", "7002", &hints, &ai);
    check(r == 0 && ai && ai->addr->addr[3] == 2, "echo.test looked up", r);
    if (r == 0 && ai) {
        s = socket(2, 1, 6);
        e = connect(s, ai->addr, (int)ai->addrlen) == 0 ? 0 : WSAGetLastError();
        check(e == 0, "echo.test:7002 connects", e);
        if (e == 0) check(echoes(s, "win echo.test"), "and echoes", 0);
        closesocket(s);
        freeaddrinfo(ai);
    }

    e = connect_to(&s, 7004);
    check(e == WSAEACCES, "10.0.2.2:7004 refused", e);
    closesocket(s);
    VeilNetInfo i1 = info();
    check(i1.refused >= i0.refused + 3 && i1.fast == i0.fast, "three refusals counted, nothing fast", (int64_t)(i1.refused - i0.refused));
}

static void in_performance(void) {
    VeilNetInfo p0 = info();
    check(p0.flags == VEIL_NET_FLOWS, "perf.flows in force", p0.flags);
    SOCKET s;
    int e = connect_to(&s, 7001);
    check(e == 0, "10.0.2.2:7001 connects", e);
    if (e == 0) check(echoes(s, "win fast"), "and echoes", 0);
    closesocket(s);
    VeilNetInfo p1 = info();
    check(p1.fast == p0.fast + 1 && p1.checked == p0.checked, "fast, the firewall skipped", (int64_t)(p1.fast - p0.fast));
    e = connect_to(&s, 7004);
    check(e == WSAECONNREFUSED, "10.0.2.2:7004: let out by the firewall, refused by the host", e);
    closesocket(s);
    VeilNetInfo p2 = info();
    check(p2.checked == p1.checked + 1, "checked by the firewall's rules", (int64_t)(p2.checked - p1.checked));
}

void start(void) {
    uint8_t wsa[512];
    check(WSAStartup(0x0202, wsa) == 0, "WSAStartup", 0);
    VeilModeInfo m = { .size = sizeof m };
    veil_mode_get(&m);
    if (m.mode == VEIL_MODE_SECURITY) {
        put("net_bridge: Security Mode\n");
        in_security();
    } else {
        put("net_bridge: Performance Mode\n");
        in_performance();
    }
    put("net_bridge: ");
    put_dec(failures);
    put(" failures\n");
    ExitProcess((uint32_t)failures);
}
