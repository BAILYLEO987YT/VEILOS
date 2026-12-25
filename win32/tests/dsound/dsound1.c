// DirectSound as Windows has it. dsound1: the devices, the errors, and seven
// sounds with a silence between them (their order and lengths are what run.py
// looks for in the recording):
//
//   1  a buffer played once: 440 Hz left, 1000 Hz right, with notifications
//   2  one looped (8-bit mono, 22,050 Hz: 600 Hz) and let run to its end
//   3  a stream refilled by notifications, a tone of its own in each half
//   4  one whose frequency is doubled while it plays: 500 Hz, then 1000 Hz
//   5  the same tone four times: as it is, quieter, to the left, right only
//   6  a buffer and its duplicate (silent, then heard alone), with another
//   7  a short buffer kept filled by asking where it is
//
// No C runtime and no SDK (build.sh).
typedef unsigned long long U64;
typedef long long I64;
typedef unsigned int U32;
typedef unsigned short W;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)
typedef struct { U32 a; W b, c; U8 d[8]; } GUID;

IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP H CreateEventW(void *, int, int, const W *);
IMP U32 WaitForSingleObject(H, U32);
IMP void Sleep(U32);
IMP U64 GetTickCount64(void);
IMP void ExitProcess(U32);
IMP int CoInitializeEx(void *, U32);
IMP int CoCreateInstance(const GUID *, void *, U32, const GUID *, void **);
IMP H GetDesktopWindow(void);
IMP int DirectSoundCreate(const GUID *, void **, void *);
IMP int DirectSoundCreate8(const GUID *, void **, void *);
IMP int DirectSoundEnumerateA(void *, void *);
IMP int DirectSoundEnumerateW(void *, void *);
IMP int DirectSoundCaptureCreate8(const GUID *, void **, void *);
IMP int DirectSoundCaptureEnumerateW(void *, void *);
IMP int GetDeviceID(const GUID *, GUID *);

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
static void num(U64 v) {
    char b[21]; int i = 20; b[20] = 0;
    do { b[--i] = '0' + v % 10; v /= 10; } while (v);
    out(b + i);
}
static void check(const char *what, int ok, U64 got) {
    if (ok) return;
    failed++;
    out("FAIL "); out(what); out(" (got 0x"); hex(got); out(")\n");
}
#define OK(what, call) do { int r_ = (call); check(what, r_ == 0, (U32)r_); } while (0)
#define IS(what, call, want) do { U32 r_ = (U32)(call); check(what, r_ == (U32)(want), r_); } while (0)

// Method `n` of a COM object.
#define M(p, n, ...) (((int (*)(void *, __VA_ARGS__))(*(void ***)(p))[n]))
#define M0(p, n) (((int (*)(void *))(*(void ***)(p))[n])(p))
#define RELEASE(p) M0(p, 2)

static const GUID CLSID8 = {0x3901CC3F, 0x84B5, 0x4FA4, {0xBA, 0x35, 0xAA, 0x81, 0x72, 0xB8, 0xA0, 0x9B}};
static const GUID SOUND8 = {0xC50A7E93, 0xF395, 0x4834, {0x9E, 0xF6, 0x7F, 0xA9, 0x9D, 0xE5, 0x09, 0x66}};
static const GUID BUFFER8 = {0x6825A449, 0x7524, 0x4D82, {0x92, 0x0F, 0x50, 0xE3, 0x6A, 0xB3, 0xAB, 0x1E}};
static const GUID NOTIFY = {0xB0210783, 0x89CD, 0x11D0, {0xAF, 0x08, 0x00, 0xA0, 0xC9, 0x25, 0xCD, 0x16}};
static const GUID PLAYBACK = {0xDEF00000, 0x9C6D, 0x47ED, {0xAA, 0xF1, 0x4D, 0xDA, 0x8F, 0x2B, 0x5C, 0x03}};
static const GUID NOTHING = {0x12345678, 1, 2, {3}};

