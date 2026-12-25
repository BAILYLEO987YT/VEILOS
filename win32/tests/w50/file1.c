// Files as Windows keeps them for a program that shares its profile with its
// own other processes (BROWSER_DESIGN.md, B5): share modes, locks on parts of
// a file, ReplaceFile and watching a folder.
// file1: every check, in a folder of its own in the temporary one. No C
// runtime and no SDK, so it builds anywhere with clang (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef unsigned short W;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)
typedef struct { U64 status, bytes; U32 off, offhi; H event; } OV;
typedef struct { H process, thread; U32 pid, tid; } PI;

IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP int ReadFile(H, void *, U32, U32 *, void *);
IMP H CreateFileW(const W *, U32, U32, void *, U32, U32, H);
IMP H ReOpenFile(H, U32, U32, U32);
IMP int DeleteFileW(const W *);
IMP int CreateDirectoryW(const W *, void *);
IMP int RemoveDirectoryW(const W *);
IMP int MoveFileExW(const W *, const W *, U32);
IMP int ReplaceFileW(const W *, const W *, const W *, U32, void *, void *);
IMP U32 GetTempPathW(U32, W *);
IMP int SetCurrentDirectoryW(const W *);
IMP U32 GetFileAttributesW(const W *);
IMP U32 SetFilePointer(H, int, int *, U32);
IMP int SetEndOfFile(H);
IMP int LockFile(H, U32, U32, U32, U32);
IMP int UnlockFile(H, U32, U32, U32, U32);
IMP int LockFileEx(H, U32, U32, U32, U32, OV *);
IMP int UnlockFileEx(H, U32, U32, U32, OV *);
IMP int ReadDirectoryChangesW(H, void *, U32, int, U32, U32 *, OV *, void *);
IMP H FindFirstChangeNotificationW(const W *, int, U32);
IMP int FindNextChangeNotification(H);
IMP int FindCloseChangeNotification(H);
IMP int DuplicateHandle(H, H, H, H *, U32, int, U32);
IMP H GetCurrentProcess(void);
IMP int CloseHandle(H);
IMP H CreateIoCompletionPort(H, H, U64, U32);
IMP int GetQueuedCompletionStatus(H, U32 *, U64 *, OV **, U32);
IMP int GetOverlappedResult(H, OV *, U32 *, int);
IMP int CancelIoEx(H, OV *);
IMP H CreateEventW(void *, int, int, const W *);
IMP H CreateThread(void *, U64, U32 (*)(void *), void *, U32, U32 *);
IMP U32 WaitForSingleObject(H, U32);
IMP int GetExitCodeProcess(H, U32 *);
IMP int TerminateProcess(H, U32);
IMP int CreateProcessW(const W *, W *, void *, void *, int, U32, void *, const W *, void *, PI *);
IMP U32 GetModuleFileNameW(H, W *, U32);
IMP W *GetCommandLineW(void);
IMP void Sleep(U32);
IMP U32 GetLastError(void);
IMP void SetLastError(U32);
IMP void ExitProcess(U32);

#define BAD ((H)-1ll)
#define GR 0x80000000u
#define GW 0x40000000u
#define DEL 0x10000u
#define SHARING 32
#define LOCKED 33
#define PENDING 997
#define ABORTED 995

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

static H open(const W *name, U32 access, U32 share, U32 how, U32 flags) {
    H h = CreateFileW(name, access, share, 0, how, flags, 0);
    return h == BAD ? 0 : h;
}
// A file with these bytes in it.
static void put(const W *name, const char *text) {
    U32 n = 0, w;
    while (text[n]) n++;
    H h = open(name, GW, 7, 2, 0);
    WriteFile(h, text, n, &w, 0);
    CloseHandle(h);
}
// Its first byte, or 0.
static char first(const W *name) {
    char c = 0;
    U32 n;
    H h = open(name, GR, 7, 3, 0);
    if (h) ReadFile(h, &c, 1, &n, 0), CloseHandle(h);
    return c;
}
static int gone(const W *name) { return GetFileAttributesW(name) == 0xFFFFFFFFu; }

