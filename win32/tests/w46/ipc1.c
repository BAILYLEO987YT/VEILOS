// Pipes, sockets, overlapped I/O and completion ports as Windows keeps them
// (BROWSER_DESIGN.md, B2): what Chromium's IPC and Node's child processes are
// built on.
// ipc1: every check, then a parent and a child exchange 10,000 messages. No C
// runtime and no SDK, so it builds anywhere with clang (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef unsigned short W;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)
typedef struct { U64 status, bytes; U32 off, offhi; H event; } OV;
typedef struct { U64 key; OV *ov; U64 status; U32 bytes, pad; } ENTRY;
typedef struct { H process, thread; U32 pid, tid; } PI;

IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP int ReadFile(H, void *, U32, U32 *, void *);
IMP int CreatePipe(H *, H *, void *, U32);
IMP H CreateNamedPipeW(const W *, U32, U32, U32, U32, U32, U32, void *);
IMP H CreateFileW(const W *, U32, U32, void *, U32, U32, H);
IMP int ConnectNamedPipe(H, OV *);
IMP int DisconnectNamedPipe(H);
IMP int PeekNamedPipe(H, void *, U32, U32 *, U32 *, U32 *);
IMP int TransactNamedPipe(H, const void *, U32, void *, U32, U32 *, OV *);
IMP int CallNamedPipeW(const W *, const void *, U32, void *, U32, U32 *, U32);
IMP int SetNamedPipeHandleState(H, U32 *, U32 *, U32 *);
IMP int GetNamedPipeHandleStateW(H, U32 *, U32 *, U32 *, U32 *, W *, U32);
IMP int GetNamedPipeInfo(H, U32 *, U32 *, U32 *, U32 *);
IMP int GetNamedPipeClientProcessId(H, U32 *);
IMP int GetNamedPipeServerProcessId(H, U32 *);
IMP int WaitNamedPipeW(const W *, U32);
IMP int FlushFileBuffers(H);
IMP int CloseHandle(H);
IMP H CreateIoCompletionPort(H, H, U64, U32);
IMP int GetQueuedCompletionStatus(H, U32 *, U64 *, OV **, U32);
IMP int GetQueuedCompletionStatusEx(H, ENTRY *, U32, U32 *, U32, int);
IMP int PostQueuedCompletionStatus(H, U32, U64, OV *);
IMP int SetFileCompletionNotificationModes(H, U8);
IMP int GetOverlappedResult(H, OV *, U32 *, int);
IMP int GetOverlappedResultEx(H, OV *, U32 *, U32, int);
IMP int CancelIo(H);
IMP int CancelIoEx(H, OV *);
IMP int CancelSynchronousIo(H);
IMP H CreateEventW(void *, int, int, const W *);
IMP int SetEvent(H);
IMP H CreateThread(void *, U64, U32 (*)(void *), void *, U32, U32 *);
IMP U32 WaitForSingleObject(H, U32);
IMP int GetExitCodeProcess(H, U32 *);
IMP int CreateProcessW(const W *, W *, void *, void *, int, U32, void *, const W *, void *, PI *);
IMP U32 GetModuleFileNameW(H, W *, U32);
IMP W *GetCommandLineW(void);
IMP U32 GetCurrentProcessId(void);
IMP int QueryPerformanceCounter(U64 *);
IMP int QueryPerformanceFrequency(U64 *);
IMP void Sleep(U32);
IMP U32 GetLastError(void);
IMP void SetLastError(U32);
IMP void ExitProcess(U32);
IMP int NtQueryInformationFile(H, void *, void *, U32, U32);

#define BAD ((H)-1ll)
#define GR 0x80000000u
#define GW 0x40000000u
#define INBOUND 1
#define OUTBOUND 2
#define DUPLEX 3
#define OVERLAPPED 0x40000000u
#define FIRST 0x80000u
#define MESSAGE 6 // PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE
#define NOWAIT 1
#define PENDING 997
#define FOREVER 0xFFFFFFFFu

static int failed;
int _fltused;
void *memset(void *d, int c, U64 n) { U8 *p = d; while (n--) *p++ = c; return d; }

static void out(const char *s) {
    U32 n = 0, w;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &w, 0);
}
static char *dec(char *p, U64 v) {
    char t[24];
    int n = 0;
    do t[n++] = '0' + v % 10; while (v /= 10);
    while (n) *p++ = t[--n];
    return p;
}
static void check(const char *what, int ok, U64 got) {
    char b[200], *p = b;
    if (ok) return;
    failed++;
    for (const char *s = "FAILED: "; *s;) *p++ = *s++;
    while (*what) *p++ = *what++;
    for (const char *s = " (got "; *s;) *p++ = *s++;
    p = dec(p, got);
    *p++ = ')', *p++ = '\n', *p = 0;
    out(b);
}
#define OK(what, call) do { SetLastError(0); int ok_ = (call) != 0; check(what, ok_, GetLastError()); } while (0)
#define FAILS(what, call, err) do { SetLastError(0); int ok_ = (call) != 0; U32 e_ = GetLastError(); check(what, !ok_ && e_ == (err), ok_ ? 0 : e_); } while (0)
#define IS(what, value, want) do { U64 v_ = (U64)(value); check(what, v_ == (U64)(want), v_); } while (0)

