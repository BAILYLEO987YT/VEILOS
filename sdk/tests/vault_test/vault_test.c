/* vault_test: step N9's test of sec.vault (NATIVE_ABI_DESIGN.md §10), a
 * native app. Its manifest has sec.vault in the Security profile only.
 *
 * First run (no vault:keep yet), in Security Mode:
 *  1. A name that isn't one (`vault:`, `vault:a/b`, `vault:..`) is refused;
 *     a missing file is NOT_FOUND.
 *  2. vault:notes: created, written, read back, its length (stat) is the
 *     app's bytes; names are told apart by case.
 *  3. vault:big: 10000 bytes written at 5000 (the gap reads as zeros), then
 *     40 bytes across a block boundary (4090..4130), read back whole.
 *  4. vault:notes opened with TRUNCATE: length 0, then written again.
 *  5. vault:keep written, for the next run.
 * Next run (vault:keep there), after a reboot and sign-in:
 *  6. vault:keep reads back as written.
 *  7. vault:big's first block and its second are read, and vault:notes
 *     is opened: each status printed (the harness may have changed their
 *     files on the disk: then VEIL_DAMAGED).
 * Both runs then drop sec.vault (sec.drop): vault:keep is refused.
 *
 * If the vault is refused at the start (another exe claiming this id, no
 * grant in force, nobody signed in), it prints the status and exits 100.
 * Prints "ok:" or "FAIL:" per check; exits with the number of failures. */
#include <veil.h>

static uint64_t text_len(const char *s) {
    uint64_t n = 0;
    while (s[n]) n++;
    return n;
}

static void put(const char *s) { veil_console_write(s, text_len(s)); }

static void put_dec(int64_t v) {
    char b[24];
    int i = 23, neg = v < 0;
    uint64_t u = neg ? (uint64_t)-v : (uint64_t)v;
    b[i] = 0;
    do { b[--i] = (char)('0' + u % 10); u /= 10; } while (u);
    if (neg) b[--i] = '-';
    put(b + i);
}

static int failures;

static void check(int ok, const char *what, int64_t value) {
    put(ok ? "ok: " : "FAIL: ");
    put(what);
    put(" (");
    put_dec(value);
    put(")\n");
    if (!ok) failures++;
}

static const char *name(VeilStatus s) {
    switch (s) {
    case VEIL_OK: return "VEIL_OK";
    case VEIL_DENIED: return "VEIL_DENIED";
    case VEIL_NOT_FOUND: return "VEIL_NOT_FOUND";
    case VEIL_INVALID_ARGUMENT: return "VEIL_INVALID_ARGUMENT";
    case VEIL_DAMAGED: return "VEIL_DAMAGED";
    case VEIL_IO_ERROR: return "VEIL_IO_ERROR";
    default: return "another status";
    }
}

static void report(const char *what, VeilStatus s) {
    put("vault_test: ");
    put(what);
    put(": ");
    put(name(s));
    put("\n");
}

static VeilStatus open_file(const char *path, uint32_t flags, VeilHandle *h) {
    return veil_file_open(path, text_len(path), flags, h);
}

static VeilStatus stat_file(const char *path, VeilFileInfo *info) {
    info->size = sizeof *info;
    return veil_file_stat(path, text_len(path), info);
}

static int same(const uint8_t *a, const uint8_t *b, uint64_t n) {
    for (uint64_t i = 0; i < n; i++)
        if (a[i] != b[i]) return 0;
    return 1;
}

static uint8_t pattern(uint64_t i) { return (uint8_t)(i * 7 + 3); }

static const char KEEP[] = "kept across a reboot: 4417-2093-8851";
static const char NOTES[] = "hello vault";

static uint8_t big[16384];

