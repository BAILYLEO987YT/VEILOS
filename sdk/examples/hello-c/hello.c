/* hello-c: the smallest native VEILOS app in C.
 *
 * Build (see build.sh): compile with any compiler that targets
 * x86_64-pc-windows-msvc, link against sdk/lib/veil.lib with /NODEFAULTLIB
 * and /ENTRY:veil_start, then `veilpack pack` it with veil.toml. */
#include "veil.h"

static uint64_t length(const char *s) {
    uint64_t n = 0;
    while (s[n]) n++;
    return n;
}

static void say(const char *s) { veil_console_write(s, length(s)); }

static int hello(void) {
    say("Hello from a native C app.\n");

    uint32_t abi = 0;
    if (veil_sys_version(&abi) == VEIL_OK && abi >= VEIL_ABI_VERSION)
        say("The kernel speaks this app's ABI.\n");

    /* Ask before using a call a newer kernel may add. */
    if (veil_sys_has(VEIL_CALL_FILE_STAT) == 1) {
        VeilFileInfo info = { sizeof(VeilFileInfo) };
        const char *path = "/config.vsh";
        if (veil_file_stat(path, length(path), &info) == VEIL_OK && info.kind == VEIL_FILE_KIND_FILE)
            say("/config.vsh is there.\n");
    }
    return 0;
}

VEIL_APP_MAIN(hello)