static int same(const void *a, const char *b, U32 n) {
    const char *p = a;
    for (U32 i = 0; i < n; i++) if (p[i] != b[i]) return 0;
    return 1;
}
static U64 ms(void) {
    U64 t, f;
    QueryPerformanceCounter(&t), QueryPerformanceFrequency(&f);
    return t * 1000 / f;
}

static W name[64];
// \\.\pipe\ipc1-PID-X
static const W *pipe_name(U32 pid, char x) {
    char b[24], *e = dec(b, pid);
    W *p = name;
    for (const char *s = "\\\\.\\pipe\\ipc1-"; *s;) *p++ = *s++;
    for (char *s = b; s < e;) *p++ = *s++;
    *p++ = '-', *p++ = x, *p = 0;
    return name;
}
static H server(char x, U32 open, U32 mode, U32 max, U32 size) {
    return CreateNamedPipeW(pipe_name(GetCurrentProcessId(), x), open, mode, max, size, size, 0, 0);
}
static H client(char x, U32 access, U32 flags) {
    return CreateFileW(pipe_name(GetCurrentProcessId(), x), access, 0, 0, 3, flags, 0);
}
static H event(void) { return CreateEventW(0, 1, 0, 0); }

// -----| anonymous pipes |-----

typedef struct { H h; void *buf; U32 len, delay, got; int ok; U32 err; } JOB;
static U32 read_job(void *p) {
    JOB *j = p;
    if (j->delay) Sleep(j->delay);
    j->ok = ReadFile(j->h, j->buf, j->len, &j->got, 0);
    j->err = GetLastError();
    return 0;
}
static U32 drain_job(void *p) {
    JOB *j = p;
    static U8 b[5000];
    U32 n;
    Sleep(j->delay);
    while (j->got < j->len && ReadFile(j->h, b, sizeof b, &n, 0)) {
        for (U32 i = 0; i < n; i++) if (b[i] != (U8)((j->got + i) * 7)) j->ok = 0;
        j->got += n;
    }
    return 0;
}
static U8 big[3 << 20];

static void anonymous(void) {
    H r, w;
    U32 n = 9, a = 9;
    U8 b[64];
    OK("CreatePipe", CreatePipe(&r, &w, 0, 0));
    IS("handles are multiples of 4", ((U64)r | (U64)w) & 3, 0);
    OK("write", WriteFile(w, "hello", 5, &n, 0));
    OK("peek", PeekNamedPipe(r, b, 3, &n, &a, 0));
    check("peek takes nothing", n == 3 && a == 5 && same(b, "hel", 3), n);
    OK("read", ReadFile(r, b, 64, &n, 0));
    check("read what's there", n == 5 && same(b, "hello", 5), n);
    FAILS("reading the write end", ReadFile(w, b, 1, &n, 0), 5);
    FAILS("writing the read end", WriteFile(r, b, 1, &n, 0), 5);
    // A write of nothing is read as nothing.
    JOB j = { r, b, 64, 0, 9 };
    H t = CreateThread(0, 0, read_job, &j, 0, 0);
    Sleep(20);
    OK("write of nothing", WriteFile(w, b, 0, &n, 0));
    IS("the read ends", WaitForSingleObject(t, 2000), 0);
    check("with nothing", j.ok && j.got == 0, j.got);
    CloseHandle(t);
    // CancelSynchronousIo.
    j = (JOB){ r, b, 64, 0, 9 };
    t = CreateThread(0, 0, read_job, &j, 0, 0);
    Sleep(20);
    OK("CancelSynchronousIo", CancelSynchronousIo(t));
    IS("the read ends", WaitForSingleObject(t, 2000), 0);
    check("as cancelled", !j.ok && j.err == 995, j.err);
    FAILS("nothing to cancel", CancelSynchronousIo(t), 1168);
    CloseHandle(t);
    // What the pipe can't hold waits for the reader.
    for (U32 i = 0; i < sizeof big; i++) big[i] = i * 7;
    j = (JOB){ r, 0, sizeof big, 30, 0, 1 };
    t = CreateThread(0, 0, drain_job, &j, 0, 0);
    OK("write 3 MB", WriteFile(w, big, sizeof big, &n, 0));
    IS("all of it", n, sizeof big);
    IS("the reader ends", WaitForSingleObject(t, 5000), 0);
    check("in order", j.ok && j.got == sizeof big, j.got);
    CloseHandle(t);
    // The writer goes: what it wrote can be read, then the pipe is broken.
    WriteFile(w, "end", 3, &n, 0);
    CloseHandle(w);
    OK("read after the writer went", ReadFile(r, b, 64, &n, 0));
    IS("the rest", n, 3);
    FAILS("then broken", ReadFile(r, b, 64, &n, 0), 109);
    FAILS("peek says so too", PeekNamedPipe(r, 0, 0, 0, &a, 0), 109);
    CloseHandle(r);
    CreatePipe(&r, &w, 0, 0);
    j = (JOB){ r, b, 64, 0, 9 };
    t = CreateThread(0, 0, read_job, &j, 0, 0);
    Sleep(20);
    CloseHandle(w);
    IS("a waiting read ends with the writer", WaitForSingleObject(t, 2000), 0);
    check("as broken", !j.ok && j.err == 109, j.err);
    CloseHandle(t), CloseHandle(r);
    CreatePipe(&r, &w, 0, 0);
    CloseHandle(r);
    FAILS("write with no reader", WriteFile(w, "x", 1, &n, 0), 232);
    CloseHandle(w);
}

// -----| completion ports |-----

