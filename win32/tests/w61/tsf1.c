// The Text Services Framework (msctf.dll) as a browser sets it up: a thread
// manager, a document with a text store, a document whose keyboard is off,
// sinks, compartments, and which document has the focus as windows get the
// keyboard. No text service is there, so characters come as WM_CHAR.
//
//   tsf1.exe        checks, and ends with "tsf1: ok" or "tsf1: N wrong"
//   tsf1.exe keys   then waits for "ab" to be typed (the test rig's tsf1)
typedef unsigned long long U64;
typedef long long I64;
typedef unsigned int U32;
typedef int I32;
typedef unsigned short W;
typedef unsigned char B;
typedef void *H;
#define IMP __declspec(dllimport)
#define NULL ((void *)0)

typedef struct { U32 a; W b, c; B d[8]; } Guid;
typedef struct { I32 x, y; } Point;
typedef struct { H hwnd; U32 message; U64 wp; I64 lp; U32 time; Point pt; U32 priv; } Msg;
typedef I64 (*Proc)(H, U32, U64, I64);
typedef struct { U32 size, style; Proc proc; I32 cls, wnd; H inst, icon, cursor, brush; const W *menu, *name; H small; } Class;
typedef struct { W kind, r[3]; union { I32 i; void *p; }; U64 more; } Variant;

IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP H GetModuleHandleW(const W *);
IMP U32 GetTickCount(void);
IMP void Sleep(U32);
IMP const W *GetCommandLineW(void);
IMP int CoInitialize(void *);
IMP int CoCreateInstance(const Guid *, void *, U32, const Guid *, void *);
IMP W RegisterClassExW(const Class *);
IMP H CreateWindowExW(U32, const W *, const W *, U32, int, int, int, int, H, H, H, void *);
IMP I64 DefWindowProcW(H, U32, U64, I64);
IMP int PeekMessageW(Msg *, H, U32, U32, U32);
IMP int TranslateMessage(const Msg *);
IMP I64 DispatchMessageW(const Msg *);
IMP int SetForegroundWindow(H);
IMP H SetFocus(H);
IMP U64 GetKeyboardLayout(U32);

static void out(const char *s) { U32 n = 0, w; while (s[n]) n++; WriteFile(GetStdHandle((U32)-11), s, n, &w, 0); }
static int wrong;
static void check(const char *what, int ok) {
    if (ok) return;
    wrong++, out("wrong: "), out(what), out("\n");
}
static int same(const void *a, const void *b) {
    const U64 *x = a, *y = b;
    return x[0] == y[0] && x[1] == y[1];
}