// -----| share modes |-----

static void sharing(void) {
    H a, b;
    put(L"f1d\\a", "hello");
    // What the first lets others do, and what the second does.
    static const struct { U32 access, share, access2, share2, ok; } T[] = {
        {GR, 0, GR, 7, 0}, {GR, 1, GR, 7, 1}, {GR, 1, GR, 0, 0}, {GR, 1, GW, 7, 0}, {GR, 3, GW, 7, 1}, {GR, 3, GW, 2, 0},
        {GW, 1, GR, 1, 0}, {GW, 1, GR, 3, 1}, {GW, 7, GW, 7, 1}, {GR, 3, DEL, 7, 0}, {GR, 7, DEL, 7, 1}, {DEL, 7, GR, 3, 0},
        {GR, 0, 0, 0, 1}, {0, 0, GR | GW, 0, 1}, {GR, 0, 0x80, 0, 1}, {GR, 1, 4, 7, 0},
    };
    for (U32 i = 0; i < sizeof T / sizeof *T; i++) {
        char what[] = "sharing, case A";
        what[14] += i;
        a = open(L"f1d\\a", T[i].access, T[i].share, 3, 0);
        check(what, a != 0, GetLastError());
        SetLastError(0);
        b = open(L"f1d\\a", T[i].access2, T[i].share2, 3, 0);
        U32 e = GetLastError();
        check(what, T[i].ok ? b != 0 : !b && e == SHARING, e);
        CloseHandle(a);
        if (b) CloseHandle(b);
    }
    // A refusal leaves the file as it was.
    a = open(L"f1d\\a", GR, 1, 3, 0);
    FAILS("emptying a file kept from writers", open(L"f1d\\a", GW, 7, 2, 0), SHARING);
    IS("and it's all there", first(L"f1d\\a"), 'h');
    FAILS("deleting it", DeleteFileW(L"f1d\\a"), SHARING);
    FAILS("moving it", MoveFileExW(L"f1d\\a", L"f1d\\b", 0), SHARING);
    // Duplicates are one open file: it stays taken until the last closes.
    OK("duplicate", DuplicateHandle(GetCurrentProcess(), a, GetCurrentProcess(), &b, 0, 0, 2));
    CloseHandle(a);
    FAILS("one of two handles closed", open(L"f1d\\a", GW, 7, 3, 0), SHARING);
    CloseHandle(b);
    OK("both closed", a = open(L"f1d\\a", GW, 7, 3, 0));
    CloseHandle(a);
    a = open(L"f1d\\a", GR, 7, 3, 0);
    OK("moving a file that's open for that", MoveFileExW(L"f1d\\a", L"f1d\\b", 0));
    OK("and back", MoveFileExW(L"f1d\\b", L"f1d\\a", 0));
    H again = ReOpenFile(a, GW, 7, 0);
    OK("ReOpenFile", again != BAD);
    CloseHandle(again);
    FAILS("ReOpenFile that isn't shared", (again = ReOpenFile(a, GR, 0, 0)) != BAD, SHARING);
    OK("deleting it while open", DeleteFileW(L"f1d\\a"));
    OK("its name is gone", gone(L"f1d\\a"));
    char c = 0;
    U32 n;
    OK("it still reads", ReadFile(a, &c, 1, &n, 0) && c == 'h');
    CloseHandle(a);
    // Deleted by closing.
    a = open(L"f1d\\a", GW | DEL, 7, 1, 0x04000000);
    FAILS("one that goes on closing, from who won't have it", open(L"f1d\\a", GR, 3, 3, 0), SHARING);
    CloseHandle(a);
    OK("it went", gone(L"f1d\\a"));
}

