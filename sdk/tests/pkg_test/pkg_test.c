/* pkg_test: step N10's test of native packages (NATIVE_ABI_DESIGN.md §11),
 * installed from a .vpk. Built three times, as versions 1, 2 and 3 of one
 * app (PKG_VERSION); version 3's program has another file name.
 *
 * Each run prints:
 *  - its version;
 *  - which of the packaged files are in its folder (notes.txt, and
 *    data/old.txt in version 1 or data/new.txt in versions 2 and 3), and
 *    the first line of notes.txt;
 *  - made.txt, a file it makes in its folder on its first run: an update
 *    must leave it;
 *  - vault:token (sec.vault, in its Security profile), written on its
 *    first run: an update that renames the program must leave the vault
 *    opening for the new one.
 * Exits with 0.
 *
 * With a file hold.txt beside it, it does only this instead: opens the
 * file named on hold.txt's first line and keeps it open for 60 seconds,
 * then exits. The installer must refuse to change the app's files
 * meanwhile: when this runs from the app's folder (it's running), and when
 * a copy elsewhere holds one of the app's files (the file is open). */
#include <veil.h>

#ifndef PKG_VERSION
#define PKG_VERSION "?"
#endif

static uint64_t text_len(const char *s) {
    uint64_t n = 0;
    while (s[n]) n++;
    return n;
}

static void put(const char *s) { veil_console_write(s, text_len(s)); }

static const char *name(VeilStatus s) {
    switch (s) {
    case VEIL_OK: return "VEIL_OK";
    case VEIL_DENIED: return "VEIL_DENIED";
    case VEIL_NOT_FOUND: return "VEIL_NOT_FOUND";
    case VEIL_DAMAGED: return "VEIL_DAMAGED";
    default: return "another status";
    }
}

static VeilStatus open_file(const char *path, uint32_t flags, VeilHandle *h) {
    return veil_file_open(path, text_len(path), flags, h);
}

/* The first line of `path` (at most 63 bytes) into `out`. */
static VeilStatus first_line(const char *path, char *out) {
    VeilHandle h;
    uint64_t done = 0;
    out[0] = 0;
    VeilStatus s = open_file(path, VEIL_OPEN_READ, &h);
    if (s != VEIL_OK) return s;
    s = veil_file_read(h, 0, out, 63, &done);
    veil_file_close(h);
    for (uint64_t i = 0; i < done; i++)
        if (out[i] == '\n' || out[i] == '\r') { done = i; break; }
    out[done] = 0;
    return s;
}

static void show(const char *path) {
    char line[64];
    VeilStatus s = first_line(path, line);
    put("pkg_test: ");
    put(path);
    put(": ");
    if (s == VEIL_OK) {
        put("\"");
        put(line);
        put("\"\n");
    } else {
        put(name(s));
        put("\n");
    }
}

/* `path`: read it, or make it with `text` the first time. */
static void keep(const char *path, const char *text) {
    char line[64];
    VeilStatus s = first_line(path, line);
    put("pkg_test: ");
    put(path);
    if (s == VEIL_OK) {
        put(": still there: \"");
        put(line);
        put("\"\n");
        return;
    }
    VeilHandle h;
    uint64_t done = 0;
    s = open_file(path, VEIL_OPEN_READ | VEIL_OPEN_WRITE | VEIL_OPEN_CREATE, &h);
    if (s == VEIL_OK) {
        s = veil_file_write(h, 0, text, text_len(text), &done);
        veil_file_close(h);
    }
    put(s == VEIL_OK ? ": made now\n" : ": couldn't make it: ");
    if (s != VEIL_OK) {
        put(name(s));
        put("\n");
    }
}

/* hold.txt: keep the file it names open for 60 seconds. 1 if it was there. */
static int hold(void) {
    char path[64];
    if (first_line("hold.txt", path) != VEIL_OK) return 0;
    VeilHandle h;
    VeilStatus s = open_file(path, VEIL_OPEN_READ, &h);
    put("pkg_test: holding ");
    put(path);
    put(s == VEIL_OK ? " open for 60 s\n" : ": can't open it: ");
    if (s != VEIL_OK) {
        put(name(s));
        put("\n");
        return 1;
    }
    /* A wait can end early (a wake for no reason): until 60 s have passed. */
    static volatile uint32_t never = 0;
    uint64_t start = 0, now;
    veil_sys_clock(&start);
    now = start;
    do {
        veil_wait(&never, 0, 60000 - (now - start) / 1000000);
        veil_sys_clock(&now);
    } while (now - start < 60000ull * 1000000);
    veil_file_close(h);
    put("pkg_test: let go\n");
    return 1;
}

int pkg_test(void) {
    put("pkg_test: version " PKG_VERSION "\n");
    if (hold()) return 0;
    show("notes.txt");
    show("data/old.txt");
    show("data/new.txt");
    keep("made.txt", "made by version " PKG_VERSION);
    keep("vault:token", "vault written by version " PKG_VERSION);
    put("pkg_test: done\n");
    return 0;
}

VEIL_APP_MAIN(pkg_test)
