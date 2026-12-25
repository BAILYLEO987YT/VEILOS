// IFileOperation, which browsers give a finished download its name with
// (BROWSER_DESIGN.md, B5). op1: moves, copies, renames, deletes and makes
// files and folders, with a sink that says what it was told, and the things
// that must be refused. No C runtime and no SDK (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef unsigned short W;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)
typedef struct { U32 a; W b, c; U8 d[8]; } GUID;

IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP int ReadFile(H, void *, U32, U32 *, void *);
IMP H CreateFileW(const W *, U32, U32, void *, U32, U32, H);
IMP int CloseHandle(H);
IMP int CreateDirectoryW(const W *, void *);
IMP U32 GetFileAttributesW(const W *);
IMP U32 GetTempPathW(U32, W *);
IMP void ExitProcess(U32);
IMP int CoInitializeEx(void *, U32);
IMP int CoCreateInstance(const GUID *, void *, U32, const GUID *, void **);
IMP void CoTaskMemFree(void *);
IMP int SHCreateItemFromParsingName(const W *, void *, const GUID *, void **);

static int failed;
int _fltused;
void *memset(void *d, int c, U64 n) { U8 *p = d; while (n--) *p++ = c; return d; }

static void out(const char *s) {
    U32 n = 0, w;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &w, 0);
}
static void hex(U64 v) {
    char b[17]; int i = 16; b[16] = 0;
    do { b[--i] = "0123456789abcdef"[v & 15]; v >>= 4; } while (v);
    out(b + i);
}
static void check(const char *what, int ok, U64 got) {
    if (ok) return;
    failed++;
    out("FAIL "); out(what); out(" (got 0x"); hex(got); out(")\n");
}
#define OK(what, call) do { int r_ = (call); check(what, r_ == 0, (U32)r_); } while (0)
#define IS(what, call, want) do { U32 r_ = (U32)(call); check(what, r_ == (U32)(want), r_); } while (0)
#define M(o, n, ...) ((int (*)(void *, ##__VA_ARGS__))(*(void ***)(o))[n])
#define RELEASE(o) M(o, 2)(o)

static const GUID FILE_OPERATION = {0x3AD05575, 0x8857, 0x4850, {0x92, 0x77, 0x11, 0xB8, 0x5B, 0xDB, 0x8E, 0x09}};
static const GUID IFILE_OPERATION = {0x947AAB5F, 0x0A5C, 0x4C13, {0xB4, 0xD6, 0x4B, 0xF7, 0x83, 0x6F, 0xC9, 0xF8}};
static const GUID ISHELL_ITEM = {0x43826D1E, 0xE718, 0x42EE, {0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE}};
#define PATH 0x80058000u

static W dir[300];
static W *in(const W *name) {
    static W b[8][300]; static int k;
    W *p = b[k++ & 7], *q = p;
    for (W *d = dir; *d; ) *q++ = *d++;
    if (*name) *q++ = '\\';
    while ((*q++ = *name++)) {}
    return p;
}
static void make(const W *name, char c) {
    U32 n; H h = CreateFileW(in(name), 0x40000000, 0, 0, 2, 0x80, 0);
    WriteFile(h, &c, 1, &n, 0);
    CloseHandle(h);
}
/// The file's one letter; 0: it isn't there; 1: a folder.
static int holds(const W *name) {
    U32 a = GetFileAttributesW(in(name)), n; char c = 2;
    if (a == ~0u) return 0;
    if (a & 0x10) return 1;
    H h = CreateFileW(in(name), 0x80000000, 7, 0, 3, 0, 0);
    ReadFile(h, &c, 1, &n, 0);
    CloseHandle(h);
    return c;
}
static void *item(const W *name) {
    void *i = 0;
    OK("an item", SHCreateItemFromParsingName(in(name), 0, &ISHELL_ITEM, &i));
    return i;
}

// -----| the sink |-----