#define DSERR(n) (0x88780000u | (n))
#define BADARG 0x80070057u
#define PRIMARY 1
#define FREQUENCY 0x20
#define PAN 0x40
#define VOLUME 0x80
#define NOTIFIES 0x100
#define GLOBALFOCUS 0x8000
#define POSITION2 0x10000
#define USUAL (GLOBALFOCUS | POSITION2)
#define LOOPING 1

typedef struct { W tag, ch; U32 rate, avg; W block, bits, more; } FMT;
typedef struct { U32 size, flags, bytes, zero; const FMT *format; GUID algorithm; } DESC;
typedef struct { U32 offset; H event; } MARK;

// A sine by turning a point: no maths library.
typedef struct { double c, s, dc, ds; } TONE;
static TONE tone(double hz, double rate) {
    double x = 6.283185307179586 * hz / rate, x2 = x * x;
    // Enough terms that half a second of turning adds up to nothing.
    TONE t = {1, 0, 1 - x2 / 2 * (1 - x2 / 12 * (1 - x2 / 30 * (1 - x2 / 56))), x * (1 - x2 / 6 * (1 - x2 / 20 * (1 - x2 / 42 * (1 - x2 / 72))))};
    return t;
}
static double turn(TONE *t) {
    double c = t->c * t->dc - t->s * t->ds;
    t->s = t->s * t->dc + t->c * t->ds;
    t->c = c;
    return t->s;
}

static void *sound;
static FMT format(int ch, int rate, int bits) {
    FMT f = {1, ch, rate, rate * ch * bits / 8, ch * bits / 8, bits, 0};
    return f;
}
static int create(U32 flags, U32 bytes, const FMT *f, void **out) {
    DESC d = {sizeof d, flags, bytes, 0, f, {0}};
    return M(sound, 3, const DESC *, void **, void *)(sound, &d, out, 0);
}
static void *buffer(U32 flags, U32 bytes, FMT f) {
    void *b = 0;
    OK("CreateSoundBuffer", create(flags | USUAL, bytes, &f, &b));
    return b;
}
static int lock(void *b, U32 at, U32 n, short **p1, U32 *n1, short **p2, U32 *n2, U32 flags) {
    return M(b, 11, U32, U32, short **, U32 *, short **, U32 *, U32)(b, at, n, p1, n1, p2, n2, flags);
}
static void unlock(void *b, short *p1, U32 n1, short *p2, U32 n2) {
    OK("Unlock", M(b, 19, short *, U32, short *, U32)(b, p1, n1, p2, n2));
}
static short *whole(void *b, U32 *n) {
    short *p = 0;
    OK("Lock it all", lock(b, 0, 0, &p, n, 0, 0, 2));
    return p;
}
static int play(void *b, U32 flags) { return M(b, 12, U32, U32, U32)(b, 0, 0, flags); }
static U32 status(void *b) { U32 s = 99; OK("GetStatus", M(b, 9, U32 *)(b, &s)); return s; }
static void where(void *b, U32 *p, U32 *w) { OK("GetCurrentPosition", M(b, 4, U32 *, U32 *)(b, p, w)); }
static short sample(TONE *t) { double v = 12000 * turn(t); return (short)(v < 0 ? v - 0.5 : v + 0.5); }
static void until_stopped(void *b) {
    for (int i = 0; i < 500 && status(b); i++) Sleep(10);
    IS("it stops", status(b), 0);
}
// The last of it is still on its way out when a buffer says it has stopped.
static void silence(void) { Sleep(500); }

static int devices, wide;
static int found(const GUID *id, const char *name, const char *module, void *me) {
    check("the callback's context", me == &devices, 0);
    check("the first is the default, with no GUID", (id == 0) == (devices == 0), devices);
    devices++;
    out("  "); out(name); out("\n");
    return 1;
}
static int found_wide(const GUID *id, const W *name, const W *module, void *me) {
    wide++;
    return 0; // enough
}