#define G(name, a, b, c, ...) static const Guid name = {a, b, c, {__VA_ARGS__}}
G(CLSID_ThreadMgr, 0x529A9E6B, 0x6587, 0x4F23, 0xAB, 0x9E, 0x9C, 0x7D, 0x68, 0x3E, 0x3C, 0x50);
G(CLSID_Profiles, 0x33C53A50, 0xF456, 0x4884, 0xB0, 0x49, 0x85, 0xFD, 0x64, 0x3E, 0xCF, 0xED);
G(CLSID_CategoryMgr, 0xA4B544A1, 0x438D, 0x4B41, 0x93, 0x25, 0x86, 0x95, 0x23, 0xE2, 0xD6, 0xC7);
G(IID_Unknown, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46);
G(IID_ThreadMgr, 0xAA80E801, 0x2021, 0x11D2, 0x93, 0xE0, 0x00, 0x60, 0xB0, 0x67, 0xB8, 0x6E);
G(IID_Profiles, 0x1F02B6C5, 0x7842, 0x4EE6, 0x8A, 0x0B, 0x9A, 0x24, 0x18, 0x3A, 0x95, 0xCA);
G(IID_ProfileMgr, 0x71C6E74C, 0x0F28, 0x11D8, 0xA8, 0x2A, 0x00, 0x06, 0x5B, 0x84, 0x43, 0x5C);
G(IID_CategoryMgr, 0xC3ACEFB5, 0xF69D, 0x4905, 0x93, 0x8F, 0xFC, 0xAD, 0xCF, 0x4B, 0xE8, 0x30);
G(IID_Source, 0x4EA48A35, 0x60AE, 0x446F, 0x8F, 0xD6, 0xE6, 0xA8, 0xD8, 0x24, 0x59, 0xF7);
G(IID_CompartmentMgr, 0x7DCF57AC, 0x18AD, 0x438B, 0x82, 0x4D, 0x97, 0x9B, 0xFF, 0xB7, 0x4B, 0x7C);
G(IID_Services, 0x86462810, 0x593B, 0x4916, 0x97, 0x64, 0x19, 0xC0, 0x8E, 0x9C, 0xE1, 0x10);
G(IID_EditSink, 0x8127D409, 0xCCD3, 0x4683, 0x96, 0x7A, 0xB4, 0x3D, 0x5B, 0x48, 0x2B, 0xF7);
G(IID_TraceSink, 0x1CD4C13B, 0x1C36, 0x4191, 0xA7, 0x0A, 0x7F, 0x3E, 0x61, 0x1F, 0x36, 0x7D);
G(IID_LanguageSink, 0x43C9FE15, 0xF494, 0x4C17, 0x9D, 0xE2, 0xB8, 0xA4, 0xAC, 0x35, 0x0A, 0xA8);
G(IID_ValueSink, 0x743ABD5F, 0xF26D, 0x48DF, 0x8C, 0xC5, 0x23, 0x84, 0x92, 0x41, 0x9B, 0x64);
G(IID_Store, 0x28888FE3, 0xC2A0, 0x483A, 0xA3, 0xEA, 0x8C, 0xB1, 0xCE, 0x51, 0xFF, 0x3D);
G(IID_StoreSink, 0x22D44C94, 0xA419, 0x4542, 0xA2, 0x72, 0xAE, 0x26, 0x09, 0x3E, 0xCE, 0xCF);
G(CAT_Keyboard, 0x34745C63, 0xB2F0, 0x4784, 0x8B, 0x67, 0x5E, 0x12, 0xC8, 0x70, 0x1A, 0x31);
G(KEYBOARD_DISABLED, 0x71A5B253, 0x1951, 0x466B, 0x9F, 0xBC, 0x9C, 0x88, 0x08, 0xFA, 0x84, 0xF2);

// Method `n` of a COM object.
typedef I32 (*M)();
#define CALL(p, n, ...) ((M)(*(void ***)(p))[n])(p, ##__VA_ARGS__)
static int query(void *p, const Guid *id, void *to) { return ((I32 (*)(void *, const Guid *, void *))(*(void ***)p)[0])(p, id, to); }
static U32 release(void *p) { return ((U32 (*)(void *))(*(void ***)p)[2])(p); }
static U32 refs(void *p) { ((U32 (*)(void *))(*(void ***)p)[1])(p); return release(p); }

// -----| what this program gives: one object that's a store and every sink |-----

