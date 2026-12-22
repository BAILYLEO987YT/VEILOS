/* hello_native (C): step N1's test app (NATIVE_ABI_DESIGN.md). The Rust
 * build (rust/src/main.rs) does the same checks in the same order and
 * prints the same lines, so the two outputs can be compared.
 *
 * It declares files.read only (veil-c.toml), so writing a file must be
 * refused and logged (APPLOG hello_native_c). Every check prints
 * "ok:" or "FAIL:"; the exit code is the number of failures.
 *
 * Built by build.sh (clang + lld-link + veilpack) into
 * storage/tests/hello_native_c.exe. */
#include "veil.h"

static int failures;

static uint64_t length(const char *s) {
    uint64_t n = 0;
    while (s[n]) n++;
    return n;
}

static void say(const char *s) { veil_console_write(s, length(s)); }

static void say_status(VeilStatus s) {
    static const struct { VeilStatus s; const char *name; } names[] = {
        { VEIL_OK, "VEIL_OK" }, { VEIL_INVALID_ARGUMENT, "VEIL_INVALID_ARGUMENT" },
        { VEIL_BAD_POINTER, "VEIL_BAD_POINTER" }, { VEIL_NOT_IMPLEMENTED, "VEIL_NOT_IMPLEMENTED" },
        { VEIL_UNKNOWN_CALL, "VEIL_UNKNOWN_CALL" }, { VEIL_DENIED, "VEIL_DENIED" },
        { VEIL_NOT_FOUND, "VEIL_NOT_FOUND" }, { VEIL_NO_MEMORY, "VEIL_NO_MEMORY" },
        { VEIL_TOO_SMALL, "VEIL_TOO_SMALL" }, { VEIL_IO_ERROR, "VEIL_IO_ERROR" },
        { VEIL_ALREADY_EXISTS, "VEIL_ALREADY_EXISTS" }, { VEIL_BAD_HANDLE, "VEIL_BAD_HANDLE" },
        { VEIL_IS_FOLDER, "VEIL_IS_FOLDER" }, { VEIL_BUSY, "VEIL_BUSY" },
    };
    for (unsigned i = 0; i < sizeof names / sizeof names[0]; i++) {
        if (names[i].s == s) { say(names[i].name); return; }
    }
    say(s > 0 ? "a positive status" : "an unknown status");
}

/* "ok: what" if `got` is `want`, else "FAIL: what (got X, wanted Y)". */
static void expect(const char *what, VeilStatus got, VeilStatus want) {
    if (got == want) {
        say("ok: "); say(what); say("\n");
        return;
    }
    failures++;
    say("FAIL: "); say(what); say(" (got "); say_status(got); say(", wanted "); say_status(want); say(")\n");
}

static void check(const char *what, int good) {
    if (!good) failures++;
    say(good ? "ok: " : "FAIL: "); say(what); say("\n");
}

