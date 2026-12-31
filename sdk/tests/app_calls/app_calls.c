/* app_calls: folders, the clipboard, keys and sound, as an app uses them
 * (ABI 1.15). tools/native_test/run.py runs it in QEMU, presses keys and
 * reads what it says in the kernel log. By hand: RUN /tests/app_calls/app_calls.exe,
 * then the keys below, and DMESG NATIVE. */
#include "veil_app.h"
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static VeilHandle win;
static uint64_t looping, look_at;
static VaSound *note, *drone, *file_sound;

static void say_status(const char *what, VeilStatus s) { printf("%s: %s\n", what, s < 0 ? va_error(s) : "ok"); }

/* One second of a tone, stereo, on the left alone, written as a WAV file. */
static void write_wav(void) {
    enum { RATE = 44100 };
    static struct { char riff[4]; uint32_t n; char wave[8]; uint32_t sixteen; uint16_t pcm, channels; uint32_t rate, per_second; uint16_t frame, bits; char data[4]; uint32_t size; int16_t s[RATE][2]; } w = {
        "RIFF", sizeof w - 8, "WAVEfmt ", 16, 1, 2, RATE, RATE * 4, 4, 16, "data", RATE * 4, { { 0 } },
    };
    for (int i = 0; i < RATE; i++) w.s[i][0] = (int16_t)(12000 * sin(i * 2 * M_PI * 1500 / RATE));
    say_status("write left.wav", va_write_file("left.wav", &w, sizeof w));
}

static void list(void) {
    char name[32];
    for (int i = 0; i < 40; i++) {
        /* Upper and lower case in turn: the order is by letter all the same. */
        snprintf(name, sizeof name, i & 1 ? "LIST%02d.TMP" : "list%02d.tmp", i);
        if (va_write_file(name, name, (size_t)i) < 0) printf("%s wasn't written\n", name);
    }
    int n, mine = 0, ordered = 1, sizes = 1;
    VeilFileEntry *all = va_list_folder("", &n);
    for (int i = 0; i < n; i++) {
        if (all[i].name[0] != 'l' && all[i].name[0] != 'L') continue;
        if ((all[i].name[1] | 32) != 'i') continue;
        ordered &= atoi(all[i].name + 4) == mine;
        sizes &= all[i].length == (uint64_t)mine && all[i].kind == VEIL_FILE_KIND_FILE && all[i].modified_ms > 1600000000000;
        mine++;
    }
    printf("list: %d of 40, ordered %d, sizes %d\n", mine, ordered, sizes);
    free(all);
    all = va_list_folder("..", &n);
    int folder = 0;
    for (int i = 0; i < n; i++) folder |= !strcmp(all[i].name, "app_calls") && all[i].kind == VEIL_FILE_KIND_FOLDER;
    printf("list ..: this folder in it %d\n", folder);
    free(all);
    VeilFileEntry e = { .size = sizeof e };
    say_status("list gone", veil_file_list("gone", 4, 0, &e, 1));
    say_status("list a file", veil_file_list("ui.vsh", 6, 0, &e, 1));
    say_status("list the vault", veil_file_list("vault:", 6, 0, &e, 1));
    printf("list past the end: %d\n", (int)veil_file_list(".", 1, 100000, &e, 1));
}

static void clipboard(void) {
    char *t = va_clipboard_text();
    printf("clipboard: [%s]\n", t ? t : "nothing");
    free(t);
}

/* A second of 700 Hz made as it plays. */
static void stream(void) {
    static int16_t s[4800];
    VeilSoundSpec spec = { sizeof spec, 0, 48000, 1, 16, 9600, 0 };
    VeilHandle h;
    VeilStatus st = veil_sound_open(&spec, &h);
    if (st < 0) {
        say_status("stream", st);
        return;
    }
    uint64_t done, all = 0;
    for (int part = 0; part < 10; part++) {
        for (int i = 0; i < 4800; i++) s[i] = (int16_t)(8000 * sin((part * 4800 + i) * 2 * M_PI * 700 / 48000));
        st = veil_sound_write(h, s, sizeof s, 5000, &done);
        all += done;
        if (st < 0) break;
    }
    VeilSoundInfo info = { sizeof info, 0, 0, 0, 0 };
    veil_sound_info(h, &info);
    printf("stream: %s, %d written, queued at most a fifth of a second %d\n", va_error(st), (int)all, info.queued <= 19200);
    va_sleep_ms(400);
    veil_sound_info(h, &info);
    printf("stream: all of it was heard %d\n", info.queued == 0 && info.played == all);
    say_status("stream odd length", veil_sound_write(h, s, 3, 0, &done));
    say_status("stream close", veil_sound_close(h));
    say_status("stream closed", veil_sound_write(h, s, 4, 0, &done));
}

