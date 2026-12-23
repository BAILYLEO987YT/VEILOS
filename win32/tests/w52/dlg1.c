// The file dialogs browsers ask COM for (BROWSER_DESIGN.md, B5), and
// GetOpenFileName beside them. dlg1: a second thread is the person: it finds
// the dialog, types, picks and presses. No C runtime and no SDK (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef unsigned short W;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)
typedef struct { U32 a; W b, c; U8 d[8]; } GUID;

IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP H CreateFileW(const W *, U32, U32, void *, U32, U32, H);
IMP int CloseHandle(H);
IMP int CreateDirectoryW(const W *, void *);
IMP int DeleteFileW(const W *);
IMP int RemoveDirectoryW(const W *);
IMP U32 GetTempPathW(U32, W *);
IMP H CreateThread(void *, U64, U32 (*)(void *), void *, U32, U32 *);
IMP U32 WaitForSingleObject(H, U32);
IMP void Sleep(U32);
IMP void ExitProcess(U32);
IMP int CoInitializeEx(void *, U32);
IMP int CoCreateInstance(const GUID *, void *, U32, const GUID *, void **);
IMP void CoTaskMemFree(void *);
IMP int SHCreateItemFromParsingName(const W *, void *, const GUID *, void **);
IMP int GetOpenFileNameW(void *);
IMP H FindWindowW(const W *, const W *);
IMP int IsWindowVisible(H);
IMP int SetDlgItemTextW(H, int, const W *);
IMP U32 GetDlgItemTextW(H, int, W *, int);
IMP long long SendDlgItemMessageW(H, int, U32, U64, long long);
IMP long long SendMessageW(H, U32, U64, long long);
IMP int PostMessageW(H, U32, U64, long long);

static int failed;
int _fltused;
void *memset(void *d, int c, U64 n) { U8 *p = d; while (n--) *p++ = c; return d; }

static void out(const char *s) {
    U32 n = 0, w;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &w, 0);
}
static void wout(const W *s) { for (; *s; s++) { char a[2] = {(char)*s, 0}; out(a); } }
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
static int same(const W *a, const W *b) { while (*a && *a == *b) a++, b++; return *a == *b; }
static void text(const char *what, const W *got, const W *want) {
    if (got && same(got, want)) return;
    failed++;
    out("FAIL "); out(what); out(" (got \""); if (got) wout(got); out("\")\n");
}
#define OK(what, call) do { int r_ = (call); check(what, r_ == 0, (U32)r_); } while (0)
#define IS(what, call, want) do { U32 r_ = (U32)(call); check(what, r_ == (U32)(want), r_); } while (0)
#define M(p, n, ...) (((int (*)(void *, __VA_ARGS__))(*(void ***)(p))[n]))
#define M0(p, n) (((int (*)(void *))(*(void ***)(p))[n])(p))
#define RELEASE(p) M0(p, 2)

static const GUID OPEN = {0xDC1C5A9C, 0xE88A, 0x4DDE, {0xA5, 0xA1, 0x60, 0xF8, 0x2A, 0x20, 0xAE, 0xF7}};
static const GUID SAVE = {0xC0B4E2F3, 0xBA21, 0x4773, {0x8D, 0xBA, 0x33, 0x5E, 0xC9, 0x46, 0xEB, 0x8B}};
static const GUID IOPEN = {0xD57C7288, 0xD4AD, 0x4768, {0xBE, 0x02, 0x9D, 0x96, 0x95, 0x32, 0xD9, 0x60}};
static const GUID ISAVE = {0x84BCCD23, 0x5FDE, 0x4CDB, {0xAE, 0xA4, 0xAF, 0x64, 0xB8, 0x3D, 0x78, 0xAB}};
static const GUID ITEM = {0x43826D1E, 0xE718, 0x42EE, {0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE}};
#define PATH 0x80058000u
#define NAME 1152
#define LIST 1120
#define TYPES 1136
#define COMMAND 0x111

static W dir[400], buf[2000];
static W *join(W *to, const W *a, const W *b) {
    W *p = to;
    while (*a) *p++ = *a++;
    while (*b) *p++ = *b++;
    *p = 0;
    return to;
}
static W *in(const W *name) { static W p[4][400]; static int i; W *to = p[i++ & 3]; join(to, dir, L"\\"); return join(to, to, name); }