// Only one of several threads makes a file that mustn't exist.
static volatile int go;
static U32 maker(void *p) {
    while (!go) {}
    H h = open(L"f1d\\one", GW, 7, 1, 0);
    if (h) __atomic_add_fetch((int *)p, 1, __ATOMIC_SEQ_CST), CloseHandle(h);
    return 0;
}
static void one_maker(void) {
    for (int round = 0; round < 20; round++) {
        H t[4];
        int made = 0;
        go = 0;
        for (int i = 0; i < 4; i++) t[i] = CreateThread(0, 0, maker, &made, 0, 0);
        go = 1;
        for (int i = 0; i < 4; i++) WaitForSingleObject(t[i], 0xFFFFFFFF), CloseHandle(t[i]);
        IS("one thread made it", made, 1);
        OK("delete it", DeleteFileW(L"f1d\\one"));
    }
}

// -----| locks |-----

static int lock(H h, U32 from, U32 n, U32 flags) {
    OV o = {.off = from};
    return LockFileEx(h, flags, 0, n, 0, &o);
}
static int unlock(H h, U32 from, U32 n) {
    OV o = {.off = from};
    return UnlockFileEx(h, 0, n, 0, &o);
}
static int rw(H h, U32 at, U32 n, int writing) {
    char b[64] = "................................";
    U32 done;
    OV o = {.off = at};
    return writing ? WriteFile(h, b, n, &done, &o) : ReadFile(h, b, n, &done, &o);
}
static U32 waits(void *p) { return lock(p, 0, 10, 2); }

static void locks(void) {
    put(L"f1d\\l", "0123456789012345678901234567890123456789");
    H a = open(L"f1d\\l", GR | GW, 7, 3, 0), b = open(L"f1d\\l", GR | GW, 7, 3, 0);
    OK("LockFile", LockFile(a, 0, 0, 10, 0));
    FAILS("the same again", LockFile(a, 0, 0, 10, 0), LOCKED);
    FAILS("over it, elsewhere", LockFile(b, 9, 0, 1, 0), LOCKED);
    OK("beside it", LockFile(b, 10, 0, 10, 0));
    OK("read under one's own", rw(a, 0, 10, 0));
    OK("write under one's own", rw(a, 0, 10, 1));
    FAILS("read under another's", rw(b, 5, 10, 0), LOCKED);
    FAILS("write under another's", rw(b, 0, 1, 1), LOCKED);
    OK("read past them", rw(b, 20, 10, 0));
    FAILS("unlock part of it", UnlockFile(a, 0, 0, 5, 0), 158);
    FAILS("unlock another's", UnlockFile(b, 0, 0, 10, 0), 158);
    OK("unlock", UnlockFile(a, 0, 0, 10, 0));
    OK("then it reads", rw(b, 0, 10, 0));
    CloseHandle(b);
    OK("closing let go", LockFile(a, 0, 0, 40, 0) && UnlockFile(a, 0, 0, 40, 0));
    b = open(L"f1d\\l", GR | GW, 7, 3, 0);
    // Shared.
    OK("shared", lock(a, 0, 10, 1));
    OK("shared twice", lock(b, 5, 10, 1));
    FAILS("exclusive over shared", lock(b, 0, 5, 3), LOCKED);
    OK("read under shared", rw(b, 0, 10, 0));
    FAILS("write under shared", rw(b, 0, 5, 1), LOCKED);
    FAILS("write under one's own shared", rw(a, 0, 5, 1), LOCKED);
    OK("unlock both", unlock(a, 0, 10) && unlock(b, 5, 10));
    // Past the end, where SQLite and others keep theirs.
    OK("past the end", LockFile(a, 0x40000000, 0, 510, 0));
    FAILS("past the end, elsewhere", LockFile(b, 0x40000001, 0, 1, 0), LOCKED);
    OK("reads don't mind", rw(b, 0, 10, 0));
    OK("unlock it", UnlockFile(a, 0x40000000, 0, 510, 0));
    // Waiting for one, in a thread.
    U32 code = 0;
    OK("held", lock(a, 0, 10, 2));
    H t = CreateThread(0, 0, waits, b, 0, 0);
    IS("it waits", WaitForSingleObject(t, 100), 258);
    OK("let go", unlock(a, 0, 10));
    IS("it has it", WaitForSingleObject(t, 5000), 0);
    CloseHandle(t);
    FAILS("so this one can't", lock(a, 0, 10, 3), LOCKED);
    OK("done with it", unlock(b, 0, 10));
    CloseHandle(b);
    // Overlapped, with an event, cancelled, and by closing.
    b = open(L"f1d\\l", GR | GW, 7, 3, 0x40000000);
    OV o = {.off = 0, .event = CreateEventW(0, 1, 0, 0)};
    U32 n;
    OK("held again", lock(a, 0, 10, 2));
    FAILS("overlapped waits", LockFileEx(b, 2, 0, 10, 0, &o), PENDING);
    IS("its event isn't set", WaitForSingleObject(o.event, 50), 258);
    OK("let go again", unlock(a, 0, 10));
    OK("and it ends", GetOverlappedResult(b, &o, &n, 1));
    IS("its event is set", WaitForSingleObject(o.event, 0), 0);
    OK("unlock that", unlock(b, 0, 10));
    OK("held once more", lock(a, 0, 10, 2));
    FAILS("waits once more", LockFileEx(b, 2, 0, 10, 0, &o), PENDING);
    OK("cancel", CancelIoEx(b, &o));
    FAILS("cancelled", GetOverlappedResult(b, &o, &n, 1), ABORTED);
    FAILS("waits a last time", LockFileEx(b, 2, 0, 10, 0, &o), PENDING);
    CloseHandle(a);
    OK("the holder closed", GetOverlappedResult(b, &o, &n, 1));
    CloseHandle(b);
    (void)code;
}