static int hello(void) {
    say("hello_native (C): hello from a native VEILOS app\n");

    /* --- the system --- */
    uint32_t abi = 0;
    expect("veil_sys_version", veil_sys_version(&abi), VEIL_OK);
    /* The loader's rule: the same major version, and a minor no older than
       the one this app was built for. */
    check("the kernel's ABI runs this app's",
          (abi >> 16) == (VEIL_ABI_VERSION >> 16) && (abi & 0xFFFF) >= (VEIL_ABI_VERSION & 0xFFFF));
    expect("veil_sys_has(FILE_STAT) is 1", veil_sys_has(VEIL_CALL_FILE_STAT), 1);
    expect("veil_sys_has(an unknown number) is 0", veil_sys_has(VEIL_CALL_FILE_STAT + 0x7000), 0);

    /* --- bad pointers come back as errors, the kernel doesn't fault --- */
    expect("console write from the null page", veil_console_write((const char *)0x10, 5), VEIL_BAD_POINTER);
    expect("version into kernel memory", veil_sys_version((uint32_t *)0xFFFF800000001000ull), VEIL_BAD_POINTER);
    expect("version into an unmapped page", veil_sys_version((uint32_t *)0x00007FFFFFFF0000ull), VEIL_BAD_POINTER);

    /* --- memory --- */
    void *page = 0;
    expect("alloc 8 KiB read-write", veil_mem_alloc(8192, VEIL_PROT_READ | VEIL_PROT_WRITE, &page), VEIL_OK);
    if (page) {
        volatile uint8_t *b = page;
        check("new memory reads as zero", b[0] == 0 && b[8191] == 0);
        b[0] = 42; b[8191] = 7;
        check("and keeps what is written", b[0] == 42 && b[8191] == 7);
        expect("protect it read-only", veil_mem_protect(page, 8192, VEIL_PROT_READ), VEIL_OK);
        expect("the kernel won't write into read-only memory", veil_sys_version((uint32_t *)page), VEIL_BAD_POINTER);
        check("read-only memory still reads", b[0] == 42);
        expect("protect from inside the region", veil_mem_protect((uint8_t *)page + 1, 10, VEIL_PROT_READ), VEIL_INVALID_ARGUMENT);
        expect("free it", veil_mem_free(page), VEIL_OK);
        expect("free it again", veil_mem_free(page), VEIL_INVALID_ARGUMENT);
    }
    expect("alloc without READ", veil_mem_alloc(4096, VEIL_PROT_WRITE, &page), VEIL_INVALID_ARGUMENT);
    expect("alloc 0 bytes", veil_mem_alloc(0, VEIL_PROT_READ, &page), VEIL_INVALID_ARGUMENT);
    expect("free the exe's own image", veil_mem_free((void *)hello), VEIL_INVALID_ARGUMENT);
    {
        /* W^X: refused when the app runs in Security Mode, allowed in
         * Performance Mode. Either is right; say which. */
        void *rwx = 0;
        VeilStatus s = veil_mem_alloc(4096, VEIL_PROT_READ | VEIL_PROT_WRITE | VEIL_PROT_EXECUTE, &rwx);
        check("writable+executable memory: refused (Security Mode) or given (Performance Mode)",
              s == VEIL_DENIED || (s == VEIL_OK && veil_mem_free(rwx) == VEIL_OK));
        say(s == VEIL_DENIED ? "  (refused: Security Mode)\n" : "  (given: Performance Mode)\n");
    }

    /* --- files: its own folder, by relative path --- */
    static const char self[] = "hello_native_c.exe";
    VeilFileInfo info = { sizeof(VeilFileInfo) };
    expect("stat its own exe", veil_file_stat(self, sizeof self - 1, &info), VEIL_OK);
    check("it is a file with a length", info.kind == VEIL_FILE_KIND_FILE && info.length > 1024);
    VeilFileInfo small = { 8 };
    expect("stat with a too-small info", veil_file_stat(self, sizeof self - 1, &small), VEIL_TOO_SMALL);
    expect("stat what isn't there", veil_file_stat("no-such-file", 12, &info), VEIL_NOT_FOUND);
    expect("stat a path with a backslash", veil_file_stat("a\\b", 3, &info), VEIL_INVALID_ARGUMENT);

    VeilHandle f = 0;
    expect("open its own exe to read", veil_file_open(self, sizeof self - 1, VEIL_OPEN_READ, &f), VEIL_OK);
    if (f) {
        uint8_t mz[2] = { 0, 0 };
        uint64_t done = 0;
        expect("read its first bytes", veil_file_read(f, 0, mz, 2, &done), VEIL_OK);
        check("they are MZ", done == 2 && mz[0] == 'M' && mz[1] == 'Z');
        expect("read past the end", veil_file_read(f, 1ull << 40, mz, 2, &done), VEIL_OK);
        check("reads nothing", done == 0);
        expect("read into a bad buffer", veil_file_read(f, 0, (void *)0x20, 2, &done), VEIL_BAD_POINTER);
        expect("write through a read-only handle", veil_file_write(f, 0, mz, 2, 0), VEIL_DENIED);
        expect("close it", veil_file_close(f), VEIL_OK);
        expect("close it again", veil_file_close(f), VEIL_BAD_HANDLE);
    }
    expect("read from a handle never opened", veil_file_read(12345, 0, &info, 1, 0), VEIL_BAD_HANDLE);

    /* --- an ability it didn't declare: refused and logged --- */
    static const char out[] = "hello_native_c.out";
    expect("create a file without files.write", veil_file_open(out, sizeof out - 1,
           VEIL_OPEN_WRITE | VEIL_OPEN_CREATE, &f), VEIL_DENIED);

    if (failures == 0) say("hello_native (C): all checks passed\n");
    else say("hello_native (C): some checks FAILED\n");
    return failures;
}

VEIL_APP_MAIN(hello)
