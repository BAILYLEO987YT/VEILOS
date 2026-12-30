// A program that goes online, for the question VEILOS asks about it the first
// time (src/net/online.rs): online1 PORT, a server on 10.0.2.2 (the host).
// While nobody has answered, nothing may go out and nothing may fail; then it
// all goes on, or is refused. It says so once a second until it's ended, so
// that the answer can be changed meanwhile. (tools/test_rig.py: online.)
// No C runtime of its own and no SDK, so it builds anywhere with clang (build.sh).
typedef unsigned U32;
typedef unsigned short W;
typedef unsigned long long SOCK;
typedef void *H;
#define IMP __declspec(dllimport)
#define NET __declspec(dllimport)
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP char *GetCommandLineA(void);
IMP void Sleep(U32);
IMP unsigned long long GetTickCount64(void);
IMP H CreateThread(void *, unsigned long long, U32 (*)(void *), void *, U32, U32 *);
IMP H CreateEventW(void *, int, int, const W *);
IMP U32 WaitForSingleObject(H, U32);
NET int WSAStartup(W, void *);
NET int WSAGetLastError(void);
NET SOCK socket(int, int, int);
NET int closesocket(SOCK);
NET int connect(SOCK, const void *, int);
NET int bind(SOCK, const void *, int);
NET int sendto(SOCK, const char *, int, int, const void *, int);
NET int send(SOCK, const char *, int, int);
NET int getsockopt(SOCK, int, int, char *, int *);
NET int ioctlsocket(SOCK, long, U32 *);
NET int select(int, void *, void *, void *, void *);
NET int WSAIoctl(SOCK, U32, void *, U32, void *, U32, U32 *, void *, void *);
NET int WSAGetOverlappedResult(SOCK, void *, U32 *, int, U32 *);

typedef struct { W family, port; unsigned char ip[4]; char zero[8]; } At;
typedef struct { U32 n; SOCK s[4]; } Set;
typedef struct { long s, us; } Time;
typedef struct { unsigned long long internal, high, offset; H event; } Over;

static void out(const char *s) {
    U32 n = 0, w;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &w, 0);
}

static void say(const char *what, int number) {
    char line[160], digits[12];
    int n = 0, d = 0;
    for (const char *s = "online1: "; *s;) line[n++] = *s++;
    while (*what && n < 130) line[n++] = *what++;
    line[n++] = ' ';
    if (number < 0) line[n++] = '-', number = -number;
    do digits[d++] = '0' + number % 10; while (number /= 10);
    while (d) line[n++] = digits[--d];
    line[n++] = '\r', line[n++] = '\n', line[n] = 0;
    out(line);
}

static At to(int port, int d) {
    At a = {2, (W)(port << 8 | port >> 8 & 255), {10, 0, 2, d}, {0}};
    return a;
}

static int port;

// 0, or why a connection that is waited for failed.
static int once(void) {
    At a = to(port, 2);
    SOCK s = socket(2, 1, 6);
    int e = connect(s, &a, sizeof a) ? WSAGetLastError() : 0;
    closesocket(s);
    return e;
}

static U32 waits(void *e) {
    *(volatile int *)e = once();
    return 0;
}

// Can it be written to, or has it failed? 1 and 2, or 0 after `ms`.
static int ready(SOCK s, int ms) {
    Set w = {1, {s}}, x = {1, {s}};
    Time t = {ms / 1000, ms % 1000 * 1000};
    select(0, 0, &w, &x, &t);
    return (w.n ? 1 : 0) | (x.n ? 2 : 0);
}

void start(void) {
    char data[512], *c = GetCommandLineA();
    while (*c) c++;
    while (c[-1] == ' ') c--;
    for (int by = 1; c[-1] >= '0' && c[-1] <= '9'; by *= 10) port += (*--c - '0') * by;
    WSAStartup(0x202, data);

    // As programs find out which way they'd go: nothing is sent.
    At a = to(port, 2);
    int e = 0, len = 4;
    U32 on = 1;
    SOCK u = socket(2, 2, 17);
    say("connected a UDP socket:", connect(u, &a, sizeof a));
    Sleep(1500);
    say("not asked yet", 0);

    // A connection nobody waits for, one a thread waits for, ConnectEx.
    SOCK n = socket(2, 1, 6), x = socket(2, 1, 6);
    U32 got = 0, flags = 0;
    ioctlsocket(n, 0x8004667E, &on);
    ioctlsocket(u, 0x8004667E, &on);
    say("connect at once:", connect(n, &a, sizeof a) ? WSAGetLastError() : 0);
    volatile int waited = -1;
    H thread = CreateThread(0, 0, waits, (void *)&waited, 0, 0);
    static const unsigned char CONNECTEX[16] = {0xB9, 7, 0xA2, 0x25, 0xF3, 0xDD, 0x60, 0x46, 0x8E, 0xE9, 0x76, 0xE5, 0x8C, 0x74, 6, 0x3E};
    int (*connect_ex)(SOCK, const void *, int, void *, U32, U32 *, Over *) = 0;
    WSAIoctl(x, 0xC8000006, (void *)CONNECTEX, 16, &connect_ex, 8, &got, 0, 0);
    At any = {2};
    bind(x, &any, sizeof any);
    Over o = {0, 0, 0, CreateEventW(0, 1, 0, 0)};
    int began = connect_ex(x, &a, sizeof a, 0, 0, 0, &o) ? 0 : WSAGetLastError();
    say("ConnectEx:", began);
    say("a datagram:", send(u, "hello", 5, 0));
    int held = ready(n, 3000) == 0 && waited == -1 && WaitForSingleObject(o.event, 0) != 0;
    say("held:", held);

    WaitForSingleObject(thread, 0xFFFFFFFF);
    say("the thread's connection:", waited);
    say("the one nobody waited for:", ready(n, 5000));
    getsockopt(n, 0xFFFF, 0x1007, (char *)&e, &len);
    say("its error:", e);
    say("ConnectEx's:", began && began != 997 ? began : WSAGetOverlappedResult(x, &o, &got, 1, &flags) ? 0 : WSAGetLastError());
    say("a datagram now:", send(u, "hello", 5, 0) == 5 ? 0 : WSAGetLastError());
    for (;;) {
        say("going online:", once());
        Sleep(1000);
    }
}
