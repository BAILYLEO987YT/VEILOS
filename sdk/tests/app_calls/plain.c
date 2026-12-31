/* app_plain: the calls of app_calls without the abilities they need, and a
 * window that didn't ask for KEY_DOWN: each says what it is told. */
#include "veil_app.h"
#include <stdio.h>
#include <string.h>

static int app_main(void) {
    VeilFileEntry e = { .size = sizeof e };
    printf("plain list: %s\n", va_error(veil_file_list("..", 2, 0, &e, 1)));
    VeilSoundSpec spec = { sizeof spec, 0, 48000, 1, 16, 0, 0 };
    VeilHandle h = 0;
    printf("plain sound: %s\n", va_error(veil_sound_open(&spec, &h)));
    VeilWindowSpec w = { sizeof w, 2, 300, 200, 0, 0 };
    printf("plain unknown flag: %s\n", va_error(veil_ui_open(&w, &h)));
    w.flags = 0;
    if (veil_ui_open(&w, &h) < 0) return 1;
    printf("plain ready\n");
    static VeilUiEvent ev;
    while (va_next(h, &ev, -1) > 0 && ev.kind != VEIL_UI_EVENT_CLOSE) {
        if (ev.kind != VEIL_UI_EVENT_KEY) {
            if (ev.kind != VEIL_UI_EVENT_CANVAS) printf("plain got kind %u\n", ev.kind);
            continue;
        }
        printf("plain typed %s, flags %u\n", ev.name_len ? ev.name : ev.text, ev.flags);
        printf("plain clipboard: %s\n", va_error(veil_clipboard_set("x", 1)));
    }
    return 0;
}

VEIL_APP_MAIN(app_main)
