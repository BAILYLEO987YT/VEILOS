// Winsock's network events (WSAEventSelect), as Chromium uses them: each
// connection attempt waits on an event, and then WSAEnumNetworkEvents must say
// how it went. No C runtime and no SDK, so it builds anywhere with clang
// (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef unsigned short W;
typedef void *H;
#define IMP __declspec(dllimport)
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP H CreateEventW(void *, int, int, const W *);
IMP U32 WaitForSingleObject(H, U32);
IMP void Sleep(U32);
IMP H CreateThread(void *, U64, U32 (*)(void *), void *, U32, U32 *);
IMP int SwitchToThread(void);
IMP void ExitProcess(U32);
IMP int WSAStartup(W, void *);
IMP int WSAGetLastError(void);
IMP U64 socket(int, int, int);
IMP int closesocket(U64);
IMP int bind(U64, const void *, int);
IMP int listen(U64, int);
IMP int getsockname(U64, void *, int *);
IMP int connect(U64, const void *, int);
IMP U64 accept(U64, void *, int *);
IMP int getsockopt(U64, int, int, void *, int *);
IMP int send(U64, const void *, int, int);
IMP int recv(U64, void *, int, int);
IMP int WSAEventSelect(U64, H, int);
IMP int WSAEnumNetworkEvents(U64, H, void *);

enum { READ = 1, WRITE = 2, ACCEPT = 8, CONNECT = 16, CLOSE = 32 };
typedef struct { int events, errors[10]; } NE;
typedef struct { W family, port; unsigned char ip[4]; U64 zero; } SA;
void *memset(void *d, int c, U64 n) { unsigned char *p = d; while (n--) *p++ = c; return d; }

static void out(const char *s) { U32 n = 0, w; while (s[n]) n++; WriteFile(GetStdHandle((U32)-11), s, n, &w, 0); }
static void num(int v) {
    char b[12]; int i = 11; unsigned u = v < 0 ? -v : v;
    b[11] = 0;
    do b[--i] = '0' + u % 10; while (u /= 10);
    if (v < 0) b[--i] = '-';
    out(b + i);
}
static int bad;
static void check(const char *what, int ok, int got) {
    if (ok) return;
    bad++; out("FAILED: "), out(what), out(" ("), num(got), out(")\n");
}
static SA at(int a, int b, int c, int d, int port) {
    SA s = {2, (W)(port >> 8 | port << 8), {a, b, c, d}, 0};
    return s;
}
static NE ask(U64 s, H e) {
    NE n; memset(&n, 0xAA, sizeof n);
    if (WSAEnumNetworkEvents(s, e, &n)) n.events = -1;
    return n;
}
static int set(H e, U32 ms) { return WaitForSingleObject(e, ms) == 0; }

static U64 server; static SA where;
/// Two ends of a connection on this machine.
static void pair(U64 *mine, U64 *theirs) {
    *mine = socket(2, 1, 6);
    check("connect here", connect(*mine, &where, 16) == 0, WSAGetLastError());
    *theirs = accept(server, 0, 0);
}

/* Data that comes just as a program asks what happened is told of too. Eight
 * connections at once, each sent single bytes with a random gap between them:
 * the thread that watches them then has little rest. */
enum { STREAMS = 8, SECONDS = 20 };
typedef struct { U64 from, to; volatile U32 sent, taken; volatile int ended, lost; } Stream;
static Stream streams[STREAMS];
static volatile int stop;
static U32 sender(void *p) {
    Stream *t = p;
    U32 seed = (U32)(t - streams) + 1;
    while (!stop) {
        if (t->sent - t->taken > 4) { SwitchToThread(); continue; }
        seed = seed * 1103515245 + 12345;
        for (volatile U32 k = (seed >> 16) % 3000; k; k--) ;
        t->sent++;
        while (send(t->to, "x", 1, 0) != 1) Sleep(1);
    }
    return 0;
}
static U32 reader(void *p) {
    Stream *t = p;
    char data[64];
    H e = CreateEventW(0, 1, 0, 0);
    WSAEventSelect(t->from, e, READ | CLOSE);
    CreateThread(0, 0, sender, t, 0, 0);
    while (!stop) {
        if (!set(e, 3000) && !stop) { t->lost = recv(t->from, data, sizeof data, 0) > 0; break; }
        ask(t->from, e);
        int n;
        while ((n = recv(t->from, data, sizeof data, 0)) > 0) t->taken += n;
    }
    t->ended = 1;
    return 0;
}
static void pour(void) {
    int total = 0;
    for (int i = 0; i < STREAMS; i++) {
        pair(&streams[i].from, &streams[i].to);
        CreateThread(0, 0, reader, &streams[i], 0, 0);
    }
    for (int s = 0; s < SECONDS; s++) Sleep(1000);
    stop = 1;
    for (int i = 0; i < STREAMS; i++) {
        for (int k = 0; k < 400 && !streams[i].ended; k++) Sleep(10);
        check("told of all that came, but stopped after", !streams[i].lost, streams[i].taken);
        total += streams[i].taken;
    }
    check("they moved", total > 1000, total);
    num(total), out(" bytes\n");
}