static U32 port_job(void *p) {
    JOB *j = p;
    U64 k;
    OV *o = (OV *)8;
    j->ok = GetQueuedCompletionStatus(j->h, &j->got, &k, &o, FOREVER);
    j->err = GetLastError();
    if (!j->ok && o) j->err = 1;
    return 0;
}

static void ports(void) {
    H p = CreateIoCompletionPort(BAD, 0, 0, 0);
    U32 n = 7;
    U64 k = 7;
    OV o, *po = &o;
    ENTRY e[8];
    check("CreateIoCompletionPort", p != 0, GetLastError());
    FAILS("an empty port", GetQueuedCompletionStatus(p, &n, &k, &po, 0), 258);
    IS("no overlapped", po, 0);
    U64 t = ms();
    FAILS("a wait that ends", GetQueuedCompletionStatus(p, &n, &k, &po, 50), 258);
    t = ms() - t;
    check("after 50 ms", t >= 45 && t < 500, t);
    for (int i = 0; i < 1000; i++) PostQueuedCompletionStatus(p, i, i * 3, (OV *)(U64)(i + 1));
    IS("one packet", GetQueuedCompletionStatus(p, &n, &k, &po, 0), 1);
    check("the first", n == 0 && k == 0 && po == (OV *)1, n);
    U32 got, all = 1;
    int order = 1;
    while (all < 1000 && GetQueuedCompletionStatusEx(p, e, 8, &got, 0, 0)) {
        for (U32 i = 0; i < got; i++, all++) order &= e[i].bytes == all && e[i].key == all * 3 && e[i].ov == (OV *)(U64)(all + 1);
    }
    check("1000 packets in order", order && all == 1000, all);
    FAILS("none left", GetQueuedCompletionStatusEx(p, e, 8, &got, 0, 0), 258);
    // A thread that waits is woken, and one waiting when the port closes too.
    JOB j = { p };
    H th = CreateThread(0, 0, port_job, &j, 0, 0);
    Sleep(20);
    PostQueuedCompletionStatus(p, 42, 1, 0);
    IS("a waiting thread is woken", WaitForSingleObject(th, 2000), 0);
    check("with the packet", j.ok && j.got == 42, j.got);
    CloseHandle(th);
    th = CreateThread(0, 0, port_job, &j, 0, 0);
    Sleep(20);
    CloseHandle(p);
    IS("closing the port ends a wait", WaitForSingleObject(th, 2000), 0);
    check("as abandoned", !j.ok && j.err == 735, j.err);
    CloseHandle(th);
}

// -----| named pipes |-----

static U32 transact_server(void *p) {
    H h = p;
    U8 b[64];
    U32 n;
    if (!ConnectNamedPipe(h, 0) && GetLastError() != 535) return 1;
    while (ReadFile(h, b, sizeof b, &n, 0)) {
        for (U32 i = 0; i < n; i++) b[i] ^= 0x20;
        WriteFile(h, b, n, &n, 0);
    }
    U32 e = GetLastError();
    DisconnectNamedPipe(h);
    return e;
}