static void errors(void) {
    void *b = 0, *n = 0, *raw = 0;
    FMT f = format(2, 48000, 16);
    IS("no such device", DirectSoundCreate8(&NOTHING, &b, 0), DSERR(120));
    IS("nowhere to put it", DirectSoundCreate8(0, 0, 0), BADARG);
    IS("no microphone", DirectSoundCaptureCreate8(0, &b, 0), DSERR(120));
    OK("DirectSoundEnumerateA", DirectSoundEnumerateA(found, &devices));
    check("two devices or more", devices >= 2, devices);
    OK("DirectSoundEnumerateW", DirectSoundEnumerateW(found_wide, 0));
    IS("stopped when told", wide, 1);
    OK("DirectSoundCaptureEnumerateW", DirectSoundCaptureEnumerateW(found_wide, 0));
    GUID id = {0};
    OK("GetDeviceID", GetDeviceID(&PLAYBACK, &id));
    check("the default's own GUID", id.a != PLAYBACK.a && id.a, id.a);

    OK("CoInitializeEx", CoInitializeEx(0, 0));
    OK("CoCreateInstance(DirectSound8)", CoCreateInstance(&CLSID8, 0, 1, &SOUND8, &raw));
    if (raw) {
        U32 caps[24] = {96};
        IS("GetCaps before Initialize", M(raw, 4, U32 *)(raw, caps), DSERR(170));
        OK("Initialize", M(raw, 10, const GUID *)(raw, 0));
        IS("Initialize again", M(raw, 10, const GUID *)(raw, 0), DSERR(130));
        OK("GetCaps", M(raw, 4, U32 *)(raw, caps));
        IS("one primary buffer", caps[4], 1);
        caps[0] = 4;
        IS("GetCaps, too small", M(raw, 4, U32 *)(raw, caps), BADARG);
        IS("its last reference", RELEASE(raw), 0);
    }

    OK("DirectSoundCreate8", DirectSoundCreate8(0, &sound, 0));
    OK("a buffer with no cooperative level", create(USUAL, 9600, &f, &b));
    IS("Play with none", play(b, 0), DSERR(70));
    RELEASE(b);
    IS("no window", M(sound, 6, H, U32)(sound, 0, 2), BADARG);
    OK("SetCooperativeLevel", M(sound, 6, H, U32)(sound, GetDesktopWindow(), 2));

    OK("the primary buffer", create(PRIMARY | VOLUME, 0, 0, &b));
    if (b) {
        FMT g = {0};
        U32 got = 0;
        OK("SetFormat", M(b, 14, const FMT *)(b, &f));
        OK("GetFormat", M(b, 5, FMT *, U32, U32 *)(b, &g, sizeof g, &got));
        IS("the rate set", g.rate, 48000);
        IS("Play, not looping", play(b, 0), BADARG);
        OK("Play", play(b, LOOPING));
        IS("playing and looping", status(b), 5);
        OK("Stop", M0(b, 18));
        IS("no notifications on it", M(b, 0, const GUID *, void **)(b, &NOTIFY, &n), 0x80004002);
        RELEASE(b);
    }
    b = 0;
    IS("a primary buffer with a format", create(PRIMARY, 0, &f, &b), BADARG);
    IS("a secondary one without", create(USUAL, 9600, 0, &b), BADARG);
    IS("of no length", create(USUAL, 0, &f, &b), BADARG);
    FMT bad = f;
    bad.tag = 2;
    IS("ADPCM", create(USUAL, 9600, &bad, &b), DSERR(100));

    b = buffer(0, 9600, f);
    int v = 0;
    IS("SetVolume without asking for it", M(b, 15, int)(b, -100), DSERR(30));
    IS("SetPan without", M(b, 16, int)(b, -100), DSERR(30));
    IS("SetFrequency without", M(b, 17, U32)(b, 8000), DSERR(30));
    IS("GetVolume without", M(b, 6, int *)(b, &v), DSERR(30));
    IS("notifications without", M(b, 0, const GUID *, void **)(b, &NOTIFY, &n), 0x80004002);
    IS("SetFormat", M(b, 14, const FMT *)(b, &f), DSERR(50));
    IS("SetCurrentPosition past the end", M(b, 13, U32)(b, 9600), BADARG);
    short *p, *q;
    U32 n1, n2;
    IS("Lock past the end", lock(b, 9600, 4, &p, &n1, &q, &n2, 0), BADARG);
    IS("Lock too much", lock(b, 0, 9604, &p, &n1, &q, &n2, 0), BADARG);
    OK("Lock over the end", lock(b, 9000, 1000, &p, &n1, &q, &n2, 0));
    IS("the part before it", n1, 600);
    IS("the part after", n2, 400);
    check("one buffer", (U8 *)p - (U8 *)q == 9000, 0);
    unlock(b, p, n1, q, n2);
    U32 caps[5] = {20};
    OK("GetCaps", M(b, 3, U32 *)(b, caps));
    IS("its length", caps[2], 9600);
    void *b8 = 0;
    OK("IDirectSoundBuffer8", M(b, 0, const GUID *, void **)(b, &BUFFER8, &b8));
    if (b8) RELEASE(b8);
    OK("Restore", M0(b, 20));
    IS("its last reference", RELEASE(b), 0);

    b = buffer(VOLUME | PAN | FREQUENCY, 9600, f);
    IS("louder than it is", M(b, 15, int)(b, 1), BADARG);
    IS("too far right", M(b, 16, int)(b, 10001), BADARG);
    IS("too slow", M(b, 17, U32)(b, 99), BADARG);
    OK("SetVolume", M(b, 15, int)(b, -1234));
    OK("GetVolume", M(b, 6, int *)(b, &v));
    IS("the volume set", v, -1234);
    OK("SetPan", M(b, 16, int)(b, 500));
    OK("GetPan", M(b, 7, int *)(b, &v));
    IS("the pan set", v, 500);
    OK("SetFrequency", M(b, 17, U32)(b, 30000));
    OK("GetFrequency", M(b, 8, int *)(b, &v));
    IS("the frequency set", v, 30000);
    OK("SetFrequency(original)", M(b, 17, U32)(b, 0));
    OK("GetFrequency", M(b, 8, int *)(b, &v));
    IS("the original", v, 48000);
    RELEASE(b);
}