typedef struct { void **vtbl; int refs; } Mine;
static void *store_sink;
static int downs, ups, changes, unknown;
static I32 mine_query(Mine *m, const Guid *id, void **to);
static U32 mine_add(Mine *m) { return ++m->refs; }
static U32 mine_release(Mine *m) { return --m->refs; }
static I32 store_advise(Mine *m, const Guid *id, void *sink, U32 mask) {
    if (!same(id, &IID_StoreSink) || store_sink || mask != 0x1F) return 0x80070057;
    return query(sink, &IID_StoreSink, &store_sink);
}
static I32 store_unadvise(Mine *m, void *sink) {
    if (sink != store_sink) return 0x80070057;
    store_sink = NULL, release(sink);
    return 0;
}
static I32 store_status(Mine *m, U32 *s) { s[0] = 0, s[1] = 4; return 0; }
static I32 not_asked(void) { unknown++; return 0x80004001; }
static I32 key_down(Mine *m, U64 wp, I64 lp) { downs++; return 0; }
static I32 key_up(Mine *m, U64 wp, I64 lp) { ups++; return 0; }
static I32 changed(Mine *m, const Guid *id) { changes += same(id, &KEYBOARD_DISABLED); return 0; }
#define N not_asked
static void *store_v[] = {mine_query, mine_add, mine_release, store_advise, store_unadvise, N, store_status, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N, N};
static void *trace_v[] = {mine_query, mine_add, mine_release, key_down, key_up};
static void *value_v[] = {mine_query, mine_add, mine_release, changed};
static void *other_v[] = {mine_query, mine_add, mine_release, N, N};
static Mine store = {store_v, 1}, trace = {trace_v, 1}, value_sink = {value_v, 1}, other = {other_v, 1};
static I32 mine_query(Mine *m, const Guid *id, void **to) {
    int yes = same(id, &IID_Unknown) || (m == &store && same(id, &IID_Store)) || (m == &trace && same(id, &IID_TraceSink)) || (m == &value_sink && same(id, &IID_ValueSink)) ||
              (m == &other && (same(id, &IID_EditSink) || same(id, &IID_LanguageSink)));
    *to = yes ? m : NULL;
    if (yes) m->refs++;
    return yes ? 0 : 0x80004002;
}

static char typed[8];
static int ntyped;
static I64 proc(H w, U32 m, U64 wp, I64 lp) {
    if (m == 0x102 && ntyped < 7) typed[ntyped++] = (char)wp;
    return DefWindowProcW(w, m, wp, lp);
}
static void pump(void) {
    Msg m;
    while (PeekMessageW(&m, 0, 0, 0, 1)) TranslateMessage(&m), DispatchMessageW(&m);
}

static void *focus(void *mgr) {
    void *d = NULL;
    int hr = CALL(mgr, 7, &d);
    check("GetFocus says S_FALSE for none", hr == (d ? 0 : 1));
    if (d) release(d);
    return d;
}