static void named(void) {
    U32 n, a, l, f, m;
    U8 b[64];
    H s = server('a', DUPLEX, MESSAGE, 2, 4096), c, s2, t;
    check("CreateNamedPipe", s != BAD, GetLastError());
    IS("first instance refused", server('a', DUPLEX | FIRST, MESSAGE, 2, 4096), BAD);
    IS("as access denied", GetLastError(), 5);
    FAILS("read before a client", ReadFile(s, b, 1, &n, 0), 536);
    IS("another direction", server('a', INBOUND, MESSAGE, 2, 4096), BAD);
    s2 = server('a', DUPLEX, MESSAGE, 2, 4096);
    check("a second instance", s2 != BAD, GetLastError());
    IS("a third refused", server('a', DUPLEX, MESSAGE, 2, 4096), BAD);
    IS("as busy", GetLastError(), 231);
    CloseHandle(s2);
    c = client('a', GR | GW, 0);
    check("CreateFile", c != BAD, GetLastError());
    IS("no instance free", client('a', GR | GW, 0), BAD);
    IS("so busy", GetLastError(), 231);
    FAILS("WaitNamedPipe times out", WaitNamedPipeW(pipe_name(GetCurrentProcessId(), 'a'), 20), 121);
    FAILS("no such pipe", WaitNamedPipeW(pipe_name(GetCurrentProcessId(), 'z'), 20), 2);
    IS("nor to open", client('z', GR | GW, 0), BAD);
    IS("not found", GetLastError(), 2);
    FAILS("connected already", ConnectNamedPipe(s, 0), 535);
    OK("client pid", GetNamedPipeClientProcessId(s, &n));
    IS("is ours", n, GetCurrentProcessId());
    OK("server pid", GetNamedPipeServerProcessId(c, &n));
    IS("is ours", n, GetCurrentProcessId());
    OK("GetNamedPipeInfo", GetNamedPipeInfo(s, &f, &a, &l, &m));
    check("server end, messages, 2 at most", f == 5 && m == 2 && a == 4096 && l == 4096, f);
    OK("handle state", GetNamedPipeHandleStateW(c, &f, &n, 0, 0, 0, 0));
    check("a client begins in byte mode", f == 0 && n == 1, f);
    // The client reads bytes across messages, then whole messages.
    WriteFile(s, "one", 3, &n, 0), WriteFile(s, "two", 3, &n, 0);
    OK("byte read", ReadFile(c, b, 64, &n, 0));
    check("of two messages", n == 6 && same(b, "onetwo", 6), n);
    f = 2;
    OK("to message mode", SetNamedPipeHandleState(c, &f, 0, 0));
    WriteFile(s, "first", 5, &n, 0), WriteFile(s, "", 0, &n, 0), WriteFile(s, "third", 5, &n, 0);
    OK("peek", PeekNamedPipe(c, b, 2, &n, &a, &l));
    check("at a message", n == 2 && a == 10 && l == 3, l);
    FAILS("part of a message", ReadFile(c, b, 3, &n, 0), 234);
    check("the part", n == 3 && same(b, "fir", 3), n);
    OK("its rest", ReadFile(c, b, 64, &n, 0));
    check("only it", n == 2 && same(b, "st", 2), n);
    OK("an empty message", ReadFile(c, b, 64, &n, 0));
    IS("is empty", n, 0);
    OK("the last", ReadFile(c, b, 64, &n, 0));
    check("whole", n == 5 && same(b, "third", 5), n);
    // Calls that don't wait.
    f = 3;
    OK("PIPE_NOWAIT", SetNamedPipeHandleState(c, &f, 0, 0));
    FAILS("nothing to read", ReadFile(c, b, 64, &n, 0), 232);
    static U8 fill[4000];
    OK("fits", WriteFile(c, fill, 4000, &n, 0));
    OK("doesn't", WriteFile(c, fill, 4000, &n, 0));
    IS("so none written", n, 0);
    OK("disconnect", DisconnectNamedPipe(s));
    FAILS("the client's end is dead", WriteFile(c, b, 1, &n, 0), 233);
    FAILS("the server's too", ReadFile(s, b, 1, &n, 0), 233);
    CloseHandle(c);
    IS("not listening yet", client('a', GR | GW, 0), BAD);
    IS("so busy", GetLastError(), 231);
    // Listening again, a client comes and asks.
    t = CreateThread(0, 0, transact_server, s, 0, 0);
    OK("WaitNamedPipe", WaitNamedPipeW(pipe_name(GetCurrentProcessId(), 'a'), 2000));
    c = client('a', GR | GW, 0);
    check("a new client", c != BAD, GetLastError());
    FAILS("a transaction needs message mode", TransactNamedPipe(c, "ABC", 3, b, 64, &n, 0), 230);
    f = 2;
    SetNamedPipeHandleState(c, &f, 0, 0);
    OK("TransactNamedPipe", TransactNamedPipe(c, "ABC", 3, b, 64, &n, 0));
    check("answered", n == 3 && same(b, "abc", 3), n);
    FAILS("an answer too long", TransactNamedPipe(c, "ABC", 3, b, 2, &n, 0), 234);
    IS("comes in part", n, 2);
    OK("and the rest", ReadFile(c, b, 64, &n, 0));
    IS("after", n, 1);
    CloseHandle(c);
    WaitForSingleObject(t, 2000), CloseHandle(t);
    t = CreateThread(0, 0, transact_server, s, 0, 0);
    OK("CallNamedPipe", CallNamedPipeW(pipe_name(GetCurrentProcessId(), 'a'), "XY", 2, b, 64, &n, 2000));
    check("answered", n == 2 && same(b, "xy", 2), n);
    WaitForSingleObject(t, 2000), CloseHandle(t);
    CloseHandle(s);
    IS("the name goes with the last server", client('a', GR | GW, 0), BAD);
    IS("not found", GetLastError(), 2);
    // Directions.
    s = server('b', INBOUND, 0, 1, 4096);
    IS("reading a pipe clients write", client('b', GR, 0), BAD);
    IS("denied", GetLastError(), 5);
    c = client('b', GW, 0);
    check("writing it", c != BAD, GetLastError());
    f = 2;
    FAILS("no message mode on bytes", SetNamedPipeHandleState(c, &f, 0, 0), 87);
    // FlushFileBuffers waits for the reader.
    JOB j = { s, b, 64, 40, 0 };
    WriteFile(c, "flush", 5, &n, 0);
    t = CreateThread(0, 0, read_job, &j, 0, 0);
    OK("flush", FlushFileBuffers(c));
    IS("once read", j.got ? j.got : (WaitForSingleObject(t, 500), j.got), 5);
    WaitForSingleObject(t, 2000), CloseHandle(t);
    CloseHandle(c);
    FAILS("a client that has gone", ConnectNamedPipe(s, 0), 232);
    CloseHandle(s);
}

// -----| overlapped |-----