// Another process: takes a lock and dies with it, or is kept out.
static W self[300];
static PI run(W what) {
    static W cmd[] = L"x child ?";
    static U64 si[13] = {104};
    PI pi = {0};
    cmd[8] = what;
    GetModuleFileNameW(0, self, 300);
    OK("a second process", CreateProcessW(self, cmd, 0, 0, 0, 0, 0, 0, si, &pi));
    return pi;
}
static U32 child(W what) {
    H h = open(L"f1d\\p", GR | GW, 7, 3, 0);
    if (what == 'l') {
        LockFile(h, 0, 0, 4, 0);
        put(L"f1d\\locked", "x");
        Sleep(60000);
    }
    if (what == 's') {
        U32 e = LockFile(h, 0, 0, 4, 0) ? 0 : GetLastError();
        return e + (open(L"f1d\\q", GR, 7, 3, 0) ? 0 : GetLastError()) * 100;
    }
    return 1;
}
static void processes(void) {
    U32 code = 0;
    put(L"f1d\\p", "data"), put(L"f1d\\q", "data");
    H p = open(L"f1d\\p", GR | GW, 7, 3, 0), q = open(L"f1d\\q", GR, 0, 3, 0);
    OK("lock for all to see", LockFile(p, 0, 0, 4, 0));
    PI c = run('s');
    WaitForSingleObject(c.process, 20000), GetExitCodeProcess(c.process, &code);
    IS("the other process was kept out of both", code, LOCKED + SHARING * 100);
    CloseHandle(c.process), CloseHandle(c.thread), CloseHandle(q);
    UnlockFile(p, 0, 0, 4, 0);
    c = run('l');
    for (int i = 0; i < 1000 && gone(L"f1d\\locked"); i++) Sleep(10);
    FAILS("the other process has it", LockFile(p, 0, 0, 4, 0), LOCKED);
    TerminateProcess(c.process, 7), WaitForSingleObject(c.process, 20000);
    OK("it goes with the process", lock(p, 0, 4, 2));
    CloseHandle(p), CloseHandle(c.process), CloseHandle(c.thread);
    DeleteFileW(L"f1d\\p"), DeleteFileW(L"f1d\\q"), DeleteFileW(L"f1d\\locked");
}

// -----| ReplaceFile |-----