void start(void) {
    Class c = {sizeof c, 0, proc, 0, 0, GetModuleHandleW(0), 0, 0, (H)6, 0, L"tsf1", 0};
    RegisterClassExW(&c);
    H a = CreateWindowExW(0, L"tsf1", L"tsf1", 0x10CF0000, 60, 60, 500, 300, 0, 0, c.inst, 0);
    H b = CreateWindowExW(0, L"tsf1", L"", 0x50000000, 10, 10, 100, 100, a, 0, c.inst, 0);
    SetForegroundWindow(a), SetFocus(a), pump();
    check("CoInitialize", CoInitialize(0) >= 0);

    // The manager is the thread's: the same one again.
    void *mgr = NULL, *again = NULL, *p = NULL, *src = NULL, *vals = NULL, *val = NULL;
    U32 client = 0, second = 0, cookie = 0, edit = 0;
    if (CoCreateInstance(&CLSID_ThreadMgr, 0, 1, &IID_ThreadMgr, &mgr) || !mgr) out("wrong: no thread manager\n"), ExitProcess(1);
    check("one manager for a thread", CoCreateInstance(&CLSID_ThreadMgr, 0, 1, &IID_ThreadMgr, &again) == 0 && again == mgr);
    if (again) release(again);
    check("Activate", CALL(mgr, 3, &client) == 0 && client);
    check("a second client", CALL(mgr, 3, &second) == 0 && second && second != client);
    I32 front = 0;
    check("IsThreadFocus", CALL(mgr, 10, &front) == 0 && front == 1);
    check("a GUID that's no interface", query(mgr, &KEYBOARD_DISABLED, &p) == (I32)0x80004002 && !p);
    check("no document has the focus", focus(mgr) == NULL);

    // A document with a text store.
    void *doc = NULL, *ctx = NULL, *top = NULL, *on = NULL;
    check("CreateDocumentMgr", CALL(mgr, 5, &doc) == 0 && doc);
    check("CreateContext", CALL(doc, 3, client, 0, &store, &ctx, &edit) == 0 && ctx && edit != 0xFFFFFFFF);
    check("the store isn't told of a sink yet", !store_sink);
    check("Push", CALL(doc, 4, ctx) == 0);
    check("the store has a sink", store_sink != NULL);
    if (store_sink) check("the sink hears a change", CALL(store_sink, 4) == 0);
    check("GetTop", CALL(doc, 6, &top) == 0 && top == ctx);
    if (top) release(top);
    check("GetDocumentMgr", CALL(ctx, 16, &on) == 0 && on == doc);
    if (on) release(on);
    U32 status[2] = {9, 9};
    check("GetStatus is the store's", CALL(ctx, 11, status) == 0 && status[0] == 0 && status[1] == 4);
    check("the base isn't popped alone", CALL(doc, 5, 0) < 0);
    check("RequestEditSession fails", CALL(ctx, 3, client, NULL, 0, &front) < 0);

    // Its sinks, and no compositions.
    check("the context's ITfSource", query(ctx, &IID_Source, &src) == 0);
    check("an edit sink", CALL(src, 3, &IID_EditSink, &other, &cookie) == 0 && cookie != 0xFFFFFFFF && other.refs == 2);
    check("it's let go", CALL(src, 4, cookie) == 0 && other.refs == 1);
    check("but once", CALL(src, 4, cookie) == (I32)0x80040200);
    check("a sink it doesn't know", CALL(src, 3, &IID_TraceSink, &trace, &cookie) < 0 && cookie == 0xFFFFFFFF && trace.refs == 1);
    check("the same object behind it", query(src, &IID_Unknown, &p) == 0 && p == ctx);
    release(p), release(src);
    void *services = NULL, *none = NULL, *item = NULL;
    U32 got = 9;
    check("composition services", query(ctx, &IID_Services, &services) == 0);
    check("no compositions", CALL(services, 4, &none) == 0 && CALL(none, 4, 1, &item, &got) == 1 && got == 0);
    check("ending all of none", CALL(services, 7, NULL) == 0);
    release(none), release(services);

    // A document whose keyboard is off.
    void *off = NULL, *offctx = NULL;
    CALL(mgr, 5, &off), CALL(off, 3, client, 0, NULL, &offctx, &edit), CALL(off, 4, offctx);
    check("the context's compartments", query(offctx, &IID_CompartmentMgr, &vals) == 0);
    check("GetCompartment", CALL(vals, 3, &KEYBOARD_DISABLED, &val) == 0 && val);
    Variant v = {7}, one = {3};
    one.i = 1;
    check("empty at first", CALL(val, 4, &v) == 1 && v.kind == 0);
    query(val, &IID_Source, &src);
    CALL(src, 3, &IID_ValueSink, &value_sink, &cookie);
    check("SetValue", CALL(val, 3, client, &one) == 0 && changes == 1);
    v.kind = 7;
    check("GetValue", CALL(val, 4, &v) == 0 && v.kind == 3 && v.i == 1);
    one.kind = 11;
    check("a kind it can't be", CALL(val, 3, client, &one) < 0 && changes == 1);
    CALL(src, 4, cookie), release(src);
    check("the same one again", CALL(vals, 3, &KEYBOARD_DISABLED, &p) == 0 && p == val);
    release(p), release(val), release(vals);
    val = vals = NULL;
    query(mgr, &IID_CompartmentMgr, &vals), CALL(vals, 3, &KEYBOARD_DISABLED, &val);
    check("each object has its own", CALL(val, 4, &v) == 1);
    release(val), release(vals);

    // Which has the focus. `a` has the keyboard.
    void *before = (void *)1;
    check("SetFocus", CALL(mgr, 8, off) == 0 && focus(mgr) == off);
    check("AssociateFocus", CALL(mgr, 9, a, doc, &before) == 0 && !before && focus(mgr) == doc);
    CALL(mgr, 9, b, off, &before);
    check("another window's waits for it", focus(mgr) == doc);
    SetFocus(b);
    check("and comes with it", focus(mgr) == off);
    SetFocus(a);
    check("and back", focus(mgr) == doc);
    check("AssociateFocus gives the one before", CALL(mgr, 9, a, NULL, &before) == 0 && before == doc && focus(mgr) == NULL);
    if (before) release(before);
    check("something that isn't a document", CALL(mgr, 8, ctx) < 0);

    // The one that's gone hasn't got it.
    CALL(mgr, 8, off);
    check("Pop all", CALL(off, 5, 1) == 0 && CALL(off, 6, &top) == 0 && !top);
    check("nothing else holds it", refs(offctx) == 1 && refs(off) == 1);
    release(offctx), release(off);
    check("a document that's gone has no focus", focus(mgr) == NULL);
    SetFocus(b);
    check("nor comes with its window", focus(mgr) == NULL);
    SetFocus(a);

    // The profiles: the keyboard layout.
    void *prof = NULL, *pmgr = NULL, *cat = NULL;
    check("the profiles", CoCreateInstance(&CLSID_Profiles, 0, 1, &IID_Profiles, &prof) == 0);
    W lang = 0;
    U64 layout = GetKeyboardLayout(0);
    check("GetCurrentLanguage", CALL(prof, 13, &lang) == 0 && lang == (W)layout);
    struct { U32 kind; W lang; Guid clsid, profile, cat; U64 sub; U32 caps; U64 hkl; U32 flags; } active;
    query(prof, &IID_ProfileMgr, &pmgr);
    check("the active profile is the layout", CALL(pmgr, 10, &CAT_Keyboard, &active) == 0 && active.kind == 2 && active.hkl == layout && active.lang == lang && active.flags == 3 && same(&active.cat, &CAT_Keyboard));
    release(pmgr);
    query(prof, &IID_Source, &src);
    check("a language sink", CALL(src, 3, &IID_LanguageSink, &other, &cookie) == 0);
    CoCreateInstance(&CLSID_CategoryMgr, 0, 1, &IID_CategoryMgr, &cat);
    U32 atom = 0;
    Guid back;
    check("a GUID's number", CALL(cat, 14, &CAT_Keyboard, &atom) == 0 && atom && CALL(cat, 15, atom, &back) == 0 && same(&back, &CAT_Keyboard));
    release(cat);

    // Keys: heard of first, and still typed.
    void *msrc = NULL;
    U32 tcookie = 0;
    query(mgr, &IID_Source, &msrc);
    check("a key trace sink", CALL(msrc, 3, &IID_TraceSink, &trace, &tcookie) == 0);
    const W *cmd = GetCommandLineW();
    int n = 0;
    while (cmd[n]) n++;
    if (n > 4 && cmd[n - 1] == 's' && cmd[n - 4] == 'k') {
        out("tsf1: type\n");
        for (U32 t = GetTickCount(); GetTickCount() - t < 60000 && (ntyped < 2 || ups < 2);) pump(), Sleep(5);
        check("the keys were traced", downs == 2 && ups == 2);
        check("and typed", ntyped == 2 && typed[0] == 'a' && typed[1] == 'b');
    }
    check("the trace sink is let go", CALL(msrc, 4, tcookie) == 0 && trace.refs == 1);
    release(msrc);
    CALL(src, 4, cookie), release(src);
    check("the profiles go", release(prof) == 0 && other.refs == 1);

    // All of it goes.
    check("Pop", CALL(doc, 5, 1) == 0 && !store_sink);
    check("the context goes", release(ctx) == 0 && store.refs == 1);
    check("the document goes", release(doc) == 0);
    check("Deactivate", CALL(mgr, 4) == 0 && CALL(mgr, 4) == 0 && CALL(mgr, 4) < 0);
    check("the manager goes", release(mgr) == 0);
    check("the store was asked nothing", unknown == 0);
    if (wrong) {
        char s[] = "tsf1: 00 wrong\n";
        s[6] += wrong / 10, s[7] += wrong % 10, out(s);
    } else out("tsf1: ok\n");
    ExitProcess(wrong != 0);
}
