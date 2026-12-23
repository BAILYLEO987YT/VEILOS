/* A native VEILOS app in C: a window with a counter that it keeps in a
 * file, count.txt, in its own folder.
 *
 * - The window's content comes from ui.vsh. This program only opens the
 *   window, answers what its buttons emit ("add" with a number, "reset"),
 *   and writes the script variables `count` and `status`.
 * - There is no C runtime: no printf, malloc or string.h. veil.h is the
 *   whole interface, and the few helpers below stand in for the rest.
 *
 * build.sh compiles it, packs it with veil.toml and makes the package. */
#include "veil.h"

/* Relative paths start at the app's own folder. */
#define COUNT_FILE "count.txt"

/* ---------- small helpers (no C runtime) ---------- */

static uint64_t length(const char *s) {
    uint64_t n = 0;
    while (s[n]) n++;
    return n;
}

static int same(const char *a, uint64_t a_len, const char *b) {
    uint64_t b_len = length(b);
    if (a_len != b_len) return 0;
    for (uint64_t i = 0; i < a_len; i++)
        if (a[i] != b[i]) return 0;
    return 1;
}

/* Writes `v` in decimal to `out` (room for 21 bytes) and returns its length. */
static uint64_t decimal(int64_t v, char *out) {
    char tmp[20];
    uint64_t n = 0, len = 0;
    uint64_t u = v < 0 ? (uint64_t)0 - (uint64_t)v : (uint64_t)v;
    do {
        tmp[n++] = (char)('0' + u % 10);
        u /= 10;
    } while (u);
    if (v < 0) out[len++] = '-';
    while (n) out[len++] = tmp[--n];
    return len;
}

/* Appends `s` to `buf` (`*len` bytes used of `cap`). */
static void append(char *buf, uint64_t cap, uint64_t *len, const char *s, uint64_t s_len) {
    for (uint64_t i = 0; i < s_len && *len < cap; i++) buf[(*len)++] = s[i];
}

static void log_line(const char *s) {
    /* With `console = false` this goes to the kernel log, as
     * "[NATIVE <pid>] ...": DMESG NATIVE in the terminal shows it. */
    veil_console_write(s, length(s));
    veil_console_write("\n", 1);
}

/* ---------- the window's variables ---------- */

static void set_int(VeilHandle win, const char *name, int64_t v) {
    VeilValue value = { VEIL_VALUE_INT, 0, v, 0.0, 0, 0 };
    veil_ui_set(win, name, length(name), &value);
}

static void set_text(VeilHandle win, const char *name, const char *text, uint64_t text_len) {
    VeilValue value = { VEIL_VALUE_STRING, 0, 0, 0.0, text, text_len };
    veil_ui_set(win, name, length(name), &value);
}

/* "<what> (status -N)" for a failed call, in the status line (veil.h
 * lists what each VEIL_* number means). */
static void set_failure(VeilHandle win, const char *what, VeilStatus s) {
    char buf[128];
    uint64_t len = 0;
    char num[21];
    append(buf, sizeof buf, &len, what, length(what));
    append(buf, sizeof buf, &len, " (status ", 9);
    append(buf, sizeof buf, &len, num, decimal(s, num));
    append(buf, sizeof buf, &len, ")", 1);
    set_text(win, "status", buf, len);
}

/* ---------- count.txt ---------- */

/* Reads the count. VEIL_NOT_FOUND the first time, before there is a file. */
static VeilStatus load_count(int64_t *count) {
    VeilHandle f;
    VeilStatus s = veil_file_open(COUNT_FILE, length(COUNT_FILE), VEIL_OPEN_READ, &f);
    if (s < 0) return s;
    char buf[24];
    uint64_t done = 0;
    s = veil_file_read(f, 0, buf, sizeof buf, &done);
    veil_file_close(f);
    if (s < 0) return s;

    int64_t v = 0;
    uint64_t i = 0;
    int negative = done > 0 && buf[0] == '-';
    if (negative) i = 1;
    for (; i < done && buf[i] >= '0' && buf[i] <= '9'; i++) v = v * 10 + (buf[i] - '0');
    *count = negative ? -v : v;
    return VEIL_OK;
}

static VeilStatus save_count(int64_t count) {
    VeilHandle f;
    VeilStatus s = veil_file_open(COUNT_FILE, length(COUNT_FILE),
                                  VEIL_OPEN_WRITE | VEIL_OPEN_CREATE | VEIL_OPEN_TRUNCATE, &f);
    if (s < 0) return s;
    char buf[21];
    uint64_t len = decimal(count, buf);
    s = veil_file_write(f, 0, buf, len, 0);
    veil_file_close(f);
    return s;
}

/* ---------- the app ---------- */

static int app_main(void) {
    /* Title length 0: the window takes the app's name from the manifest. */
    VeilWindowSpec spec = { sizeof(VeilWindowSpec), 0, 320, 150, "", 0 };
    VeilHandle win;
    VeilStatus s = veil_ui_open(&spec, &win);
    if (s < 0) {
        log_line("The window didn't open (is ui.script in the manifest?)");
        return (int)s;
    }

    int64_t count = 0;
    s = load_count(&count);
    if (s == VEIL_OK) {
        const char *msg = "Loaded from count.txt.";
        set_text(win, "status", msg, length(msg));
    } else if (s == VEIL_NOT_FOUND) {
        const char *msg = "Starting at 0.";
        set_text(win, "status", msg, length(msg));
    } else {
        set_failure(win, "count.txt didn't load", s);
    }
    set_int(win, "count", count);

    /* A VeilUiEvent is about 1 KB: one, reused. */
    static VeilUiEvent ev;
    for (;;) {
        ev.size = sizeof ev;
        s = veil_ui_next_event(win, &ev, VEIL_WAIT_FOREVER);
        if (s < 0) break; /* the window is gone */

        if (ev.kind == VEIL_UI_EVENT_CLOSE) break;

        if (ev.kind == VEIL_UI_EVENT_EMIT) {
            if (same(ev.name, ev.name_len, "add") && ev.value_kind == VEIL_VALUE_INT) {
                count += ev.int_value;
            } else if (same(ev.name, ev.name_len, "reset")) {
                count = 0;
            } else {
                continue; /* an event this program doesn't know */
            }
            set_int(win, "count", count);
            s = save_count(count);
            if (s < 0) {
                set_failure(win, "Not saved", s);
            } else {
                const char *msg = "Saved.";
                set_text(win, "status", msg, length(msg));
            }
        } else if (ev.kind == VEIL_UI_EVENT_ERROR) {
            /* A problem in ui.vsh: into the kernel log (DMESG ui.vsh). */
            veil_console_write("ui.vsh: ", 8);
            veil_console_write(ev.text, ev.text_len);
            veil_console_write("\n", 1);
        }
        /* Keys, canvases and the rest don't matter to this app. */
    }

    veil_ui_close(win);
    return 0;
}

VEIL_APP_MAIN(app_main)