static void first_run(void) {
    VeilHandle h;
    VeilFileInfo info;
    uint64_t done = 0;

    check(open_file("vault:", VEIL_OPEN_READ, &h) == VEIL_INVALID_ARGUMENT, "an empty name is refused", 0);
    check(open_file("vault:a/b", VEIL_OPEN_READ, &h) == VEIL_INVALID_ARGUMENT, "a name with / is refused", 0);
    check(open_file("vault:..", VEIL_OPEN_READ, &h) == VEIL_INVALID_ARGUMENT, "`..` is refused", 0);
    check(stat_file("vault:missing", &info) == VEIL_NOT_FOUND, "a missing file is NOT_FOUND", 0);

    /* 2 */
    VeilStatus s = open_file("vault:notes", VEIL_OPEN_READ | VEIL_OPEN_WRITE | VEIL_OPEN_CREATE, &h);
    check(s == VEIL_OK, "vault:notes created", s);
    s = veil_file_write(h, 0, NOTES, sizeof NOTES - 1, &done);
    check(s == VEIL_OK && done == sizeof NOTES - 1, "written", (int64_t)done);
    uint8_t back[64] = {0};
    s = veil_file_read(h, 0, back, sizeof back, &done);
    check(s == VEIL_OK && done == sizeof NOTES - 1 && same(back, (const uint8_t *)NOTES, done), "read back", (int64_t)done);
    veil_file_close(h);
    s = stat_file("vault:notes", &info);
    check(s == VEIL_OK && info.length == sizeof NOTES - 1 && info.kind == VEIL_FILE_KIND_FILE, "stat: the app's length", (int64_t)info.length);
    check(stat_file("vault:Notes", &info) == VEIL_NOT_FOUND, "vault:Notes is another name", 0);

    /* 3 */
    s = open_file("vault:big", VEIL_OPEN_READ | VEIL_OPEN_WRITE | VEIL_OPEN_CREATE, &h);
    check(s == VEIL_OK, "vault:big created", s);
    for (uint64_t i = 0; i < 10000; i++) big[i] = pattern(i);
    s = veil_file_write(h, 5000, big, 10000, &done);
    check(s == VEIL_OK && done == 10000, "10000 bytes at 5000", (int64_t)done);
    uint8_t edit[40];
    for (int i = 0; i < 40; i++) edit[i] = (uint8_t)(0xA0 + i);
    s = veil_file_write(h, 4090, edit, 40, &done);
    check(s == VEIL_OK && done == 40, "40 bytes across a block boundary", (int64_t)done);
    for (uint64_t i = 0; i < sizeof big; i++) big[i] = 0x55;
    s = veil_file_read(h, 0, big, sizeof big, &done);
    check(s == VEIL_OK && done == 15000, "read whole: 15000 bytes", (int64_t)done);
    int ok = 1;
    for (uint64_t i = 0; i < 15000 && ok; i++) {
        uint8_t want = i >= 4090 && i < 4130 ? (uint8_t)(0xA0 + (i - 4090)) : i < 5000 ? 0 : pattern(i - 5000);
        if (big[i] != want) {
            ok = 0;
            put("vault_test: first difference at ");
            put_dec((int64_t)i);
            put("\n");
        }
    }
    check(ok, "zeros, the edit and the pattern where they belong", 15000);
    s = veil_file_read(h, 14990, big, 100, &done);
    check(s == VEIL_OK && done == 10, "a read past the end stops at it", (int64_t)done);
    veil_file_close(h);

    /* 4 */
    s = open_file("vault:notes", VEIL_OPEN_READ | VEIL_OPEN_WRITE | VEIL_OPEN_TRUNCATE, &h);
    check(s == VEIL_OK, "vault:notes emptied", s);
    s = stat_file("vault:notes", &info);
    check(s == VEIL_OK && info.length == 0, "length 0", (int64_t)info.length);
    s = veil_file_write(h, 0, "short", 5, &done);
    s = veil_file_read(h, 0, back, sizeof back, &done);
    check(s == VEIL_OK && done == 5 && same(back, (const uint8_t *)"short", 5), "written again", (int64_t)done);
    veil_file_close(h);

    /* 5 */
    s = open_file("vault:keep", VEIL_OPEN_WRITE | VEIL_OPEN_CREATE, &h);
    check(s == VEIL_OK, "vault:keep created", s);
    s = veil_file_write(h, 0, KEEP, sizeof KEEP - 1, &done);
    check(s == VEIL_OK && done == sizeof KEEP - 1, "vault:keep written", (int64_t)done);
    veil_file_sync(h);
    veil_file_close(h);
}

static void next_run(void) {
    VeilHandle h;
    uint64_t done = 0;
    uint8_t back[64] = {0};
    VeilStatus s = open_file("vault:keep", VEIL_OPEN_READ, &h);
    check(s == VEIL_OK, "vault:keep opened", s);
    if (s == VEIL_OK) {
        s = veil_file_read(h, 0, back, sizeof back, &done);
        check(s == VEIL_OK && done == sizeof KEEP - 1 && same(back, (const uint8_t *)KEEP, done), "vault:keep reads back", (int64_t)done);
        veil_file_close(h);
    }
    s = open_file("vault:big", VEIL_OPEN_READ, &h);
    report("open vault:big", s);
    if (s == VEIL_OK) {
        report("vault:big block 0", veil_file_read(h, 0, big, 4096, &done));
        report("vault:big block 1", veil_file_read(h, 4096, big, 4096, &done));
        veil_file_close(h);
    }
    s = open_file("vault:notes", VEIL_OPEN_READ, &h);
    report("open vault:notes", s);
    if (s == VEIL_OK) veil_file_close(h);
}

static int vault_test(void) {
    VeilFileInfo info;
    VeilStatus s = stat_file("vault:keep", &info);
    if (s != VEIL_OK && s != VEIL_NOT_FOUND) {
        report("the vault", s);
        return 100;
    }
    if (s == VEIL_NOT_FOUND) {
        put("vault_test: first run\n");
        first_run();
    } else {
        put("vault_test: next run\n");
        next_run();
    }
    /* sec.drop: the vault is gone for the rest of this run. */
    check(veil_ability_drop(VEIL_ABILITY_SEC_VAULT) == VEIL_OK, "sec.vault dropped", 0);
    VeilHandle h;
    s = open_file("vault:keep", VEIL_OPEN_READ, &h);
    check(s == VEIL_DENIED, "vault:keep refused after the drop", s);
    put("vault_test: done (");
    put_dec(failures);
    put(" failures)\n");
    return failures;
}

VEIL_APP_MAIN(vault_test)