static void *item(const W *path) {
    void *i = 0;
    OK("SHCreateItemFromParsingName", SHCreateItemFromParsingName(path, 0, &ITEM, &i));
    return i;
}
static void is_item(const char *what, void *i, U32 form, const W *want) {
    W *s = 0;
    if (!i) { check(what, 0, 0); return; }
    OK(what, M(i, 5, U32, W **)(i, form, &s));
    text(what, s, want);
    CoTaskMemFree(s);
}

// The person: waits for the dialog, then does `act` with it.
static const W *title;
static void (*act)(H);
static U32 person(void *x) {
    H w = 0;
    for (int i = 0; i < 1000 && !(w = FindWindowW(0, title)); i++) Sleep(20);
    if (!w) { check("the dialog shows", 0, 0); ExitProcess(2); }
    Sleep(200);
    act(w);
    return 0;
}
static H with(const W *t, void (*f)(H)) { title = t; act = f; return CreateThread(0, 0, person, 0, 0, 0); }
static void done(H t) { check("the person is done", WaitForSingleObject(t, 20000) == 0, 0); CloseHandle(t); }
static void press(H w) { PostMessageW(w, COMMAND, 1, 0); }
static int find(H w, const W *s) { return (int)SendDlgItemMessageW(w, LIST, 0x1A2, -1, (long long)s); }
static void pick(H w, const W *s) {
    int i = find(w, s);
    check("it's in the list", i >= 0, 0);
    SendDlgItemMessageW(w, LIST, 0x186, i, 0);
    SendMessageW(w, COMMAND, LIST | 1 << 16, 0);
}

// Handlers: IFileDialogEvents.
static int oks, folders, picks, types, refuse, refs = 1;
static int ev_query(void *me, const GUID *id, void **o) { *o = me; refs++; return 0; }
static U32 ev_ref(void *me) { return ++refs; }
static U32 ev_release(void *me) { return --refs; }
static int ev_ok(void *me, void *d) {
    void *i = 0;
    oks++;
    OK("GetResult in OnFileOk", M(d, 20, void **)(d, &i));
    if (i) RELEASE(i);
    return refuse-- > 0;
}
static int ev_changing(void *me, void *d, void *i) { return 0x80004001; }
static int ev_folder(void *me, void *d) { folders++; return 0; }
static int ev_pick(void *me, void *d) { picks++; return 0; }
static int ev_type(void *me, void *d) { types++; return 0; }
static int ev_other(void *me) { return 0x80004001; }
static void *ev_v[] = {ev_query, ev_ref, ev_release, ev_ok, ev_changing, ev_folder, ev_pick, ev_other, ev_type, ev_other};
static struct { void **v; } handler = {ev_v};

static void open_one(H w) {
    check("a.txt is listed", find(w, L"a.txt") >= 0, 0);
    check("c.png isn't", find(w, L"c.png") < 0, 0);
    // The second type.
    SendDlgItemMessageW(w, TYPES, 0x14E, 1, 0);
    SendMessageW(w, COMMAND, TYPES | 1 << 16, 0);
    check("now it is", find(w, L"c.png") >= 0, 0);
    check("and a.txt isn't", find(w, L"a.txt") < 0, 0);
    pick(w, L"c.png");
    GetDlgItemTextW(w, NAME, buf, 100);
    text("the name box has it", buf, L"c.png");
    press(w); // refused, once
    Sleep(200);
    press(w);
}
static void open_many(H w) {
    int a = find(w, L"a.txt"), b = find(w, L"b.txt");
    check("both listed", a >= 0 && b >= 0, 0);
    SendDlgItemMessageW(w, LIST, 0x185, 1, a);
    SendDlgItemMessageW(w, LIST, 0x185, 1, b);
    SendMessageW(w, COMMAND, LIST | 1 << 16, 0);
    GetDlgItemTextW(w, NAME, buf, 100);
    text("both named", buf, L"\"a.txt\" \"b.txt\"");
    press(w);
}
static void folder(H w) {
    check("no files listed", find(w, L"a.txt") < 0, 0);
    pick(w, L"[sub]");
    press(w);
}
static void cancel(H w) { PostMessageW(w, COMMAND, 2, 0); }
static void save_new(H w) {
    GetDlgItemTextW(w, NAME, buf, 100);
    text("the name it was given", buf, L"page.txt");
    SendDlgItemMessageW(w, TYPES, 0x14E, 1, 0);
    SendMessageW(w, COMMAND, TYPES | 1 << 16, 0);
    GetDlgItemTextW(w, NAME, buf, 100);
    text("its extension follows the type", buf, L"page.png");
    SetDlgItemTextW(w, NAME, L"new");
    press(w);
}
static H later(const W *t) {
    H w = 0;
    for (int i = 0; i < 500 && !(w = FindWindowW(L"#32770", t)); i++) Sleep(20);
    return w;
}
static void save_over(H w) {
    SetDlgItemTextW(w, NAME, L"a.txt");
    press(w);
    // "already exists": a message box with the same title over this one.
    Sleep(1500);
    H box = later(L"Save it");
    for (int i = 0; i < 100 && box == w; i++) { Sleep(20); box = later(L"Save it"); }
    check("it asks before replacing", box && box != w, 0);
    if (box && box != w) PostMessageW(box, COMMAND, 7, 0); // No
    Sleep(500);
    check("the dialog's still there", IsWindowVisible(w), 0);
    SetDlgItemTextW(w, NAME, L"other.txt");
    press(w);
}

