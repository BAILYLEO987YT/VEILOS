/* A native VEILOS app in C: a window with a counter that it keeps in a
 * file, count.txt, in its own folder.
 *
 * The window's content comes from ui.vsh. This program only opens the
 * window, answers what its buttons emit ("add" with a number, "reset"), and
 * writes the script variables `count` and `status`.
 *
 * veil_app.h has the short calls (va_...), veil.h every call VEILOS has. The
 * guide is sdk/README.md. */
#include "veil_app.h"
#include <stdio.h>
#include <stdlib.h>

/* Relative paths start at the app's own folder. */
#define COUNT_FILE "count.txt"

static void save(VeilHandle win, long long count) {
    char text[32];
    int len = snprintf(text, sizeof text, "%lld", count);
    VeilStatus s = va_write_file(COUNT_FILE, text, (size_t)len);
    if (s < 0) va_set_textf(win, "status", "Not saved: %s", va_error(s));
    else va_set_text(win, "status", "Saved.");
}

static int app_main(void) {
    /* 0: the window takes the app's name from veil.toml. */
    VeilHandle win = va_open(0, 320, 150);
    if (!win) return 1;

    long long count = 0;
    char *text = va_read_file(COUNT_FILE, 0);
    if (text) {
        count = atoll(text);
        free(text);
        va_set_text(win, "status", "Loaded from count.txt.");
    } else {
        va_set_text(win, "status", "Starting at 0.");
    }
    va_set_int(win, "count", count);

    /* A VeilUiEvent is about 1 KB: one, reused. */
    static VeilUiEvent ev;
    while (va_next(win, &ev, -1) >= 0) {
        if (ev.kind == VEIL_UI_EVENT_CLOSE) break;
        if (va_emitted(&ev, "add")) count += ev.int_value;
        else if (va_emitted(&ev, "reset")) count = 0;
        else continue; /* keys and the rest don't matter to this app */
        va_set_int(win, "count", count);
        save(win, count);
    }
    veil_ui_close(win);
    return 0;
}

VEIL_APP_MAIN(app_main)
