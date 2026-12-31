# Making a game

A game is a window with one `element.canvas`: your program keeps the picture as pixels,
draws into it, and shows it. Start from a template that is already a whole game, and
change it:

```
veilpack new game-c mygame org.example.mygame "My Game"      (or game-rust)
veilpack build mygame
```

- [The loop](#the-loop)
- [Drawing](#drawing)
- [Keys and mouse](#keys-and-mouse)
- [Pictures](#pictures)
- [Levels and saved games](#levels-and-saved-games)
- [Score, menus and text](#score-menus-and-text)
- [Speed](#speed)
- [What a game can't do yet](#what-a-game-cant-do-yet)

## The loop

Events in, a step of the world at a steady rate, a picture out:

```c
#include "veil_app.h"
#include <stdio.h>

#define STEP_MS 16                       /* the world moves about 60 times a second */

static VeilHandle win;
static VaCanvas canvas;                  /* the picture; starts empty */
static float x = 40, y = 40, dx = 3, dy = 2;

static void step(void) {                 /* the world moves by one step */
    x += dx;
    y += dy;
    if (x < 20 || x > canvas.width - 20) dx = -dx;
    if (y < 20 || y > canvas.height - 20) dy = -dy;
}

static void draw(void) {
    if (!canvas.width) return;           /* no size yet */
    va_clear(&canvas, VA_RGB(20, 20, 28));
    va_circle(&canvas, (int)x, (int)y, 20, VA_RGB(240, 180, 60));
    va_textf(&canvas, 8, 8, 1, VA_RGB(255, 255, 255), "x %.0f", x);
    va_show(win, "game", &canvas);       /* id: "game" in ui.vsh */
}

static int app_main(void) {
    win = va_open(0, 640, 480);
    if (!win) return 1;
    static VeilUiEvent ev;
    uint64_t next = va_now_ms();
    for (;;) {
        uint64_t now = va_now_ms();
        int got = va_next(win, &ev, next > now ? (int)(next - now) : 0);
        if (got < 0) break;
        if (got) {
            if (ev.kind == VEIL_UI_EVENT_CLOSE) break;
            if (ev.kind == VEIL_UI_EVENT_CANVAS) va_resize(&canvas, (int)ev.width, (int)ev.height);
            continue;                    /* take every waiting event first */
        }
        for (int i = 0; i < 5 && va_now_ms() >= next; i++) {
            step();
            next += STEP_MS;
        }
        now = va_now_ms();
        if (next < now) next = now;      /* held up for long: don't race to catch up */
        draw();
    }
    veil_ui_close(win);
    return 0;
}

VEIL_APP_MAIN(app_main)
```

The window for it, `ui.vsh`:

```vsh
var Game: element.canvas = { size: ("100%", "100%") };
on_event start { add element.canvas(Game, position: (0, 0), id: "game"); }
```

- **The canvas gets its size as an event**, at the start and whenever the window
  changes. Until then it is 0 by 0. Call `va_resize` for it, and draw for whatever size
  it is: windows are often tiled.
- **Move by steps, not by frames.** `STEP_MS` is the world's clock; a slow frame makes
  it take two steps, so the game's speed doesn't depend on the computer's.
- **When nothing moves, wait** with `va_next(win, &ev, -1)`: a paused game should use no
  processor time. The `game-c` template does.

In Rust the loop is the same with `win.next_event(Some(ms))` and `Canvas`; the
`game-rust` template is the example.

## Drawing

| C, `veil_app.h` | Rust, `veil::draw::Canvas` | |
|---|---|---|
| `va_clear(&c, color)` | `c.clear(color)` | Everything |
| `va_rect(&c, x, y, w, h, color)` | `c.rect(x, y, w, h, color)` | Filled |
| `va_frame(&c, x, y, w, h, t, color)` | `c.frame(x, y, w, h, t, color)` | An outline `t` thick |
| `va_circle(&c, x, y, r, color)` | `c.circle(x, y, r, color)` | Filled |
| `va_line(&c, x0, y0, x1, y1, color)` | `c.line(x0, y0, x1, y1, color)` | One pixel wide |
| `va_sprite(&c, x, y, px, w, h, scale)` | `c.sprite(x, y, &px, w, scale)` | A picture |
| `va_text(&c, x, y, scale, color, "hi")` | `c.text(x, y, scale, color, "hi")` | 9 by 19 pixels a character at scale 1 |
| `va_show(win, "game", &c)` | `c.show(&win, "game")` | On the screen |

`x`, `y` is the top left corner (a circle's: its middle). What is outside the canvas is
cut, so things may be partly off it. Colours are `VA_RGB(r, g, b)`, and
`VA_RGBA(r, g, b, a)` lets what is behind show through; in Rust `rgb` and `rgba`.

For anything else write the pixels: `canvas.px[y * canvas.width + x] = VA_RGB(255, 0, 0);`
(there, check `x` and `y` yourself).

## Keys and mouse

```c
#include "veil_app.h"

static int px, py, aim_x, aim_y;
static void shoot(void);

void on_event(const VeilUiEvent *ev) {
    if (ev->kind == VEIL_UI_EVENT_KEY) {
        if (va_key(ev, "left") || va_key(ev, "a")) px--;
        if (va_key(ev, "right") || va_key(ev, "d")) px++;
        if (va_key(ev, " ")) shoot();
    } else if (ev->kind == VEIL_UI_EVENT_POINTER) {
        aim_x = ev->x;                   /* in the canvas's own pixels */
        aim_y = ev->y;
        if (ev->int_value == VEIL_POINTER_PRESS) shoot();
    }
}
static void shoot(void) {}
```

Keys without a character have names: `left`, `right`, `up`, `down`, `home`, `end`,
`page_up`, `page_down`, `insert`, `delete`, `f1` to `f12`.

**A key's release isn't reported**, nor Shift, Ctrl and Alt by themselves, and neither is
the mouse while no button is down. So "move while the key is held" can't be read
directly. What works well:

- **A key sets a direction** and the thing keeps going until another key changes or stops
  it: Snake, Pac-Man, Breakout, racing.
- **A key is one move:** Tetris, Sokoban, chess, roguelikes.
- **Hold and drag with the mouse**, whose release is reported: paddles, aiming, drawing.

A click on a button moves the keyboard to it; a click on the canvas gives it back. In a
game that uses keys, prefer keys over buttons, or draw the buttons in the canvas.

## Pictures

**Small ones in the program**, one number a pixel, drawn large with `scale`:

```c
#include "veil_app.h"

#define O 0                               /* see-through */
#define W 0xffffffff
#define R 0xffe04040
static const uint32_t heart[] = {
    O, R, O, R, O,
    R, W, R, R, R,
    R, R, R, R, R,
    O, R, R, R, O,
    O, O, R, O, O,
};
void draw_heart(VaCanvas *c, int x, int y) { va_sprite(c, x, y, heart, 5, 5, 6); }
```

**PNG files.** Put them in the project's `assets` folder: they go in the package, and the
app opens them as `assets/name.png` (`files.read` in `veil.toml`).

In C, download [stb_image.h](https://raw.githubusercontent.com/nothings/stb/master/stb_image.h)
into the project and add this file:

```c no-check
/* picture.c */
#include "veil_app.h"
#include <stdlib.h>
#define STB_IMAGE_IMPLEMENTATION
#define STBI_ONLY_PNG
#define STBI_NO_STDIO
#define STBI_NO_THREAD_LOCALS
#define STBI_NO_SIMD
#include "stb_image.h"

/* free() it. 0 if it can't be read. */
uint32_t *load_png(const char *path, int *w, int *h) {
    size_t size;
    char *file = va_read_file(path, &size);
    if (!file) return 0;
    int channels;
    uint32_t *px = (uint32_t *)stbi_load_from_memory((unsigned char *)file, (int)size, w, h, &channels, 4);
    free(file);
    for (int i = 0; px && i < *w * *h; i++) /* red and blue change places */
        px[i] = (px[i] & 0xff00ff00) | (px[i] & 0xff) << 16 | (px[i] >> 16 & 0xff);
    return px;
}
```

In Rust, `cargo add minipng`, then:

```rust no-check
use alloc::{vec, vec::Vec};

/// Its pixels for `Canvas::sprite`, its width and height.
pub fn load_png(path: &str) -> Option<(Vec<u32>, usize, usize)> {
    let file = veil::fs::read(path).ok()?;
    let head = minipng::decode_png_header(&file).ok()?;
    let mut buf = vec![0; head.required_bytes_rgba8bpc()];
    let mut png = minipng::decode_png(&file, &mut buf).ok()?;
    png.convert_to_rgba8bpc().ok()?;
    let px = png.pixels().chunks_exact(4).map(|p| veil::draw::rgba(p[0], p[1], p[2], p[3])).collect();
    Some((px, png.width() as usize, png.height() as usize))
}
```

Load each picture once, at the start, and keep it.

## Levels and saved games

A level is easiest as a text file in `assets`, a character a tile:

```c
#include "veil_app.h"
#include <stdlib.h>
#include <string.h>

#define COLS 20
#define ROWS 12
static char map[ROWS][COLS];

int load_level(const char *path) {        /* "assets/level1.txt" */
    char *text = va_read_file(path, 0);
    if (!text) return 0;
    memset(map, ' ', sizeof map);
    int x = 0, y = 0;
    for (char *p = text; *p && y < ROWS; p++) {
        if (*p == '\n') { x = 0; y++; }
        else if (*p != '\r' && x < COLS) map[y][x++] = *p;
    }
    free(text);
    return 1;
}
```

An app can't list a folder yet, so number the levels, or keep their names in a file of
their own. Save progress with `va_write_file("save.txt", ...)` (`files.write`): it lands in
the app's folder and stays when the app is updated. Don't save into `assets`: an update
replaces what came with the package.

## Score, menus and text

Text over the picture: `va_text`. Text beside it, buttons and menus: elements in `ui.vsh`,
which look like the rest of VEILOS and are less work. Set a script variable for each thing
that changes ([ui.md](ui.md#handlers-and-talking-to-the-program)); the templates show their
score that way. A title screen or a "Game over" box is a column over the canvas, with
`visible: over` ([pages](ui.md#recipes)).

## Speed

- Drawing is done by the processor, into your own memory, and `va_show` copies the
  picture. The time goes with the number of pixels: for a large window, draw a smaller
  picture (say 320 by 200) into a canvas of your own and `va_sprite` it with `scale` 2 or 3.
- `veilpack build` optimises (`-O2`, `--release`). `--debug` builds are much slower.
- A canvas may have up to 4 million pixels (all of an app's canvases together).
- For heavy work, spread it over the processors: `veil_crew_for_each`, or
  `veil::crew::for_each` ([an example](../tests/crew_bench)).
- Don't allocate memory in every step; keep buffers.

## What a game can't do yet

Sound, gamepads, the graphics processor, key releases, mouse capture. The whole list, with
what to do instead, is in [limits.md](limits.md).
