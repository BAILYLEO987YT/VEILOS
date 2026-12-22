/* pkg_test: step N10's test of native packages (NATIVE_ABI_DESIGN.md §11),
 * installed from a .vpk. Built three times, as versions 1, 2 and 3 of one
 * app (PKG_VERSION); version 3's program has another file name.
 *
 * Each run prints:
 *  - its version;
 *  - what veil_self_check says (sec.self_check, in its Security
 *    profile): intact when run as installed, changed once one of its
 *    files is, not installed when run from a copy elsewhere;
 *  - what writing a byte of its own exe gives: VEIL_BUSY, as a running
 *    program's files are sealed (the byte written is the one read, so
 *    nothing would change if the write went through);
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
 * checks itself again and exits. The installer must refuse to change the
 * app's files meanwhile: when this runs from the app's folder (it's
 * running), and when a copy elsewhere holds one of the app's files (the
 * file is open). And if its exe is moved away meanwhile (to the Recycle
 * Bin) and a genuine copy put in its place, the second check must say
 * CHANGED: what runs is no longer the package's file. */
#include <veil.h>

#ifndef PKG_VERSION
#define PKG_VERSION "?"
#endif
/* Its own file name (version 3's differs). */
#ifndef PKG_EXE
#define PKG_EXE "pkg_test.exe"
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
    case VEIL_BUSY: return "VEIL_BUSY";
    case VEIL_TOO_SMALL: return "VEIL_TOO_SMALL";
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

static void number(uint64_t n) {
    char b[24];
    int i = 23;
    b[i] = 0;
    do { b[--i] = (char)('0' + n % 10); n /= 10; } while (n);
    put(b + i);
}

/* veil_self_check, and what it said. */
static void self_check(void) {
    VeilSelfCheck c = {0};
    c.size = sizeof c;
    VeilStatus s = veil_self_check(&c);
    put("pkg_test: self check: ");
    if (s != VEIL_OK) {
        put(name(s));
        put("\n");
        return;
    }
    put(c.result == VEIL_SELF_INTACT ? "intact" : c.result == VEIL_SELF_CHANGED ? "CHANGED" : c.result == VEIL_SELF_NOT_INSTALLED ? "not installed" : "?");
    put(", files ");
    number(c.files);
    put(", changed ");
    number(c.changed);
    put(", bytes ");
    number(c.bytes);
    put(", key ");
    static const char hex[] = "0123456789abcdef";
    char fp[33];
    for (int i = 0; i < 16; i++) {
        fp[2 * i] = hex[c.fingerprint[i] >> 4];
        fp[2 * i + 1] = hex[c.fingerprint[i] & 15];
    }
    fp[32] = 0;
    put(fp);
    put("\n");
}

/* Write its own exe's first byte back over itself. */
static void write_self(void) {
    VeilHandle h;
    uint8_t b;
    uint64_t done = 0;
    put("pkg_test: writing " PKG_EXE ": ");
    VeilStatus s = open_file(PKG_EXE, VEIL_OPEN_READ | VEIL_OPEN_WRITE, &h);
    if (s == VEIL_OK) {
        s = veil_file_read(h, 0, &b, 1, &done);
        if (s == VEIL_OK && done == 1) s = veil_file_write(h, 0, &b, 1, &done);
        veil_file_close(h);
    }
    put(s == VEIL_OK ? "written (it should have been refused)" : name(s));
    put("\n");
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
    /* Again: its exe may have been moved away meanwhile (and another put
     * in its place), which the check must see. */
    self_check();
    return 1;
}

int pkg_test(void) {
    put("pkg_test: version " PKG_VERSION "\n");
    self_check();
    write_self();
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
