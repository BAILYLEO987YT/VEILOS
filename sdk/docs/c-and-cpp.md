# Writing an app in C or C++

- [What you have](#what-you-have)
- [The shape of a program](#the-shape-of-a-program)
- [Recipes](#recipes)
- [What is missing from the C library](#what-is-missing-from-the-c-library)
- [C++](#c)
- [Threads, the network and the rest](#threads-the-network-and-the-rest)

## What you have

| Header | For |
|---|---|
| [`veil_app.h`](../include/veil_app.h) | Start here: the window, events, keys, whole files, folders, the clipboard, time, sound, drawing. Everything starts with `va_` |
| `stdio.h` `stdlib.h` `string.h` `ctype.h` `math.h` `assert.h` | The usual functions, from the SDK's own small C library |
| `stdint.h` `stddef.h` `stdbool.h` `stdarg.h` `limits.h` `float.h` | From the compiler |
| [`veil.h`](../include/veil.h) | Every system call ([list](calls.md)), for what `veil_app.h` doesn't cover. Includes no others |

There is nothing else: no `windows.h`, `unistd.h`, `pthread.h`, `time.h`, SDL or
ncurses. A library in plain C that needs only the headers above can go in a folder
of your project: `veilpack build` compiles every `.c`, `.cpp` and `.cc` in it (not
in `assets` or `build`), with the project's folder on the include path.

## The shape of a program

```c
#include "veil_app.h"
#include <stdio.h>

static int app_main(void) {
    VeilHandle win = va_open(0, 400, 300);       /* 0: titled with the app's name */
    if (!win) return 1;                          /* va_open printed why */
    int64_t clicks = 0;

    static VeilUiEvent ev;                       /* static: it is large */
    while (va_next(win, &ev, -1) > 0) {          /* -1: sleep until something happens */
        if (ev.kind == VEIL_UI_EVENT_CLOSE) break;
        if (va_emitted(&ev, "pressed")) {        /* emit("pressed") in ui.vsh */
            clicks++;
            va_set_int(win, "clicks", clicks);   /* var clicks: int in ui.vsh */
        }
    }
    veil_ui_close(win);
    return 0;
}

VEIL_APP_MAIN(app_main)                          /* instead of main() */
```

That is the whole program for [the window in ui.md](ui.md#a-whole-window). There is no
`main`: `VEIL_APP_MAIN` names the function the app starts in. What it returns is the
exit code `APPLOG` shows.

**Where does `printf` go?** With `console = false` in `veil.toml`, to the kernel log:
`DMESG NATIVE` in VEILOS's Terminal shows it. With `console = true` the app has a
terminal window and it goes there.

## Recipes

**Read and write a file** (`files.read`, `files.write` in `veil.toml`). Paths without
a `/` in front are in the app's own folder, `/home/<you>/apps/<app id>/`.

```c
#include "veil_app.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int save(const char *path, const char *text) {
    VeilStatus s = va_write_file(path, text, strlen(text));
    if (s < 0) printf("%s: %s\n", path, va_error(s));      /* "VEIL_DENIED" ... */
    return s >= 0;
}

char *load(const char *path) {                             /* free() it; 0: no such file */
    size_t size;
    return va_read_file(path, &size);
}
```

`fopen`, `fgets`, `fwrite` and the rest work too.

**What is in a folder** (`files.read`), by name:

```c
#include "veil_app.h"
#include <stdio.h>
#include <stdlib.h>

void show(const char *folder) {                            /* "": the app's own */
    int count;
    VeilFileEntry *files = va_list_folder(folder, &count);
    if (!files) {
        printf("%s: %s\n", folder, va_error(veil_last_error()));
        return;
    }
    for (int i = 0; i < count; i++) {
        if (files[i].kind == VEIL_FILE_KIND_FOLDER) printf("%s/\n", files[i].name);
        else printf("%s, %llu bytes\n", files[i].name, (unsigned long long)files[i].length);
    }
    free(files);
}
```

**Shortcuts, and the clipboard** (`ui.clipboard`):

```c
#include "veil_app.h"
#include <stdlib.h>
#include <string.h>

static void insert(const char *text) { (void)text; }

void on_key(const VeilUiEvent *ev, const char *selected) {
    if (va_shortcut(ev, "ctrl+c")) va_copy_text(selected, strlen(selected));
    if (va_shortcut(ev, "ctrl+v")) {
        char *text = va_clipboard_text();                  /* 0: no text there */
        if (text) insert(text);
        free(text);
    }
}
```

A `field` does Ctrl+V by itself. More about keys: [games.md](games.md#keys-and-mouse).

**Settings, a line each:**

```c
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

void read_settings(int *volume, char *name, size_t name_size) {
    FILE *f = fopen("settings.txt", "r");
    if (!f) return;                                        /* first run */
    char line[256];
    while (fgets(line, sizeof line, f)) {
        char *value = strchr(line, '=');
        if (!value) continue;
        *value++ = 0;
        value[strcspn(value, "\n")] = 0;
        if (!strcmp(line, "volume")) *volume = atoi(value);
        if (!strcmp(line, "name")) snprintf(name, name_size, "%s", value);
    }
    fclose(f);
}
```

**A text field's text** (`element.field` with `id: "name"`):

```c
#include "veil_app.h"
#include <string.h>

static char name[129];

void on_field(VeilUiEvent *ev) {
    if (ev->kind != VEIL_UI_EVENT_FIELD || !va_id(ev, "name")) return;
    strcpy(name, va_text_of(ev));                          /* at most max_length characters */
    if (ev->int_value == VEIL_FIELD_SUBMITTED) { /* Enter */ }
}

void clear_field(VeilHandle win) { veil_ui_field_set(win, "name", 4, "", 0); }
```

**Do something every second, and still answer at once:**

```c
#include "veil_app.h"

void loop(VeilHandle win) {
    static VeilUiEvent ev;
    uint64_t next = va_now_ms() + 1000;
    for (;;) {
        uint64_t now = va_now_ms();
        int got = va_next(win, &ev, next > now ? (int)(next - now) : 0);
        if (got < 0 || (got && ev.kind == VEIL_UI_EVENT_CLOSE)) return;
        if (va_now_ms() >= next) {
            next += 1000;
            /* once a second */
        }
    }
}
```

Never loop without waiting: a loop of `va_next(win, &ev, 0)` keeps a processor busy
for nothing.

**Draw, react to the mouse, play a sound:** [games.md](games.md). **Edit text of many lines:**
start from the `editor-c` template; there is no element for it.

## What is missing from the C library

| Not there | Instead |
|---|---|
| `scanf`, `sscanf`, `getchar`, `stdin` | A `field` in the window; `strtol`, `strtod` and `strtok` to take text apart |
| `time`, `clock`, `strftime` | `va_now_ms()`; for the time of day, `time("%H:%M")` in `ui.vsh` |
| `sleep` | The timeout of `va_next`, or `va_sleep_ms` |
| `opendir`, `readdir` | `va_list_folder` |
| `remove`, `rename`, `system`, `getenv` | VEILOS has no calls for these yet ([limits.md](limits.md)) |
| `malloc` from several threads | It is safe: it locks |
| `long double`, `%a`, `%n`, `setjmp`, locales, wide characters | Nothing. Text is UTF-8 |

`long` is 32 bits, as on Windows: use `int64_t` or `long long` for large numbers.

## C++

`.cpp` and `.cc` files are C++20 without exceptions and RTTI. `new`, `delete`, classes,
templates, lambdas and `virtual` work. There is **no standard library**: no
`<string>`, `<vector>`, `<iostream>` or `<memory>`. Global objects with constructors
aren't constructed: make them in your main function.

```cpp
#include "veil_app.h"
#include <stdio.h>

struct Shape {
    virtual ~Shape() {}
    virtual double area() const = 0;
};
struct Square : Shape {
    double side;
    explicit Square(double s) : side(s) {}
    double area() const override { return side * side; }
};

static int app_main() {
    Shape *s = new Square(3);
    printf("%.1f\n", s->area());
    delete s;
    return 0;
}

VEIL_APP_MAIN(app_main)
```

## Threads, the network and the rest

These are in `veil.h`, with what each does written above it ([the list](calls.md)):

| | Calls | Ability | A working example |
|---|---|---|---|
| Threads | `veil_thread_start`, `veil_wait`, `veil_wake` | | [`tests/crew_bench`](../tests/crew_bench) |
| Work spread over all processors | `veil_crew_for_each` | `crew` | [`tests/crew_bench`](../tests/crew_bench) |
| Network: TCP, UDP, names | `veil_net_*` | `net.connect`, `net.bind` | [`tests/net_test`](../tests/net_test) |
| Work sent to paired computers | `veil_crew_for_each_mesh` | `mesh` | [`tests/mesh_bench`](../tests/mesh_bench) |
| Choosing processor cores | `veil_hw_place` | | [`tests/hw_place`](../tests/hw_place) |
| Encrypted files | paths in `vault:` | the `sec.vault` grant | [`tests/vault_test`](../tests/vault_test) |

Keep each window to one thread, and hand it results from the others.

`veil_sys_has(VEIL_CALL_...)` says whether this VEILOS has a call, so an app can use a
newer one where it exists and still run elsewhere. A Windows program can use these
calls too: link it with `veil.lib` and give it a manifest with `veilpack pack
--windows` ([`tests/win_bridge`](../tests/win_bridge)).