/* One printf a line: each is a line of the log. */
static void say(const char *what, const char *name, uint32_t n, const VeilUiEvent *ev) {
    printf("%s%.*s%s%s%s%s\n", what, (int)n, name, ev->flags & VEIL_UI_EVENT_REPEAT ? " again" : "", va_ctrl(ev) ? " +ctrl" : "", va_shift(ev) ? " +shift" : "", va_alt(ev) ? " +alt" : "");
}

static void on_event(VeilUiEvent *ev) {
    if (ev->kind == VEIL_UI_EVENT_KEY_DOWN || ev->kind == VEIL_UI_EVENT_KEY_UP) {
        say(ev->kind == VEIL_UI_EVENT_KEY_DOWN ? "down " : "up ", ev->name, ev->name_len, ev);
    }
    if (ev->kind == VEIL_UI_EVENT_KEY) {
        say("typed ", ev->name_len ? ev->name : ev->text, ev->name_len ? ev->name_len : ev->text_len, ev);
    }
    if (ev->kind == VEIL_UI_EVENT_POINTER && ev->int_value == VEIL_POINTER_PRESS) {
        say("press", "", 0, ev);
    }
    if (ev->kind == VEIL_UI_EVENT_FIELD) printf("field [%s]\n", va_text_of(ev));
    if (va_shortcut(ev, "ctrl+v")) clipboard();
    if (va_shortcut(ev, "ctrl+shift+c")) say_status("copy", va_copy_text("two\nlines \xc3\xa9", 12));
    if (va_shortcut(ev, "f1")) look_at = va_now_ms() + 4000;
    if (va_shortcut(ev, "f2")) printf("play %d\n", va_play(note, 100) != 0);
    if (va_shortcut(ev, "f3")) printf("loop %d\n", (looping = va_play_loop(drone, 100)) != 0);
    if (va_shortcut(ev, "f4")) {
        va_stop(looping);
        printf("stopped %d\n", !va_playing(looping));
    }
    if (va_shortcut(ev, "f5")) printf("wav %d\n", va_play(file_sound, 100) != 0);
    if (va_shortcut(ev, "f6")) stream();
    if (va_shortcut(ev, "f7")) {
        int n = 0;
        uint64_t last = 0;
        for (uint64_t v; (v = va_play(drone, 1)); last = v) n++;
        va_stop(last);
        uint64_t more = va_play(drone, 1);
        va_free_sound(drone); /* stops them all */
        printf("voices %d, one more after a stop %d, none once it is freed %d\n", n, more != 0, !va_playing(more));
        drone = 0;
    }
}

static int app_main(void) {
    list();
    say_status("clipboard with no window", veil_clipboard_set("x", 1));
    VeilSoundSpec odd = { sizeof odd, 0, 48000, 3, 16, 0, 0 };
    VeilHandle h;
    say_status("three channels", veil_sound_open(&odd, &h));
    write_wav();
    file_sound = va_load_sound("left.wav");
    note = va_tone(440, 440, 600);
    static int16_t s[4800]; /* 0.1 s, a whole number of waves: no seam */
    for (int i = 0; i < 4800; i++) s[i] = (int16_t)(12000 * sin(i * 2 * M_PI * 1000 / 48000));
    drone = va_sound_from_samples(s, 4800, 1, 48000);
    win = va_open(0, 420, 240);
    if (!win) return 1;
    printf("ready\n");
    static VeilUiEvent ev;
    int got, moving = 0;
    while ((got = va_next(win, &ev, 100)) >= 0) {
        if (got && ev.kind == VEIL_UI_EVENT_CLOSE) break;
        if (got) on_event(&ev);
        if (va_held("left") != moving) printf("moving %d\n", moving = va_held("left"));
        if (look_at && va_now_ms() > look_at) {
            look_at = 0;
            VeilStatus s = veil_clipboard_get(0, 0, &(uint64_t){ 0 });
            say_status("clipboard in the background", s);
        }
    }
    veil_ui_close(win);
    printf("over\n");
    return 0;
}

VEIL_APP_MAIN(app_main)