void start(void) {
    static char data[512];
    check("WSAStartup", WSAStartup(0x202, data) == 0, 0);
    server = socket(2, 1, 6);
    where = at(127, 0, 0, 1, 0);
    int len = 16;
    bind(server, &where, 16), listen(server, 5), getsockname(server, &where, &len);

    // A connection that's refused says so once, with why. 10.0.2.2 is QEMU's
    // host, where nothing listens on port 1.
    out("refused\n");
    for (int i = 0; i < 20; i++) {
        H e = CreateEventW(0, 1, 0, 0);
        U64 s = socket(2, 1, 6);
        SA no = at(10, 0, 2, 2, 1);
        WSAEventSelect(s, e, CONNECT);
        check("it's begun", connect(s, &no, 16) == -1 && WSAGetLastError() == 10035, WSAGetLastError());
        check("its event", set(e, 5000), i);
        NE n = ask(s, e);
        check("FD_CONNECT", n.events == CONNECT, n.events);
        check("refused", n.errors[4] == 10061, n.errors[4]);
        check("told once", !set(e, 60), i);
        closesocket(s);
    }

    // One that succeeds is never over within the call either, not even on this
    // machine or when the answer is quick: Chrome ends its network process if
    // connect returns 0.
    out("connected\n");
    for (int i = 0; i < 20; i++) {
        H e = CreateEventW(0, 1, 0, 0);
        U64 s = socket(2, 1, 6);
        WSAEventSelect(s, e, CONNECT);
        check("not at once", connect(s, &where, 16) == -1 && WSAGetLastError() == 10035, WSAGetLastError());
        check("its event", set(e, 5000), i);
        NE n = ask(s, e);
        check("FD_CONNECT", n.events == CONNECT && n.errors[4] == 0, n.events);
        check("already connected", connect(s, &where, 16) == -1 && WSAGetLastError() == 10056, WSAGetLastError());
        U64 other = accept(server, 0, 0);
        check("it works", send(s, "x", 1, 0) == 1 && recv(other, data, 9, 0) == 1, WSAGetLastError());
        closesocket(s), closesocket(other);
    }

    // A socket is closed while it's watched, and its handle is given to a new
    // one: what happens to the old connection isn't the new one's news.
    // Nothing answers at 10.0.2.99, so the new one stays undecided.
    out("a handle used again\n");
    int again = 0;
    for (int i = 0; i < 20; i++) {
        U64 mine, theirs;
        pair(&mine, &theirs);
        H old = CreateEventW(0, 1, 0, 0), e = CreateEventW(0, 1, 0, 0);
        WSAEventSelect(mine, old, READ | CLOSE);
        Sleep(30 + i);
        closesocket(mine);
        U64 s = socket(2, 1, 6);
        again += s == mine;
        SA nobody = at(10, 0, 2, 99, 80);
        WSAEventSelect(s, e, CONNECT);
        connect(s, &nobody, 16);
        send(theirs, "bye", 3, 0), closesocket(theirs);
        check("the new one's event stays unset", !set(e, 120), i);
        check("and the old one's", !set(old, 0), i);
        NE n = ask(s, 0);
        check("nothing to say", n.events == 0, n.events);
        closesocket(s);
    }
    check("handles were used again", again > 0, again);

    // An event is only set for what the program asked about.
    out("only what's asked\n");
    {
        U64 mine, theirs;
        pair(&mine, &theirs);
        H e = CreateEventW(0, 1, 0, 0);
        WSAEventSelect(mine, e, READ);
        check("nothing yet", !set(e, 80), 0);
        send(theirs, "data", 4, 0);
        check("data", set(e, 1000), 0);
        NE n = ask(mine, e);
        check("FD_READ", n.events == READ, n.events);
        check("read", recv(mine, data, 100, 0) == 4, WSAGetLastError());
        ask(mine, e);
        closesocket(theirs);
        check("the end wasn't asked about", !set(e, 120), 0);
        WSAEventSelect(mine, e, READ | CLOSE);
        check("now it is", set(e, 1000), 0);
        n = ask(mine, e);
        check("FD_CLOSE", n.events == CLOSE && n.errors[5] == 0, n.events);
        closesocket(mine);
        check("closed", closesocket(mine) == -1 && WSAGetLastError() == 10038, WSAGetLastError());
    }
    out("streams\n");
    pour();
    out(bad ? "wsev1: FAILED\n" : "wsev1: all passed\n");
    ExitProcess(bad != 0);
}