static void once(void) {
    U32 n, p = 0, w = 0;
    void *b = buffer(NOTIFIES, 96000, format(2, 48000, 16)), *k = 0;
    short *s = whole(b, &n);
    TONE l = tone(440, 48000), r = tone(1000, 48000);
    for (U32 i = 0; i < 24000; i++) { s[2 * i] = sample(&l); s[2 * i + 1] = sample(&r); }
    unlock(b, s, n, 0, 0);
    H half = CreateEventW(0, 0, 0, 0), end = CreateEventW(0, 0, 0, 0);
    MARK marks[2] = {{48000, half}, {0xFFFFFFFF, end}}, bad = {96000, half};
    OK("IDirectSoundNotify", M(b, 0, const GUID *, void **)(b, &NOTIFY, &k));
    IS("a mark past the end", M(k, 3, U32, const MARK *)(k, 1, &bad), BADARG);
    OK("SetNotificationPositions", M(k, 3, U32, const MARK *)(k, 2, marks));
    IS("stopped", status(b), 0);
    U64 began = GetTickCount64();
    OK("Play", play(b, 0));
    IS("playing", status(b), 1);
    IS("marks while it plays", M(k, 3, U32, const MARK *)(k, 2, marks), DSERR(50));
    IS("the half-way mark", WaitForSingleObject(half, 3000), 0);
    U64 at = GetTickCount64() - began;
    check("after about a quarter second", at >= 200 && at < 1500, at);
    where(b, &p, &w);
    check("the play cursor is past it", p >= 48000 && p < 96000, p);
    check("the write cursor ahead of that", w == 0 || w > p, w);
    IS("the end", WaitForSingleObject(end, 3000), 0);
    IS("stopped by itself", status(b), 0);
    where(b, &p, &w);
    IS("back at the start", p, 0);
    IS("the half-way mark only once", WaitForSingleObject(half, 0), 258);
    RELEASE(k);
    IS("its last reference", RELEASE(b), 0);
    silence();
}