static int starts, ends, before, after, refs = 1;
static int refuse;
static U32 went, finished;
static W made[300], named[100];
static int s_query(void *t, const GUID *g, void **o) { (void)g; refs++; *o = t; return 0; }
static U32 s_ref(void *t) { (void)t; return ++refs; }
static U32 s_release(void *t) { (void)t; return --refs; }
static int s_start(void *t) { (void)t; starts++; return 0; }
static int s_finish(void *t, U32 hr) { (void)t; ends++; finished = hr; return 0; }
static int told(const W *name, U32 hr, void *new) {
    int i = 0;
    after++; went = hr; made[0] = named[0] = 0;
    for (; name && name[i]; i++) named[i] = name[i];
    named[i] = 0;
    if (new) {
        W *p = 0;
        M(new, 5, U32, W **)(new, PATH, &p);
        for (i = 0; p[i]; i++) made[i] = p[i];
        made[i] = 0;
        CoTaskMemFree(p);
    }
    return 0;
}
static int pre(void) { before++; return refuse ? (int)0x80004004 : 0; }
static int s_pre_rename(void *t, U32 f, void *i, const W *n) { (void)t, (void)f, (void)i, (void)n; return pre(); }
static int s_renamed(void *t, U32 f, void *i, const W *n, U32 hr, void *new) { (void)t, (void)f, (void)i; return told(n, hr, new); }
static int s_pre_move(void *t, U32 f, void *i, void *d, const W *n) { (void)t, (void)f, (void)i, (void)d, (void)n; return pre(); }
static int s_moved(void *t, U32 f, void *i, void *d, const W *n, U32 hr, void *new) { (void)t, (void)f, (void)i, (void)d; return told(n, hr, new); }
static int s_pre_delete(void *t, U32 f, void *i) { (void)t, (void)f, (void)i; return pre(); }
static int s_deleted(void *t, U32 f, void *i, U32 hr, void *new) { (void)t, (void)f, (void)i; return told(0, hr, new); }
static int s_pre_new(void *t, U32 f, void *d, const W *n) { (void)t, (void)f, (void)d, (void)n; return pre(); }
static int s_new(void *t, U32 f, void *d, const W *n, const W *m, U32 a, U32 hr, void *new) { (void)t, (void)f, (void)d, (void)m, (void)a; return told(n, hr, new); }
static int s_progress(void *t, U32 a, U32 b) { (void)t, (void)a, (void)b; return 0; }
static int s_timer(void *t) { (void)t; return 0; }
static void *sink_v[] = {s_query, s_ref, s_release, s_start, s_finish, s_pre_rename, s_renamed, s_pre_move, s_moved, s_pre_move, s_moved,
                         s_pre_delete, s_deleted, s_pre_new, s_new, s_progress, s_timer, s_timer, s_timer};
static void *sink[] = {sink_v};

static int same(const W *a, const W *b) { while (*a && *a == *b) a++, b++; return *a == *b; }

// A browser's flags: FOF_NO_UI, FOF_NOCOPYSECURITYATTRIBS, FOFX_EARLYFAILURE.
#define QUIET (0x614 | 0x800 | 0x100000)

static void *op(U32 flags) {
    void *o = 0;
    OK("CoCreateInstance", CoCreateInstance(&FILE_OPERATION, 0, 1, &IFILE_OPERATION, &o));
    if (!o) ExitProcess(2);
    OK("SetOperationFlags", M(o, 5, U32)(o, flags));
    before = after = 0; went = 0xAAAA;
    return o;
}
static int aborted(void *o) { int a = 9; OK("GetAnyOperationsAborted", M(o, 22, int *)(o, &a)); return a; }
#define MOVE(o, i, d, n) M(o, 14, void *, void *, const W *, void *)(o, i, d, n, sink)
#define COPY(o, i, d, n) M(o, 16, void *, void *, const W *, void *)(o, i, d, n, sink)
#define RENAME(o, i, n) M(o, 12, void *, const W *, void *)(o, i, n, sink)
#define DELETE(o, i) M(o, 18, void *, void *)(o, i, sink)
#define GO(o) M(o, 21)(o)