static void overlapped(void) {
    U8 b[64], b2[64];
    U32 n;
    U64 k;
    OV r = { 0 }, w = { 0 }, x = { 0 }, *po;
    U32 mode[2];
    U64 io[2];
    H p = CreateIoCompletionPort(BAD, 0, 0, 0);
    H s = server('o', DUPLEX | OVERLAPPED, 0, 1, 4096), c;
    r.event = event();
    FAILS("a connect that waits", ConnectNamedPipe(s, &r), PENDING);
    IS("says pending", r.status, 0x103);
    IS("event not set", WaitForSingleObject(r.event, 0), 258);
    FAILS("no result yet", GetOverlappedResult(s, &r, &n, 0), 996);
    FAILS("nor in 20 ms", GetOverlappedResultEx(s, &r, &n, 20, 0), 258);
    c = client('o', GR | GW, OVERLAPPED);
    check("client", c != BAD, GetLastError());
    IS("event set", WaitForSingleObject(r.event, 2000), 0);
    OK("connected", GetOverlappedResult(s, &r, &n, 1));
    NtQueryInformationFile(s, io, mode, 4, 16);
    IS("asynchronous mode", mode[0], 0);
    // A pending read, by its event, then by the port.
    FAILS("a read that waits", ReadFile(s, b, 64, 0, &r), PENDING);
    IS("event reset", WaitForSingleObject(r.event, 0), 258);
    OK("write", WriteFile(c, "abc", 3, 0, &w));
    IS("finished at once", w.status, 0);
    OK("read done", GetOverlappedResult(s, &r, &n, 1));
    check("with the data", n == 3 && same(b, "abc", 3), n);
    OK("a file on the port", CreateIoCompletionPort(s, p, 77, 0));
    FAILS("only once", CreateIoCompletionPort(s, p, 78, 0), 87);
    x.event = 0;
    FAILS("a read that waits", ReadFile(s, b, 64, 0, &x), PENDING);
    FAILS("no packet yet", GetQueuedCompletionStatus(p, &n, &k, &po, 0), 258);
    WriteFile(c, "packet", 6, 0, &w);
    OK("its packet", GetQueuedCompletionStatus(p, &n, &k, &po, 2000));
    check("the right one", n == 6 && k == 77 && po == &x && same(b, "packet", 6), n);
    // Finished at once: a packet all the same, unless told not to.
    WriteFile(c, "now", 3, 0, &w);
    OK("a read at once", ReadFile(s, b, 64, &n, &x));
    IS("its bytes", n, 3);
    OK("and packet", GetQueuedCompletionStatus(p, &n, &k, &po, 0));
    // The low bit of the event: no packet.
    r.event = (H)((U64)r.event | 1);
    FAILS("a read with no packet", ReadFile(s, b, 64, 0, &r), PENDING);
    WriteFile(c, "q", 1, 0, &w);
    IS("event set", WaitForSingleObject((H)((U64)r.event & ~1ull), 2000), 0);
    FAILS("no packet", GetQueuedCompletionStatus(p, &n, &k, &po, 20), 258);
    OK("skip on success", SetFileCompletionNotificationModes(s, 3));
    WriteFile(c, "now", 3, 0, &w);
    OK("a read at once", ReadFile(s, b, 64, &n, &x));
    FAILS("no packet", GetQueuedCompletionStatus(p, &n, &k, &po, 20), 258);
    // A read of nothing waits for something, and leaves it there (libuv).
    FAILS("a read of nothing", ReadFile(s, b, 0, 0, &x), PENDING);
    WriteFile(c, "peek", 4, 0, &w);
    OK("ends when there's data", GetQueuedCompletionStatus(p, &n, &k, &po, 2000));
    IS("with none of it", n, 0);
    OK("which is still there", ReadFile(s, b, 64, &n, &x));
    IS("all", n, 4);
    // Two reads in order, one cancelled.
    FAILS("read 1", ReadFile(s, b, 64, 0, &x), PENDING);
    OV y = { 0 };
    FAILS("read 2", ReadFile(s, b2, 64, 0, &y), PENDING);
    OK("cancel 1", CancelIoEx(s, &x));
    FAILS("its packet", GetQueuedCompletionStatus(p, &n, &k, &po, 2000), 995);
    IS("is 1's", po, &x);
    WriteFile(c, "two", 3, 0, &w);
    OK("read 2's packet", GetQueuedCompletionStatus(p, &n, &k, &po, 2000));
    check("has the data", po == &y && n == 3 && same(b2, "two", 3), n);
    FAILS("nothing to cancel", CancelIoEx(s, 0), 1168);
    OK("CancelIo says so as success", CancelIo(s));
    // A write that doesn't fit waits; taken back, it takes back its data.
    static U8 fill[6000];
    FAILS("a write that waits", WriteFile(s, fill, 6000, 0, &x), PENDING);
    OK("read some", ReadFile(c, fill, 3000, &n, &w));
    OK("now it fits", GetQueuedCompletionStatus(p, &n, &k, &po, 2000));
    IS("all written", n, 6000);
    OK("read the rest", ReadFile(c, fill, 6000, &n, &w));
    IS("the rest", n, 3000);
    FAILS("a write that waits", WriteFile(s, fill, 6000, 0, &x), PENDING);
    OK("cancel it", CancelIoEx(s, &x));
    FAILS("cancelled", GetQueuedCompletionStatus(p, &n, &k, &po, 2000), 995);
    OK("peek", PeekNamedPipe(c, 0, 0, 0, &n, 0));
    IS("its data is gone", n, 0);
    // The other end goes.
    FAILS("read", ReadFile(s, b, 64, 0, &x), PENDING);
    CloseHandle(c);
    FAILS("broken", GetQueuedCompletionStatus(p, &n, &k, &po, 2000), 109);
    // An overlapped file read without an OVERLAPPED waits.
    CloseHandle(s);
    s = server('o', DUPLEX | OVERLAPPED, 0, 1, 4096), c = client('o', GR | GW, 0);
    JOB j = { s, b, 64, 0 };
    H t = CreateThread(0, 0, read_job, &j, 0, 0);
    Sleep(20);
    WriteFile(c, "sync", 4, &n, 0);
    IS("a waiting call", WaitForSingleObject(t, 2000), 0);
    check("gets it", j.ok && j.got == 4, j.got);
    CloseHandle(t), CloseHandle(s), CloseHandle(c), CloseHandle(p);
}