static void looped(void) {
    U32 n, p, w;
    void *b = buffer(0, 5880, format(1, 22050, 8));
    U8 *s = (U8 *)whole(b, &n);
    TONE t = tone(600, 22050);
    for (U32 i = 0; i < n; i++) s[i] = (U8)(128.5 + 47 * turn(&t));
    unlock(b, (short *)s, n, 0, 0);
    OK("Play, looping", play(b, LOOPING));
    IS("playing and looping", status(b), 5);
    Sleep(900);
    where(b, &p, &w);
    check("within it", p < n && w < n, p);
    OK("Play, not looping any more", play(b, 0));
    IS("playing its last time", status(b), 1);
    until_stopped(b);
    RELEASE(b);
    silence();
}

#define HALF 12000
static void half_of(void *b, int part, int which) {
    short *p = 0, *q = 0;
    U32 n1 = 0, n2 = 0;
    TONE l = tone(300 + 100 * which, 48000), r = tone(1500 - 100 * which, 48000);
    OK("Lock", lock(b, part * HALF * 4, HALF * 4, &p, &n1, &q, &n2, 0));
    if (n1 != HALF * 4) { check("half of it", 0, n1); return; }
    for (U32 i = 0; i < HALF; i++) { p[2 * i] = which < 6 ? sample(&l) : 0; p[2 * i + 1] = which < 6 ? sample(&r) : 0; }
    unlock(b, p, n1, q, n2);
}
static void streamed(void) {
    void *b = buffer(NOTIFIES, 2 * HALF * 4, format(2, 48000, 16)), *k = 0;
    H e[2] = {CreateEventW(0, 0, 0, 0), CreateEventW(0, 0, 0, 0)};
    // At the start of each half: the other has been played.
    MARK marks[2] = {{0, e[0]}, {HALF * 4, e[1]}};
    OK("IDirectSoundNotify", M(b, 0, const GUID *, void **)(b, &NOTIFY, &k));
    OK("SetNotificationPositions", M(k, 3, U32, const MARK *)(k, 2, marks));
    half_of(b, 0, 0);
    half_of(b, 1, 1);
    OK("Play", play(b, LOOPING));
    for (int which = 2; which < 8; which++) {
        IS("halves in turn", WaitForSingleObject(e[(which + 1) & 1], 3000), 0);
        half_of(b, which & 1, which);
    }
    OK("Stop", M0(b, 18));
    IS("stopped", status(b), 0);
    RELEASE(k);
    RELEASE(b);
    silence();
}

static void faster(void) {
    U32 n;
    void *b = buffer(FREQUENCY, 24000, format(1, 24000, 16));
    short *s = whole(b, &n);
    TONE t = tone(500, 24000);
    for (U32 i = 0; i < 12000; i++) s[i] = sample(&t);
    unlock(b, s, n, 0, 0);
    OK("Play", play(b, LOOPING));
    Sleep(500);
    OK("SetFrequency", M(b, 17, U32)(b, 48000));
    Sleep(500);
    OK("Stop", M0(b, 18));
    RELEASE(b);
    silence();
}