void start(void) {
    U32 n = GetTempPathW(280, dir);
    if (dir[n - 1] != '\\') dir[n++] = '\\';
    for (const W *s = L"op1"; (dir[n++] = *s++); ) {}
    CreateDirectoryW(dir, 0);
    CreateDirectoryW(in(L"to"), 0);
    OK("CoInitializeEx", CoInitializeEx(0, 2));
    make(L"part", 'a');

    // What a browser does with a download.
    void *o = op(QUIET), *to = item(L"to"), *i = item(L"part");
    OK("MoveItem", MOVE(o, i, to, L"done.bin"));
    check("nothing yet", holds(L"part") == 'a' && !before, before);
    OK("PerformOperations", GO(o));
    check("it moved", holds(L"to\\done.bin") == 'a' && !holds(L"part"), 0);
    check("the sink was told", before == 1 && after == 1 && went == 0, went);
    check("its new name", same(named, L"done.bin"), 0);
    check("the new item", same(made, in(L"to\\done.bin")), 0);
    IS("not aborted", aborted(o), 0);
    IS("the list is used up", GO(o), 0x8000FFFF);
    RELEASE(o);
    // Over one that's there.
    make(L"part", 'b');
    o = op(QUIET);
    OK("MoveItem over it", MOVE(o, i, to, L"done.bin"));
    OK("PerformOperations", GO(o));
    check("replaced", holds(L"to\\done.bin") == 'b' && !holds(L"part"), holds(L"to\\done.bin"));
    // From something that's gone.
    OK("MoveItem of nothing", MOVE(o, i, to, L"x"));
    IS("fails", GO(o), 0x80070002);
    IS("and the sink knows", went, 0x80070002);
    IS("aborted", aborted(o), 1);
    RELEASE(o);
    // Beside it, and stopped by the sink.
    make(L"part", 'c');
    o = op(QUIET | 8);
    OK("MoveItem beside it", MOVE(o, i, to, L"done.bin"));
    OK("PerformOperations", GO(o));
    check("both are there", holds(L"to\\done.bin") == 'b' && holds(L"to\\done (2).bin") == 'c', 0);
    make(L"part", 'd');
    refuse = 1;
    OK("MoveItem", MOVE(o, i, to, L"no"));
    IS("the sink stops it", GO(o), 0x80004004);
    check("it stayed", holds(L"part") == 'd' && !holds(L"to\\no"), 0);
    refuse = 0;
    RELEASE(o);
    out("moving: done\n");

    // Several, with a sink for all of them.
    o = op(QUIET);
    U32 cookie = 0;
    OK("Advise", M(o, 3, void *, U32 *)(o, sink, &cookie));
    OK("RenameItem", M(o, 12, void *, const W *, void *)(o, i, L"Part", 0));
    OK("NewItem", M(o, 20, void *, U32, const W *, const W *, void *)(o, to, 0x10, L"sub", 0, 0));
    OK("PerformOperations", GO(o));
    check("told once of each", starts == 1 && ends == 1 && finished == 0 && before == 2 && after == 2, after);
    check("both done", holds(L"Part") == 'd' && holds(L"to\\sub") == 1, 0);
    OK("Unadvise", M(o, 4, U32)(o, cookie));
    IS("Unadvise again", M(o, 4, U32)(o, cookie), 0x80070057);
    // A folder and all that's in it.
    make(L"to\\sub\\deep", 'e');
    void *home = item(L""), *sub = item(L"to\\sub");
    OK("CopyItem", COPY(o, to, home, L"copy"));
    OK("PerformOperations", GO(o));
    check("all of it", holds(L"copy\\done.bin") == 'b' && holds(L"copy\\sub\\deep") == 'e' && holds(L"to\\sub\\deep") == 'e', 0);
    OK("CopyItem into itself", COPY(o, to, sub, 0));
    IS("is refused", GO(o), 0x80070057);
    check("nothing made", !holds(L"to\\sub\\to"), 0);
    OK("MoveItem onto a folder", MOVE(o, to, home, L"copy"));
    IS("is refused too", GO(o), 0x800700B7);
    out("several: done\n");

    // Deleting: for good only if that's what's asked.
    void *copy = item(L"copy");
    OK("SetOperationFlags", M(o, 5, U32)(o, QUIET | 0x40));
    OK("DeleteItem, undoable", DELETE(o, copy));
    IS("is refused", GO(o), 0x80070032);
    check("it's all there", holds(L"copy\\sub\\deep") == 'e', 0);
    OK("SetOperationFlags", M(o, 5, U32)(o, QUIET));
    OK("DeleteItem", DELETE(o, copy));
    OK("PerformOperations", GO(o));
    check("all gone", !holds(L"copy") && went == 0, went);
    RELEASE(o); RELEASE(copy); RELEASE(sub); RELEASE(to); RELEASE(i);
    o = op(QUIET);
    OK("DeleteItem", DELETE(o, home));
    OK("PerformOperations", GO(o));
    check("and the test's own", !holds(L""), 0);
    RELEASE(o); RELEASE(home);
    IS("the sink was let go", refs, 1);
    out("deleting: done\n");
    out(failed ? "op1: FAILURES\n" : "op1: all passed\n");
    ExitProcess(failed ? 1 : 0);
}