// -----| sockets |-----

IMP int WSAStartup(U32, void *);
IMP H WSASocketW(int, int, int, void *, U32, U32);
IMP int bind(H, void *, int);
IMP int listen(H, int);
IMP int getsockname(H, void *, int *);
IMP int getpeername(H, void *, int *);
IMP int setsockopt(H, int, int, const void *, int);
IMP int closesocket(H);
IMP int shutdown(H, int);
IMP int WSAIoctl(H, U32, void *, U32, void *, U32, U32 *, void *, void *);
IMP int WSASend(H, void *, U32, U32 *, U32, OV *, void *);
IMP int WSARecv(H, void *, U32, U32 *, U32 *, OV *, void *);
IMP int WSAGetOverlappedResult(H, OV *, U32 *, int, U32 *);
typedef struct { U32 len; U8 *at; } BUF;
typedef struct { W family; U8 port[2], ip[4], zero[8]; } ADDR;

static void *extension(H s, U32 a, W b, W c, U64 d) {
    struct { U32 a; W b, c; U64 d; } guid = { a, b, c, d };
    void *f = 0;
    U32 n;
    OK("extension function", WSAIoctl(s, 0xC8000006, &guid, 16, &f, 8, &n, 0, 0) == 0);
    return f;
}

static void sockets(void) {
    static U8 wsa[512], area[64], b[4][256], much[2][1 << 20];
    U32 n, f = 0;
    U64 k;
    int len = 16;
    OV o[4] = { 0 }, *po;
    ADDR at = { 2, { 0, 0 }, { 127, 0, 0, 1 } }, any = { 2 }, who;
    BUF v[2];
    IS("WSAStartup", WSAStartup(0x202, wsa), 0);
    H p = CreateIoCompletionPort(BAD, 0, 0, 0);
    H l = WSASocketW(2, 1, 6, 0, 0, 1), a = WSASocketW(2, 1, 6, 0, 0, 1), c = WSASocketW(2, 1, 6, 0, 0, 1);
    int (*accept_ex)(H, H, void *, U32, U32, U32, U32 *, OV *) = extension(l, 0xb5367df1, 0xcbac, 0x11cf, 0x92a1485f8000ca95);
    int (*connect_ex)(H, void *, int, void *, U32, U32 *, OV *) = extension(l, 0x25a207b9, 0xddf3, 0x4660, 0x3e06748ce576e98e);
    if (failed) return;
    IS("bind", bind(l, &at, 16), 0);
    IS("listen", listen(l, 5), 0);
    getsockname(l, &at, &len);
    CreateIoCompletionPort(l, p, 1, 0), CreateIoCompletionPort(a, p, 2, 0), CreateIoCompletionPort(c, p, 3, 0);
    FAILS("an accept that waits", accept_ex(l, a, area, 0, 32, 32, &n, &o[0]), PENDING);
    FAILS("nobody yet", GetQueuedCompletionStatus(p, &n, &k, &po, 20), 258);
    FAILS("ConnectEx unbound", connect_ex(c, &at, 16, 0, 0, &n, &o[1]), 10022);
    IS("bind", bind(c, &any, 16), 0);
    // It may finish at once; its packet comes either way.
    if (!connect_ex(c, &at, 16, "hi", 2, &n, &o[1])) IS("ConnectEx", GetLastError(), PENDING);
    int seen = 0;
    for (int i = 0; i < 2 && GetQueuedCompletionStatus(p, &n, &k, &po, 2000); i++) seen |= po == &o[0] ? 1 : po == &o[1] && n == 2 ? 2 : 0;
    IS("both ends told", seen, 3);
    IS("SO_UPDATE_ACCEPT_CONTEXT", setsockopt(a, 0xFFFF, 0x700B, &l, 8), 0);
    IS("getpeername", getpeername(a, &who, &len), 0);
    check("loopback", who.ip[0] == 127 && same(area + 36, (char *)&who.ip, 4), who.ip[0]);
    v[0] = (BUF){ 1, b[0] }, v[1] = (BUF){ 200, b[1] };
    IS("the first data", WSARecv(a, v, 2, &n, &f, &o[0], 0), 0);
    check("over two buffers", n == 2 && b[0][0] == 'h' && b[1][0] == 'i', n);
    OK("its packet", GetQueuedCompletionStatus(p, &n, &k, &po, 2000));
    IS("a receive of nothing", WSARecv(a, &(BUF){ 0, 0 }, 1, 0, &f, &o[0], 0), -1);
    IS("waits", GetLastError(), PENDING);
    IS("another", WSARecv(a, v, 2, 0, &f, &o[2], 0), -1);
    IS("waits", GetLastError(), PENDING);
    f = 77;
    v[0] = (BUF){ 3, (U8 *)"abc" };
    IS("send", WSASend(c, v, 1, &n, 0, &o[1], 0), 0);
    seen = 0;
    for (int i = 0; i < 3 && GetQueuedCompletionStatus(p, &n, &k, &po, 2000); i++) seen |= po == &o[0] && n == 0 ? 1 : po == &o[1] ? 2 : po == &o[2] && n == 3 ? 4 : 0;
    IS("each has its packet", seen, 7);
    IS("the flags aren't written once the call has returned", f, 77);
    // More than the connection holds waits for the reader.
    for (U32 i = 0; i < sizeof much[0]; i++) much[0][i] = i * 13;
    v[0] = (BUF){ sizeof much[0], much[0] };
    IS("a megabyte", WSASend(c, v, 1, &n, 0, &o[1], 0), -1);
    IS("waits", GetLastError(), PENDING);
    U32 got = 0, order = 1;
    while (got < sizeof much[0]) {
        v[0] = (BUF){ 100000, much[1] };
        f = 0;
        if (WSARecv(a, v, 1, &n, &f, &o[0], 0) && GetLastError() != PENDING) break;
        if (!WSAGetOverlappedResult(a, &o[0], &n, 1, &f) || !n) break;
        for (U32 i = 0; i < n; i++) order &= much[1][i] == (U8)((got + i) * 13);
        got += n;
    }
    check("all of it, in order", got == sizeof much[0] && order, got);
    OK("the send has ended", WSAGetOverlappedResult(c, &o[1], &n, 1, &f));
    IS("whole", n, sizeof much[0]);
    while (GetQueuedCompletionStatus(p, &n, &k, &po, 0)) {}
    v[0] = (BUF){ 8, b[0] }, f = 0;
    WSARecv(a, v, 1, 0, &f, &o[0], 0);
    OK("cancel", CancelIoEx(a, &o[0]));
    FAILS("cancelled", GetQueuedCompletionStatus(p, &n, &k, &po, 2000), 995);
    WSARecv(a, v, 1, 0, &f, &o[0], 0);
    shutdown(c, 1);
    OK("the end of the stream", GetQueuedCompletionStatus(p, &n, &k, &po, 2000));
    IS("is no bytes", n, 0);
    closesocket(a);
    // An accept ends with its socket; a refused connect says so.
    a = WSASocketW(2, 1, 6, 0, 0, 1);
    FAILS("an accept that waits", accept_ex(l, a, area, 0, 32, 32, &n, &o[0]), PENDING);
    closesocket(l);
    FAILS("its socket closed", GetQueuedCompletionStatus(p, &n, &k, &po, 2000), 995);
    closesocket(c), c = WSASocketW(2, 1, 6, 0, 0, 1);
    bind(c, &any, 16), CreateIoCompletionPort(c, p, 3, 0);
    FAILS("nobody listens", connect_ex(c, &at, 16, 0, 0, &n, &o[1]), PENDING);
    FAILS("refused", GetQueuedCompletionStatus(p, &n, &k, &po, 5000), 1225);
    FAILS("in Winsock's words", WSAGetOverlappedResult(c, &o[1], &n, 0, &f), 10061);
    closesocket(a), closesocket(c), CloseHandle(p);
}