static void levels(void) {
    static const int set[4][2] = {{0, 0}, {-602, 0}, {0, -1000}, {0, 10000}};
    U32 n;
    void *b = buffer(VOLUME | PAN, 28800, format(1, 48000, 16));
    short *s = whole(b, &n);
    TONE t = tone(800, 48000);
    for (U32 i = 0; i < 14400; i++) s[i] = sample(&t);
    unlock(b, s, n, 0, 0);
    for (int i = 0; i < 4; i++) {
        OK("SetVolume", M(b, 15, int)(b, set[i][0]));
        OK("SetPan", M(b, 16, int)(b, set[i][1]));
        OK("Play", play(b, 0));
        until_stopped(b);
        silence();
    }
    RELEASE(b);
}

static void together(void) {
    U32 n;
    void *a = buffer(VOLUME, 48000, format(1, 48000, 16)), *b = buffer(0, 48000, format(1, 48000, 16)), *c = 0;
    short *s = whole(b, &n);
    TONE t = tone(1200, 48000);
    for (U32 i = 0; i < 24000; i++) s[i] = sample(&t) / 2;
    unlock(b, s, n, 0, 0);
    OK("DuplicateSoundBuffer", M(sound, 5, void *, void **)(sound, a, &c));
    // Written after: the duplicate has the same sound.
    s = whole(a, &n);
    t = tone(400, 48000);
    for (U32 i = 0; i < 24000; i++) s[i] = sample(&t) / 2;
    unlock(a, s, n, 0, 0);
    OK("SetVolume of the duplicate alone", M(c, 15, int)(c, -10000));
    int v = 1;
    OK("GetVolume", M(a, 6, int *)(a, &v));
    IS("the first's is its own", v, 0);
    OK("Play a silent one", play(c, 0));
    OK("Play", play(a, 0));
    OK("Play with it", play(b, 0));
    until_stopped(a);
    until_stopped(b);
    until_stopped(c);
    RELEASE(a);
    OK("SetVolume", M(c, 15, int)(c, 0));
    OK("Play what's left of the first", play(c, 0));
    until_stopped(c);
    RELEASE(b);
    RELEASE(c);
    silence();
}

static void polled(void) {
    const U32 ring = 4800 * 4; // 100 ms
    void *b = buffer(0, ring, format(2, 48000, 16));
    TONE t = tone(500, 48000);
    U32 at = 0, fed = 0, n;
    short *s = whole(b, &n);
    for (U32 i = 0; i < 4800; i++) s[2 * i] = s[2 * i + 1] = sample(&t);
    unlock(b, s, n, 0, 0);
    fed = 4800;
    OK("Play", play(b, LOOPING));
    while (fed < 48000 + 4800) {
        U32 p, w;
        Sleep(5);
        where(b, &p, &w);
        // What has been played since the last look can be written again.
        U32 room = (p + ring - at) % ring;
        if (!room) continue;
        short *x = 0, *y = 0;
        U32 n1 = 0, n2 = 0;
        OK("Lock", lock(b, at, room, &x, &n1, &y, &n2, 0));
        for (int k = 0; k < 2; k++) {
            short *d = k ? y : x;
            for (U32 i = 0; i < (k ? n2 : n1) / 4; i++, fed++) d[2 * i] = d[2 * i + 1] = fed < 48000 ? sample(&t) : 0;
        }
        unlock(b, x, n1, y, n2);
        at = (at + room) % ring;
    }
    OK("Stop", M0(b, 18));
    RELEASE(b);
}

void start(void) {
    errors();
    out("errors: done\n");
    once();
    out("once: done\n");
    looped();
    out("looped: done\n");
    streamed();
    out("streamed: done\n");
    faster();
    out("faster: done\n");
    levels();
    out("levels: done\n");
    together();
    out("together: done\n");
    polled();
    out("polled: done\n");
    IS("the device's last reference", RELEASE(sound), 0);
    Sleep(300);
    if (failed) { out("dsound1: "); num(failed); out(" failed\n"); } else out("dsound1: all passed\n");
    ExitProcess(failed ? 1 : 0);
}