static void replace(void) {
    put(L"f1d\\old", "old"), put(L"f1d\\new", "new");
    OK("ReplaceFile", ReplaceFileW(L"f1d\\old", L"f1d\\new", 0, 0, 0, 0));
    IS("the new one's there", first(L"f1d\\old"), 'n');
    OK("under one name", gone(L"f1d\\new"));
    put(L"f1d\\new", "2");
    OK("with a backup", ReplaceFileW(L"f1d\\old", L"f1d\\new", L"f1d\\bak", 0, 0, 0));
    IS("replaced", first(L"f1d\\old"), '2');
    IS("backed up", first(L"f1d\\bak"), 'n');
    put(L"f1d\\new", "3");
    H h = open(L"f1d\\old", GR, 7, 3, 0);
    OK("while it's read", ReplaceFileW(L"f1d\\old", L"f1d\\new", 0, 0, 0, 0));
    char c = 0;
    U32 n;
    OK("who reads it goes on", ReadFile(h, &c, 1, &n, 0) && c == '2');
    IS("others get the new one", first(L"f1d\\old"), '3');
    CloseHandle(h);
    put(L"f1d\\new", "4");
    h = open(L"f1d\\old", GR, 1, 3, 0);
    FAILS("not when it isn't shared", ReplaceFileW(L"f1d\\old", L"f1d\\new", 0, 0, 0, 0), SHARING);
    CloseHandle(h);
    IS("which leaves the old", first(L"f1d\\old"), '3');
    IS("and the new", first(L"f1d\\new"), '4');
    FAILS("nothing to replace", ReplaceFileW(L"f1d\\none", L"f1d\\new", 0, 0, 0, 0), 2);
    DeleteFileW(L"f1d\\old"), DeleteFileW(L"f1d\\new"), DeleteFileW(L"f1d\\bak");
}

// -----| watching |-----

// The next change is this one. Leaves `at` at the one after it, or 0.
static U8 *is(const char *what, U8 *at, U32 action, const W *name) {
    U32 n = 0;
    if (!at) return check(what, 0, 9999), (U8 *)0;
    U32 *h = (U32 *)at;
    const W *got = (const W *)(at + 12);
    while (name[n]) n++;
    int same = h[1] == action && h[2] == n * 2;
    for (U32 i = 0; same && i < n; i++) same = got[i] == name[i];
    check(what, same, h[1]);
    return h[0] ? at + h[0] : 0;
}
static U32 buf[256];
static U32 later(void *p) { return Sleep(100), put(p, "x"), 0; }