// -----| files |-----

IMP U32 GetTempPathW(U32, W *);
IMP int LockFileEx(H, U32, U32, U32, U32, OV *);

static void files(void) {
    W path[300];
    U32 n = GetTempPathW(280, path);
    for (const char *s = "ipc1.tmp"; *s;) path[n++] = *s++;
    path[n] = 0;
    U8 b[16];
    U64 k;
    OV o = { 0 }, *po;
    H p = CreateIoCompletionPort(BAD, 0, 0, 0);
    H f = CreateFileW(path, GR | GW, 0, 0, 2, OVERLAPPED | 0x04000000, 0); // deleted when closed
    check("CreateFile", f != BAD, GetLastError());
    OK("bind a file", CreateIoCompletionPort(f, p, 9, 0) == p);
    OK("write", WriteFile(f, "file data", 9, &n, &o) || GetLastError() == PENDING);
    OK("its packet", GetQueuedCompletionStatus(p, &n, &k, &po, 2000));
    check("the right one", n == 9 && k == 9 && po == &o, n);
    o.off = 5;
    OK("read", ReadFile(f, b, 16, &n, &o) || GetLastError() == PENDING);
    OK("its packet", GetQueuedCompletionStatus(p, &n, &k, &po, 2000));
    check("from its offset", n == 4 && same(b, "data", 4), n);
    o.off = 9;
    FAILS("past the end", ReadFile(f, b, 16, &n, &o), 38);
    FAILS("an error at once has no packet", GetQueuedCompletionStatus(p, &n, &k, &po, 20), 258);
    OK("LockFileEx", LockFileEx(f, 2, 0, 1, 0, &o) || GetLastError() == PENDING);
    OK("has one", GetQueuedCompletionStatus(p, &n, &k, &po, 2000));
    CloseHandle(f), CloseHandle(p);
    // A file not bound can't be: no file, no port.
    p = CreateIoCompletionPort(BAD, 0, 0, 0);
    FAILS("no file, but a port", CreateIoCompletionPort(BAD, p, 1, 0), 87);
    CloseHandle(p);
}

// -----| condition variables |-----

IMP void InitializeCriticalSection(void *);
IMP void EnterCriticalSection(void *);
IMP void LeaveCriticalSection(void *);
IMP int SleepConditionVariableCS(void **, void *, U32);

// (libuv ends the program if a wait that runs out says anything else.)
static void variables(void) {
    U64 cs[5];
    void *cv = 0;
    InitializeCriticalSection(cs), EnterCriticalSection(cs);
    FAILS("a condition variable's timeout", SleepConditionVariableCS(&cv, cs, 10), 1460);
    LeaveCriticalSection(cs);
}

// -----| the console |-----

IMP int GetNumberOfConsoleInputEvents(H, U32 *);
IMP int GetConsoleMode(H, U32 *);