typedef struct { const W *name, *spec; } TYPE;
static const TYPE kinds[] = {{L"Text", L"*.txt"}, {L"Pictures", L"*.png;*.jpg"}};

static void make(const W *name) { CloseHandle(CreateFileW(in(name), 0x40000000, 0, 0, 2, 0x80, 0)); }

void start(void) {
    void *d = 0, *i = 0, *p = 0, *list = 0, *home;
    U32 n = 0, cookie = 0;
    H t;
    OK("CoInitializeEx", CoInitializeEx(0, 2));
    GetTempPathW(300, buf);
    join(dir, buf, L"dlg1");
    CreateDirectoryW(dir, 0);
    CreateDirectoryW(in(L"sub"), 0);
    make(L"a.txt"); make(L"b.txt"); make(L"c.png");

    // Shell items.
    home = item(dir);
    if (!home) goto end;
    is_item("the folder's path", home, PATH, dir);
    is_item("its name", home, 0, L"dlg1");
    i = item(in(L"a.txt"));
    OK("GetParent", M(i, 4, void **)(i, &p));
    is_item("the file's folder", p, PATH, dir);
    int order = 9;
    OK("Compare", M(p, 7, void *, U32, int *)(p, home, 0, &order));
    IS("SFGAO_FOLDER of a file", M(i, 6, U32, U32 *)(i, 0x60000000, &n), 1);
    IS("only in the file system", n, 0x40000000);
    RELEASE(i); RELEASE(p);
    IS("nothing there", SHCreateItemFromParsingName(in(L"none"), 0, &ITEM, &i), 0x80070002);

    // Open one, by type, refused once.
    OK("CoCreateInstance(FileOpenDialog)", CoCreateInstance(&OPEN, 0, 1, &IOPEN, &d));
    if (!d) goto end;
    IS("no result yet", M(d, 20, void **)(d, &i), 0x8000FFFF);
    OK("SetTitle", M(d, 17, const W *)(d, L"Pick one"));
    OK("SetFileTypes", M(d, 4, U32, const TYPE *)(d, 2, kinds));
    OK("SetFolder", M(d, 12, void *)(d, home));
    OK("Advise", M(d, 7, void *, U32 *)(d, &handler, &cookie));
    refuse = 1;
    t = with(L"Pick one", open_one);
    OK("Show", M(d, 3, H)(d, 0));
    done(t);
    OK("GetResult", M(d, 20, void **)(d, &i));
    is_item("the picture", i, PATH, in(L"c.png"));
    RELEASE(i);
    OK("GetFileTypeIndex", M(d, 6, U32 *)(d, &n));
    IS("the second type", n, 2);
    check("asked twice, told of the type and the pick", oks == 2 && types == 1 && picks >= 1 && folders >= 1, oks);
    OK("Unadvise", M(d, 8, U32)(d, cookie));
    IS("the handler was let go", refs, 1);
    IS("the dialog's last reference", RELEASE(d), 0);
    out("open one: done\n");

    // Several.
    CoCreateInstance(&OPEN, 0, 1, &IOPEN, &d);
    OK("GetOptions", M(d, 10, U32 *)(d, &n));
    OK("SetOptions", M(d, 9, U32)(d, n | 0x200));
    M(d, 17, const W *)(d, L"Pick some");
    M(d, 12, void *)(d, home);
    t = with(L"Pick some", open_many);
    OK("Show for several", M(d, 3, H)(d, 0));
    done(t);
    IS("GetResult with several", M(d, 20, void **)(d, &i), 0x8000FFFF);
    OK("GetResults", M(d, 27, void **)(d, &list));
    if (list) {
        M(list, 7, U32 *)(list, &n);
        IS("two", n, 2);
        OK("GetItemAt", M(list, 8, U32, void **)(list, 1, &i));
        is_item("the second", i, PATH, in(L"b.txt"));
        RELEASE(i); RELEASE(list);
    }
    RELEASE(d);
    out("open several: done\n");

    // A folder, and cancelling.
    CoCreateInstance(&OPEN, 0, 1, &IOPEN, &d);
    M(d, 9, U32)(d, 0x20 | 0x40);
    M(d, 17, const W *)(d, L"Pick a folder");
    M(d, 12, void *)(d, home);
    t = with(L"Pick a folder", folder);
    OK("Show for a folder", M(d, 3, H)(d, 0));
    done(t);
    OK("GetResult of a folder", M(d, 20, void **)(d, &i));
    is_item("the folder", i, PATH, in(L"sub"));
    RELEASE(i);
    t = with(L"Pick a folder", cancel);
    IS("cancelled", M(d, 3, H)(d, 0), 0x800704C7);
    done(t);
    RELEASE(d);
    out("a folder: done\n");

    // Saving.
    OK("CoCreateInstance(FileSaveDialog)", CoCreateInstance(&SAVE, 0, 1, &ISAVE, &d));
    M(d, 17, const W *)(d, L"Save it");
    M(d, 4, U32, const TYPE *)(d, 2, kinds);
    M(d, 12, void *)(d, home);
    M(d, 15, const W *)(d, L"page.txt");
    M(d, 22, const W *)(d, L"txt");
    t = with(L"Save it", save_new);
    OK("Show to save", M(d, 3, H)(d, 0));
    done(t);
    OK("GetResult of a new file", M(d, 20, void **)(d, &i));
    is_item("with the type's extension", i, PATH, in(L"new.png"));
    RELEASE(i);
    t = with(L"Save it", save_over);
    OK("Show to save over", M(d, 3, H)(d, 0));
    done(t);
    OK("GetResult after No", M(d, 20, void **)(d, &i));
    is_item("the other name", i, PATH, in(L"other.txt"));
    RELEASE(i);
    RELEASE(d);
    out("saving: done\n");

    // GetOpenFileName for several: the folder, then the names.
    static struct { U32 size, pad; H owner, inst; const W *filter; W *custom; U32 max_custom, index; W *file; U32 max; U32 pad2; W *ftitle; U32 max_title, pad3;
        const W *dir, *title; U32 flags; W off, ext; const W *def; void *data, *hook; const W *tmpl; void *res; U32 res2, ex; } o;
    buf[0] = 0;
    o.size = sizeof o; o.filter = L"Text\0*.txt\0"; o.index = 1; o.file = buf + 1000; buf[1000] = 0; o.max = 900; o.dir = dir;
    o.title = L"The old way"; o.flags = 0x80000 | 0x200 | 0x1000;
    check("OPENFILENAME is 152 bytes", sizeof o == 152, sizeof o);
    t = with(o.title, open_many);
    IS("GetOpenFileName", GetOpenFileNameW(&o), 1);
    done(t);
    text("the folder", buf + 1000, dir);
    text("then the first name", buf + 1000 + o.off, L"a.txt");
    text("then the second", buf + 1000 + o.off + 6, L"b.txt");
    IS("then the end", buf[1000 + o.off + 12], 0);
    out("the old way: done\n");
    RELEASE(home);
end:
    DeleteFileW(in(L"a.txt")); DeleteFileW(in(L"b.txt")); DeleteFileW(in(L"c.png"));
    RemoveDirectoryW(in(L"sub")); RemoveDirectoryW(dir);
    out(failed ? "dlg1: FAILURES\n" : "dlg1: all passed\n");
    ExitProcess(failed ? 1 : 0);
}