static void watching(void) {
    U32 n;
    U64 key;
    OV *who;
    CreateDirectoryW(L"f1d\\w", 0), CreateDirectoryW(L"f1d\\w\\sub", 0);
    H d = open(L"f1d\\w", 1, 7, 3, 0x42000000), port = CreateIoCompletionPort(d, 0, 5, 1);
    OV o = {0};
    OK("ReadDirectoryChanges", ReadDirectoryChangesW(d, buf, sizeof buf, 1, 3, 0, &o, 0));
    FAILS("nothing yet", GetQueuedCompletionStatus(port, &n, &key, &who, 50), 258);
    put(L"f1d\\w\\a", "1");
    OK("a file was made", GetQueuedCompletionStatus(port, &n, &key, &who, 5000) && who == &o && key == 5 && n);
    is("made", (U8 *)buf, 1, L"a");
    // What happens between two calls isn't missed.
    MoveFileExW(L"f1d\\w\\a", L"f1d\\w\\b", 0);
    MoveFileExW(L"f1d\\w\\b", L"f1d\\w\\sub\\c", 0);
    DeleteFileW(L"f1d\\w\\sub\\c");
    CreateDirectoryW(L"f1d\\w\\new", 0), RemoveDirectoryW(L"f1d\\w\\new");
    OK("again", ReadDirectoryChangesW(d, buf, sizeof buf, 1, 3, 0, &o, 0));
    OK("they were kept", GetQueuedCompletionStatus(port, &n, &key, &who, 5000));
    U8 *at = is("old name", (U8 *)buf, 4, L"a");
    at = is("new name", at, 5, L"b");
    at = is("left the folder", at, 2, L"b");
    at = is("came to the other", at, 1, L"sub\\c");
    at = is("deleted", at, 2, L"sub\\c");
    at = is("folder made", at, 1, L"new");
    at = is("folder removed", at, 2, L"new");
    OK("no more", !at);
    // Cancelled, and by closing.
    OK("once more", ReadDirectoryChangesW(d, buf, sizeof buf, 1, 3, 0, &o, 0));
    OK("cancel", CancelIoEx(d, &o));
    FAILS("cancelled", GetQueuedCompletionStatus(port, &n, &key, &who, 5000), ABORTED);
    // Too much for the buffer: nothing in it, look for yourself.
    for (int i = 0; i < 40; i++) {
        W long_name[] = L"f1d\\w\\a-rather-long-name-for-a-file-00";
        long_name[36] += i / 10, long_name[37] += i % 10;
        put(long_name, "x"), DeleteFileW(long_name);
    }
    OK("with too much", ReadDirectoryChangesW(d, buf, sizeof buf, 1, 3, 0, &o, 0));
    OK("too much", GetQueuedCompletionStatus(port, &n, &key, &who, 5000));
    IS("so nothing", n, 0);
    CloseHandle(d), CloseHandle(port);
    // Writing, one folder deep, waiting in the call.
    d = open(L"f1d\\w", 1, 7, 3, 0x02000000);
    H t = CreateThread(0, 0, later, L"f1d\\w\\sync", 0, 0);
    OK("waiting in the call", ReadDirectoryChangesW(d, buf, sizeof buf, 0, 0x11, &n, 0, 0) && n);
    is("what came", (U8 *)buf, 1, L"sync");
    WaitForSingleObject(t, 5000), CloseHandle(t);
    ReadDirectoryChangesW(d, buf, sizeof buf, 0, 0x11, &n, 0, 0);
    is("then it was written", (U8 *)buf, 3, L"sync");
    CloseHandle(d);
    // FindFirstChangeNotification.
    H f = FindFirstChangeNotificationW(L"f1d\\w", 0, 1);
    OK("FindFirstChangeNotification", f != BAD);
    IS("nothing has changed", WaitForSingleObject(f, 50), 258);
    put(L"f1d\\w\\sub\\deep", "x"), DeleteFileW(L"f1d\\w\\sub\\deep");
    IS("not in a folder below", WaitForSingleObject(f, 50), 258);
    DeleteFileW(L"f1d\\w\\sync");
    IS("a change", WaitForSingleObject(f, 5000), 0);
    OK("the next", FindNextChangeNotification(f));
    IS("not yet", WaitForSingleObject(f, 50), 258);
    put(L"f1d\\w\\z", "x");
    IS("another change", WaitForSingleObject(f, 5000), 0);
    OK("close", FindCloseChangeNotification(f));
    OK("tidy", DeleteFileW(L"f1d\\w\\z") && RemoveDirectoryW(L"f1d\\w\\sub") && RemoveDirectoryW(L"f1d\\w"));
}

void start(void) {
    W temp[300];
    OK("the temporary folder", GetTempPathW(300, temp) && SetCurrentDirectoryW(temp));
    for (W *c = GetCommandLineW(); *c; c++)
        if (c[0] == 'c' && c[1] == 'h' && c[2] == 'i' && c[3] == 'l' && c[4] == 'd' && c[5] == ' ') ExitProcess(child(c[6]));
    OK("a folder", CreateDirectoryW(L"f1d", 0));
    out("sharing\n"), sharing(), one_maker();
    out("locks\n"), locks(), DeleteFileW(L"f1d\\l");
    out("processes\n"), processes();
    out("replacing\n"), replace();
    out("watching\n"), watching();
    OK("nothing left behind", RemoveDirectoryW(L"f1d"));
    out(failed ? "FAILED\n" : "file1: all passed\n");
    ExitProcess(failed != 0);
}
