// WASAPI as Windows has it (BROWSER_DESIGN.md, B5): how browsers play sound.
// sound1: the endpoint and its properties, the formats, a stream fed by its
// event (440 Hz left, 1000 Hz right), one fed by asking for room and turned
// to half volume, one converted from 44.1 kHz mono 16-bit, one at a rate of
// its own (as SDL 2 plays) that is then changed, the clock, and the errors. The test rig keeps what's played (sound.wav), so the tones can be
// looked at. No C runtime and no SDK (build.sh).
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
IMP void CoTaskMemFree(void *);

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

static const GUID CLSID = {0xBCDE0395, 0xE52F, 0x467C, {0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E}};
static const GUID NOTHING = {0x12345678, 1, 2, {3}};
static const GUID UNKNOWN = {0, 0, 0, {0xC0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID ENUMERATOR = {0xA95664D2, 0x9614, 0x4F35, {0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6}};
static const GUID ENDPOINT = {0x1BE09788, 0x6894, 0x4089, {0x85, 0x86, 0x9A, 0x2A, 0x6C, 0x26, 0x5A, 0xC5}};
static const GUID CLIENT = {0x1CB9AD4C, 0xDBFA, 0x4C32, {0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2}};
static const GUID CLIENT3 = {0x7ED4EE07, 0x8E67, 0x4CD4, {0x8C, 0x1A, 0x2B, 0x7A, 0x59, 0x87, 0xAD, 0x42}};
static const GUID RENDER = {0xF294ACFC, 0x3146, 0x4483, {0xA7, 0xBF, 0xAD, 0xDC, 0xA7, 0xC2, 0x60, 0xE2}};
static const GUID CAPTURE = {0xC8ADBD64, 0xE71E, 0x48A0, {0xA4, 0xDE, 0x18, 0x5C, 0x39, 0x5C, 0xD3, 0x17}};
static const GUID CLOCK = {0xCD63314F, 0x3FBA, 0x4A1B, {0x81, 0x2C, 0xEF, 0x96, 0x35, 0x87, 0x28, 0xE7}};
static const GUID CLOCK2 = {0x6F49FF73, 0x6727, 0x49AC, {0xA0, 0x08, 0xD9, 0x8C, 0xF5, 0xE7, 0x00, 0x48}};
static const GUID ADJUSTMENT = {0xF6E4C0A0, 0x46D9, 0x4FB8, {0xBE, 0x21, 0x57, 0xA3, 0xEF, 0x2B, 0x62, 0x6C}};
static const GUID VOLUME = {0x87CE5498, 0x68D6, 0x44E5, {0x92, 0x15, 0x6D, 0xA4, 0x7E, 0xF8, 0x83, 0xD8}};
static const GUID CONTROL = {0xF4B1A599, 0x7266, 0x4319, {0xA8, 0xCA, 0xE7, 0x0A, 0xCB, 0x11, 0xE8, 0xCD}};
typedef struct { GUID id; U32 n; } KEY;
static const KEY NAME = {{0xA45C254E, 0xDF1C, 0x4EFD, {0x80, 0x20, 0x67, 0xD1, 0x46, 0xA8, 0x50, 0xE0}}, 14};
static const KEY NONE = {{0xA45C254E, 0xDF1C, 0x4EFD, {0x80, 0x20, 0x67, 0xD1, 0x46, 0xA8, 0x50, 0xE0}}, 9999};

#define E(n) (0x88890000u | (n))
#define EVENTS 0x40000
#define CONVERT 0x80000000u
#define ADJUST 0x100000
#define AT(p, o, T) (*(T *)((U8 *)(p) + (o)))

// A sine by turning a point: no maths library.
typedef struct { double c, s, dc, ds; } TONE;
static TONE tone(double hz, double rate) {
    double x = 6.283185307179586 * hz / rate, x2 = x * x;
    TONE t = {1, 0, 1 - x2 / 2 + x2 * x2 / 24, x - x * x2 / 6 + x * x2 * x2 / 120};
    return t;
}
static double turn(TONE *t) {
    double c = t->c * t->dc - t->s * t->ds;
    t->s = t->s * t->dc + t->c * t->ds;
    t->c = c;
    return t->s;
}

static void *device;
static void *client(void) {
    void *c = 0;
    OK("Activate IAudioClient", M(device, 3, const GUID *, U32, void *, void **)(device, &CLIENT, 23, 0, &c));
    return c;
}
static int initialize(void *c, U32 flags, I64 length, void *format) {
    return M(c, 3, U32, U32, I64, I64, void *, void *)(c, 0, flags, length, 0, format, 0);
}
static void *service(void *c, const GUID *id) {
    void *p = 0;
    OK("GetService", M(c, 14, const GUID *, void **)(c, id, &p));
    return p;
}
static U64 position(void *clock) {
    U64 p = 0, when = 0;
    OK("GetPosition", M(clock, 4, U64 *, U64 *)(clock, &p, &when));
    check("GetPosition says when", when != 0, when);
    return p;
}

// What session events were heard: an IAudioSessionEvents.
static int states, volumes, refs = 1;
static int ev_query(void *me, const GUID *id, void **o) { *o = me; refs++; return 0; }
static U32 ev_ref(void *me) { return ++refs; }
static U32 ev_release(void *me) { return --refs; }
static int ev_other(void *me) { return 0; }
static int ev_volume(void *me, float v, int mute, const GUID *c) { volumes++; return 0; }
static int ev_state(void *me, U32 s) { states = states * 10 + 1 + s; return 0; }
static void *ev_v[] = {ev_query, ev_ref, ev_release, ev_other, ev_other, ev_volume, ev_other, ev_other, ev_state, ev_other};
static struct { void **v; } listener = {ev_v};

static void by_events(void *format) {
    void *c = client(), *r, *k, *k2 = 0, *s;
    U32 room = 0, pad = 0, turns = 0, ch = 0;
    U64 rate = 0, last = 0, frames2 = 0;
    float *b;
    IS("GetBufferSize before Initialize", M(c, 4, U32 *)(c, &room), E(1));
    OK("Initialize", initialize(c, EVENTS, 0, format));
    IS("Initialize again", initialize(c, EVENTS, 0, format), E(2));
    OK("GetBufferSize", M(c, 4, U32 *)(c, &room));
    IS("the least buffer, 22 ms", room, 1056);
    IS("Start with no event", M0(c, 10), E(0x14));
    H e = CreateEventW(0, 0, 0, 0);
    OK("SetEventHandle", M(c, 13, H)(c, e));
    r = service(c, &RENDER);
    k = service(c, &CLOCK);
    s = service(c, &CONTROL);
    OK("RegisterAudioSessionNotification", M(s, 10, void *)(s, &listener));
    void *no = &no;
    IS("a render stream has no capture client", M(c, 14, const GUID *, void **)(c, &CAPTURE, &no), E(3));
    OK("GetFrequency", M(k, 3, U64 *)(k, &rate));
    IS("the clock counts bytes a second", rate, 384000);
    IS("nothing played yet", position(k), 0);
    TONE left = tone(440, 48000), right = tone(1000, 48000);
    U64 fed = 0, began = GetTickCount64();
    IS("GetBuffer for more than there is", M(r, 3, U32, void **)(r, room + 1, (void **)&b), E(6));
    IS("ReleaseBuffer with none out", M(r, 4, U32, U32)(r, 1, 0), E(7));
    OK("a first buffer of silence", M(r, 3, U32, void **)(r, room, (void **)&b));
    IS("GetBuffer twice", M(r, 3, U32, void **)(r, 1, (void **)&no), E(7));
    OK("released as silence", M(r, 4, U32, U32)(r, room, 2));
    OK("Start", M0(c, 10));
    IS("Start again", M0(c, 10), E(5));
    IS("Reset while playing", M0(c, 12), E(5));
    while (fed < 48000) {
        IS("the event comes", WaitForSingleObject(e, 2000), 0);
        turns++;
        OK("GetCurrentPadding", M(c, 6, U32 *)(c, &pad));
        U32 n = room - pad;
        if (!n) continue;
        OK("GetBuffer", M(r, 3, U32, void **)(r, n, (void **)&b));
        for (U32 i = 0; i < n; i++) { b[2 * i] = 0.5f * turn(&left); b[2 * i + 1] = 0.5f * turn(&right); }
        OK("ReleaseBuffer", M(r, 4, U32, U32)(r, n, 0));
        fed += n;
        U64 p = position(k);
        check("the clock doesn't go back", p >= last, p);
        check("nor past what was given", p <= (fed + room) * 8, p);
        last = p;
    }
    U64 took = GetTickCount64() - began;
    check("a second of sound takes about a second", took > 850 && took < 3000, took);
    check("in 10 ms turns", turns >= 40 && turns <= 220, turns);
    for (int i = 0; i < 300 && position(k) < (fed + room) * 8; i++) Sleep(10);
    IS("all of it is heard in the end", position(k), (fed + room) * 8);
    OK("Stop", M0(c, 11));
    IS("Stop again", M0(c, 11), 1);
    OK("Reset", M0(c, 12));
    IS("the clock starts over", position(k), 0);
    OK("IAudioClock2", M(k, 0, const GUID *, void **)(k, &CLOCK2, &k2));
    OK("GetDevicePosition", M(k2, 3, U64 *, U64 *)(k2, &frames2, 0));
    void *u1 = 0, *u2 = 0;
    OK("IUnknown", M(k, 0, const GUID *, void **)(k, &UNKNOWN, &u1));
    OK("IUnknown of the other", M(k2, 0, const GUID *, void **)(k2, &UNKNOWN, &u2));
    check("they're one object", u1 == u2, 0);
    IS("active, then not", states, 21);
    OK("UnregisterAudioSessionNotification", M(s, 11, void *)(s, &listener));
    IS("the listener was let go", refs, 1);
    RELEASE(u1); RELEASE(u2); RELEASE(k2);
    IS("the clock's last reference", RELEASE(k), 0);
    RELEASE(s); RELEASE(r);
    IS("the client's last reference", RELEASE(c), 0);
    (void)ch;
}

// By asking for room every 20 ms, at half volume: 250 Hz on both sides.
static void by_asking(void *format) {
    void *c = client(), *r, *v;
    U32 room = 0, pad = 0;
    float *b, level = 0;
    OK("Initialize for 200 ms", initialize(c, 0, 2000000, format));
    IS("SetEventHandle without asking for events", M(c, 13, H)(c, (H)4), E(0x11));
    OK("GetBufferSize", M(c, 4, U32 *)(c, &room));
    IS("200 ms of room", room, 9600);
    r = service(c, &RENDER);
    v = service(c, &VOLUME);
    OK("SetMasterVolume", M(v, 3, float, void *)(v, 0.5f, 0));
    OK("GetMasterVolume", M(v, 4, float *)(v, &level));
    check("half", level == 0.5f, 0);
    IS("too loud", M(v, 3, float, void *)(v, 1.5f, 0), 0x80070057);
    TONE t = tone(250, 48000);
    U64 fed = 0;
    int on = 0;
    while (fed < 36000) {
        OK("GetCurrentPadding", M(c, 6, U32 *)(c, &pad));
        U32 n = room - pad;
        if (n) {
            OK("GetBuffer", M(r, 3, U32, void **)(r, n, (void **)&b));
            for (U32 i = 0; i < n; i++) b[2 * i] = b[2 * i + 1] = 0.5f * turn(&t);
            OK("ReleaseBuffer", M(r, 4, U32, U32)(r, n, 0));
            fed += n;
        }
        if (!on) { OK("Start", M0(c, 10)); on = 1; }
        Sleep(20);
    }
    for (int i = 0; i < 300; i++) { M(c, 6, U32 *)(c, &pad); if (!pad) break; Sleep(10); }
    IS("all of it is taken", pad, 0);
    Sleep(150);
    OK("SetMasterVolume back", M(v, 3, float, void *)(v, 1.0f, 0));
    RELEASE(v); RELEASE(r); RELEASE(c);
}

// 44.1 kHz mono 16-bit, 600 Hz: only with conversion.
static void converted(void) {
    struct { W tag, ch; U32 rate, avg; W block, bits, more; } f = {1, 1, 44100, 88200, 2, 16, 0};
    void *c = client(), *r, *k, *near = 0;
    U32 room = 0;
    short *b;
    IS("another rate isn't played as it is", M(c, 7, U32, void *, void **)(c, 0, &f, &near), 1);
    check("the nearest that is", near && AT(near, 4, U32) == 48000, 0);
    CoTaskMemFree(near);
    IS("nor taken", initialize(c, 0, 5000000, &f), E(8));
    OK("Initialize, converting", initialize(c, CONVERT, 5000000, &f));
    OK("GetBufferSize", M(c, 4, U32 *)(c, &room));
    IS("half a second of room", room, 22050);
    r = service(c, &RENDER);
    k = service(c, &CLOCK);
    TONE t = tone(600, 44100);
    OK("GetBuffer", M(r, 3, U32, void **)(r, room, (void **)&b));
    for (U32 i = 0; i < room; i++) b[i] = (short)(16000 * turn(&t));
    OK("ReleaseBuffer", M(r, 4, U32, U32)(r, room, 0));
    U64 began = GetTickCount64();
    OK("Start", M0(c, 10));
    for (int i = 0; i < 500 && position(k) < room * 2; i++) Sleep(10);
    U64 took = GetTickCount64() - began;
    IS("all of it is heard", position(k), room * 2);
    check("in about half a second and the mixer's lead", took > 450 && took < 2000, took);
    RELEASE(k); RELEASE(r); RELEASE(c);
}

// 24 kHz float stereo with RATEADJUST, 700 Hz; then twice as fast, 1400 Hz.
static void adjusted(void *format) {
    U8 f[40];
    for (int i = 0; i < 40; i++) f[i] = ((U8 *)format)[i];
    AT(f, 4, U32) = 24000;
    AT(f, 8, U32) = 24000 * 8;
    void *c = client(), *r, *k, *a = 0;
    U32 room = 0;
    float *b;
    IS("another rate without asking", initialize(c, 0, 10000000, f), E(8));
    OK("Initialize with a rate of its own", initialize(c, ADJUST, 10000000, f));
    OK("GetBufferSize", M(c, 4, U32 *)(c, &room));
    IS("a second of room", room, 24000);
    r = service(c, &RENDER);
    k = service(c, &CLOCK);
    a = service(c, &ADJUSTMENT);
    TONE t = tone(700, 24000);
    OK("GetBuffer", M(r, 3, U32, void **)(r, room, (void **)&b));
    for (U32 i = 0; i < room; i++) b[2 * i] = b[2 * i + 1] = 0.5f * turn(&t);
    OK("ReleaseBuffer", M(r, 4, U32, U32)(r, room, 0));
    IS("a rate there isn't", M(a, 3, float)(a, 1.0f), 0x80070057);
    U64 began = GetTickCount64();
    OK("Start", M0(c, 10));
    for (int i = 0; i < 300 && position(k) < 12000 * 8; i++) Sleep(10);
    U64 half = GetTickCount64() - began;
    OK("SetSampleRate", M(a, 3, float)(a, 48000.0f));
    for (int i = 0; i < 300 && position(k) < room * 8; i++) Sleep(10);
    U64 took = GetTickCount64() - began;
    IS("all of it is heard", position(k), room * 8);
    check("half of it in half a second", half > 450 && half < 1500, half);
    check("the rest in less", took - half < half, took - half);
    RELEASE(a); RELEASE(k); RELEASE(r); RELEASE(c);
    c = client();
    void *no = 0;
    OK("Initialize", initialize(c, 0, 0, format));
    IS("no adjusting without asking", M(c, 14, const GUID *, void **)(c, &ADJUSTMENT, &no), 0x80070057);
    RELEASE(c);
}

void start(void) {
    void *en = 0, *list = 0, *p = 0, *props = 0, *c3 = 0;
    void *format = 0;
    U32 n = 0;
    IS("COM isn't started", CoCreateInstance(&CLSID, 0, 23, &ENUMERATOR, &en), 0x800401F0);
    OK("CoInitializeEx", CoInitializeEx(0, 0));
    IS("no such class", CoCreateInstance(&NOTHING, 0, 23, &UNKNOWN, &p), 0x80040154);
    IS("no such interface", CoCreateInstance(&CLSID, 0, 23, &CLIENT, &p), 0x80004002);
    int hr = CoCreateInstance(&CLSID, 0, 23, &ENUMERATOR, &en);
    OK("CoCreateInstance(MMDeviceEnumerator)", hr);
    if (hr) goto done;

    IS("no microphone", M(en, 4, U32, U32, void **)(en, 1, 0, &p), 0x80070490);
    OK("EnumAudioEndpoints", M(en, 3, U32, U32, void **)(en, 2, 1, &list));
    OK("GetCount", M(list, 3, U32 *)(list, &n));
    IS("one endpoint", n, 1);
    IS("no second", M(list, 4, U32, void **)(list, 1, &p), 0x80070057);
    RELEASE(list);
    hr = M(en, 4, U32, U32, void **)(en, 0, 0, &device);
    OK("GetDefaultAudioEndpoint", hr);
    if (hr) goto done;
    W *id = 0;
    void *same = 0, *end = 0;
    OK("GetId", M(device, 5, W **)(device, &id));
    OK("GetDevice", M(en, 5, W *, void **)(en, id, &same));
    if (same) RELEASE(same);
    CoTaskMemFree(id);
    OK("GetState", M(device, 6, U32 *)(device, &n));
    IS("active", n, 1);
    OK("IMMEndpoint", M(device, 0, const GUID *, void **)(device, &ENDPOINT, &end));
    n = 9;
    OK("GetDataFlow", M(end, 3, U32 *)(end, &n));
    IS("render", n, 0);
    RELEASE(end);

    U64 pv[3];
    OK("OpenPropertyStore", M(device, 4, U32, void **)(device, 0, &props));
    OK("its name", M(props, 5, const KEY *, U64 *)(props, &NAME, pv));
    check("is text", (W)pv[0] == 31, pv[0]);
    if ((W)pv[0] == 31) {
        out("playing on ");
        for (W *s = (W *)pv[1]; *s; s++) { char a[2] = {(char)*s, 0}; out(a); }
        out("\n");
    }
    OK("one it hasn't", M(props, 5, const KEY *, U64 *)(props, &NONE, pv));
    IS("is empty", (W)pv[0], 0);
    RELEASE(props);

    void *c = client();
    OK("GetMixFormat", M(c, 8, void **)(c, &format));
    IS("48 kHz", AT(format, 4, U32), 48000);
    IS("32-bit", AT(format, 14, W), 32);
    IS("stereo", AT(format, 2, W), 2);
    void *near = 0;
    OK("IsFormatSupported", M(c, 7, U32, void *, void **)(c, 0, format, &near));
    OK("IAudioClient3", M(c, 0, const GUID *, void **)(c, &CLIENT3, &c3));
    U32 q[4] = {0};
    OK("GetSharedModeEnginePeriod", M(c3, 18, void *, U32 *, U32 *, U32 *, U32 *)(c3, format, q, q + 1, q + 2, q + 3));
    IS("10 ms", q[0], 480);
    RELEASE(c3); RELEASE(c);

    by_events(format);
    out("by events: done\n");
    by_asking(format);
    out("by asking: done\n");
    converted();
    out("converted: done\n");
    adjusted(format);
    out("adjusted: done\n");
    CoTaskMemFree(format);
    RELEASE(device);
    IS("the enumerator's last reference", RELEASE(en), 0);
    Sleep(200);
done:
    if (failed) { out("sound1: "); num(failed); out(" failed\n"); } else out("sound1: all passed\n");
    ExitProcess(failed ? 1 : 0);
}