static void console(void) {
    U32 n;
    H h = GetStdHandle((U32)-11);
    if (GetConsoleMode(h, &n)) FAILS("output handles have no input events", GetNumberOfConsoleInputEvents(h, &n), 6);
}

// -----| two processes |-----

#define MESSAGES 10000

// The child: answers each message on pipe 'p' with it plus one, over a
// completion port, as Chromium's processes do.
static int child(U32 parent) {
    H s = CreateFileW(pipe_name(parent, 'p'), GR | GW, 0, 0, 3, OVERLAPPED, 0);
    if (s == BAD) return 1;
    U32 mode = 2, n, count = 0;
    U64 k, m[8];
    OV r = { 0 }, w = { 0 }, *po;
    if (!SetNamedPipeHandleState(s, &mode, 0, 0)) return 2;
    H p = CreateIoCompletionPort(s, 0, 5, 0);
    if (!p) return 3;
    for (;;) {
        if (!ReadFile(s, m, sizeof m, 0, &r) && GetLastError() != PENDING) return GetLastError() == 109 ? count != 2 * MESSAGES : 4;
        do {
            if (!GetQueuedCompletionStatus(p, &n, &k, &po, 10000)) return GetLastError() == 109 ? count != 2 * MESSAGES : 5;
        } while (po != &r);
        count++;
        if (n != 64) return 6;
        // The first ten thousand want an answer; the rest are only counted.
        if (count <= MESSAGES) {
            m[0]++;
            if (!WriteFile(s, m, sizeof m, 0, &w) && GetLastError() != PENDING) return 7;
        } else if (count == 2 * MESSAGES) {
            m[0] = count;
            if (!WriteFile(s, m, sizeof m, 0, &w) && GetLastError() != PENDING) return 8;
        }
    }
}

static void line(const char *a, U64 v, const char *b) {
    char l[200], *p = l;
    while (*a) *p++ = *a++;
    p = dec(p, v);
    while (*b) *p++ = *b++;
    *p = 0;
    out(l);
}

static void processes(void) {
    static W cmd[400];
    W exe[300];
    U32 si[26] = { 104 }, n;
    PI pi;
    H s = server('p', DUPLEX, MESSAGE, 1, 65536);
    GetModuleFileNameW(0, exe, 300);
    W *p = cmd;
    *p++ = '"';
    for (W *e = exe; *e;) *p++ = *e++;
    for (const char *a = "\" child "; *a;) *p++ = *a++;
    char b[24], *e = dec(b, GetCurrentProcessId());
    for (char *q = b; q < e;) *p++ = *q++;
    *p = 0;
    OK("CreateProcess", CreateProcessW(exe, cmd, 0, 0, 0, 0, 0, 0, si, &pi));
    if (failed) return;
    if (!ConnectNamedPipe(s, 0) && GetLastError() != 535) check("the child connects", 0, GetLastError());
    OK("child's pid", GetNamedPipeClientProcessId(s, &n));
    IS("is the child's", n, pi.pid);
    U64 m[8] = { 0 }, t = ms();
    U32 i;
    for (i = 0; i < MESSAGES; i++) {
        m[0] = i, m[7] = ~(U64)i;
        if (!WriteFile(s, m, 64, &n, 0) || !ReadFile(s, m, 64, &n, 0) || n != 64 || m[0] != i + 1 || m[7] != ~(U64)i) break;
    }
    IS("10,000 messages there and back", i, MESSAGES);
    line("round trips: 10,000 in ", ms() - t, " ms\n");
    t = ms();
    for (i = 0; i < MESSAGES; i++) if (!WriteFile(s, m, 64, &n, 0)) break;
    IS("10,000 one way", i, MESSAGES);
    OK("the last is answered", ReadFile(s, m, 64, &n, 0));
    IS("all came", m[0], 2 * MESSAGES);
    line("one way: 10,000 in ", ms() - t, " ms\n");
    CloseHandle(s);
    IS("the child ends", WaitForSingleObject(pi.process, 10000), 0);
    GetExitCodeProcess(pi.process, &n);
    IS("well", n, 0);
    // A child ended while it waits lets go of its pipe.
    s = server('p', DUPLEX, MESSAGE, 1, 65536);
    OK("CreateProcess", CreateProcessW(exe, cmd, 0, 0, 0, 0, 0, 0, si, &pi));
    if (!ConnectNamedPipe(s, 0) && GetLastError() != 535) check("the child connects", 0, GetLastError());
    IMP int TerminateProcess(H, U32);
    OK("end it", TerminateProcess(pi.process, 9));
    FAILS("its pipe breaks", ReadFile(s, m, 64, &n, 0), 109);
    CloseHandle(s);
}

void start(void) {
    W *c = GetCommandLineW();
    U32 pid = 0;
    for (; *c; c++) {
        if (c[0] == ' ' && c[1] == 'c' && c[2] == 'h' && c[3] == 'i') {
            for (c += 7; *c >= '0' && *c <= '9'; c++) pid = pid * 10 + (*c - '0');
            ExitProcess(child(pid));
        }
    }
    out("anonymous pipes\n"), anonymous();
    out("completion ports\n"), ports();
    out("named pipes\n"), named();
    out("overlapped\n"), overlapped();
    out("sockets\n"), sockets();
    out("files\n"), files();
    console(), variables();
    out("two processes\n"), processes();
    if (failed) line("", failed, " checks failed\n");
    else out("all as on Windows\n");
    ExitProcess(failed ? 1 : 0);
}
