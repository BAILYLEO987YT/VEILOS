/* Snake: a small game for VEILOS, to start your own from.
 *
 * Every game has the same shape: events in, a step of the world at a fixed
 * rate, a picture out. Here that is `on_event`, `step` and `draw`, called
 * from the loop in `app_main`. sdk/docs/games.md explains each part. */
#include "veil_app.h"
#include <stdio.h>
#include <stdlib.h>

#define COLS 24
#define ROWS 16
#define BEST_FILE "best.txt"

typedef struct { int x, y; } Cell;
typedef enum { READY, PLAYING, PAUSED, OVER } State;

static VeilHandle win;
static VaCanvas canvas;
/* Made from notes; va_load_sound("eat.wav") plays a file instead. */
static VaSound *eat_sound, *turn_sound, *over_sound;

static State state;
static Cell snake[COLS * ROWS]; /* snake[0] is the head */
static int length;
static Cell going, turns[2]; /* turns: pressed, not yet taken */
static int turn_count;
static Cell food;
static int score, best;

/* ---------- the world ---------- */

static int on_snake(Cell c) {
    for (int i = 0; i < length; i++)
        if (snake[i].x == c.x && snake[i].y == c.y) return 1;
    return 0;
}

static void place_food(void) {
    do {
        food.x = rand() % COLS;
        food.y = rand() % ROWS;
    } while (on_snake(food));
}

static void set_state(State s) {
    static const char *const messages[] = {
        "Arrows or WASD to start", "Space to pause", "Paused: space to go on", "Game over: space to play again",
    };
    state = s;
    va_set_text(win, "message", messages[s]);
}

static void new_game(void) {
    length = 4;
    for (int i = 0; i < length; i++) snake[i] = (Cell){ COLS / 2 - i, ROWS / 2 };
    going = (Cell){ 1, 0 };
    turn_count = 0;
    score = 0;
    va_set_int(win, "score", 0);
    place_food();
    set_state(READY);
}

static void game_over(void) {
    set_state(OVER);
    va_play(over_sound, 80);
    if (score > best) {
        best = score;
        va_set_int(win, "best", best);
        char text[16];
        int n = snprintf(text, sizeof text, "%d", best);
        VeilStatus s = va_write_file(BEST_FILE, text, (size_t)n);
        if (s < 0) printf("%s wasn't saved: %s\n", BEST_FILE, va_error(s));
    }
}

/* One move of the snake. */
static void step(void) {
    if (turn_count) {
        going = turns[0];
        turns[0] = turns[1];
        turn_count--;
    }
    Cell head = { snake[0].x + going.x, snake[0].y + going.y };
    if (head.x < 0 || head.y < 0 || head.x >= COLS || head.y >= ROWS || on_snake(head)) {
        game_over();
        return;
    }
    int ate = head.x == food.x && head.y == food.y;
    if (ate) length++;
    for (int i = length - 1; i > 0; i--) snake[i] = snake[i - 1];
    snake[0] = head;
    if (ate) {
        va_play(eat_sound, 70);
        va_set_int(win, "score", ++score);
        if (length == COLS * ROWS) game_over();
        else place_food();
    }
}

/* Milliseconds between moves: faster as the snake grows. */
static int step_ms(void) { return score < 30 ? 150 - score * 3 : 60; }

/* ---------- the picture ---------- */

static void draw(void) {
    if (!canvas.width || !canvas.height) return; /* no size yet */
    /* The largest square cell that fits, the board in the middle. */
    int cell = canvas.width / COLS < canvas.height / ROWS ? canvas.width / COLS : canvas.height / ROWS;
    if (cell < 2) return;
    int left = (canvas.width - cell * COLS) / 2, top = (canvas.height - cell * ROWS) / 2;

    va_clear(&canvas, VA_RGB(20, 20, 28));
    for (int y = 0; y < ROWS; y++)
        for (int x = 0; x < COLS; x++)
            va_rect(&canvas, left + x * cell, top + y * cell, cell, cell, (x + y) & 1 ? VA_RGB(30, 32, 44) : VA_RGB(34, 36, 50));

    va_circle(&canvas, left + food.x * cell + cell / 2, top + food.y * cell + cell / 2, cell * 2 / 5, VA_RGB(240, 90, 90));
    for (int i = length - 1; i >= 0; i--) {
        uint32_t color = i ? VA_RGB(70, 190, 120) : VA_RGB(120, 235, 160);
        va_rect(&canvas, left + snake[i].x * cell + 1, top + snake[i].y * cell + 1, cell - 2, cell - 2, color);
    }

    if (state != PLAYING) {
        const char *text = state == OVER ? "GAME OVER" : state == PAUSED ? "PAUSED" : "SNAKE";
        int scale = 3, chars = 0;
        while (text[chars]) chars++;
        va_rect(&canvas, 0, 0, canvas.width, canvas.height, VA_RGBA(0, 0, 0, 120));
        va_text(&canvas, (canvas.width - chars * VA_CHAR_W * scale) / 2, (canvas.height - VA_CHAR_H * scale) / 2, scale, VA_RGB(255, 255, 255), text);
    }
    va_show(win, "game", &canvas);
}

/* ---------- events ---------- */

static void turn(int x, int y) {
    Cell last = turn_count ? turns[turn_count - 1] : going;
    if (state == READY) set_state(PLAYING);
    if (state != PLAYING || turn_count == 2) return;
    /* Not back into itself, and nothing for a key held down. */
    if ((x && last.x) || (y && last.y)) return;
    turns[turn_count++] = (Cell){ x, y };
    va_play(turn_sound, 25);
}

/* 0: the window was closed. */
static int on_event(VeilUiEvent *ev) {
    switch (ev->kind) {
    case VEIL_UI_EVENT_CLOSE:
        return 0;
    case VEIL_UI_EVENT_CANVAS: /* it has a size, or a new one */
        if (!va_resize(&canvas, (int)ev->width, (int)ev->height)) printf("no memory for the canvas\n");
        break;
    case VEIL_UI_EVENT_KEY:
        if (va_key(ev, "left") || va_key(ev, "a")) turn(-1, 0);
        else if (va_key(ev, "right") || va_key(ev, "d")) turn(1, 0);
        else if (va_key(ev, "up") || va_key(ev, "w")) turn(0, -1);
        else if (va_key(ev, "down") || va_key(ev, "s")) turn(0, 1);
        else if (va_key(ev, " ") || va_key(ev, "enter")) {
            if (state == PLAYING) set_state(PAUSED);
            else if (state == OVER) new_game();
            else set_state(PLAYING);
        }
        break;
    case VEIL_UI_EVENT_POINTER: /* a click on the game */
        if (ev->int_value == VEIL_POINTER_PRESS && state == OVER) new_game();
        break;
    }
    return 1;
}

static int app_main(void) {
    win = va_open(0, 560, 440);
    if (!win) return 1;
    srand((unsigned)va_now_ms());
    eat_sound = va_tone(520, 1040, 110);
    turn_sound = va_tone(300, 280, 35);
    over_sound = va_tone(400, 70, 600);
    char *text = va_read_file(BEST_FILE, 0);
    if (text) {
        best = atoi(text);
        free(text);
    }
    va_set_int(win, "best", best);
    new_game();

    static VeilUiEvent ev;
    uint64_t next = va_now_ms();
    for (;;) {
        /* Sleep until an event or the next step, whichever is first. With
         * nothing moving there is no next step: wait for ever, so a paused
         * game uses no CPU. */
        uint64_t now = va_now_ms();
        int wait = state != PLAYING ? -1 : next > now ? (int)(next - now) : 0;
        int got = va_next(win, &ev, wait);
        if (got < 0 || (got && !on_event(&ev))) break;

        now = va_now_ms();
        if (state != PLAYING) {
            next = now + (uint64_t)step_ms();
        } else if (now >= next) {
            step();
            next += (uint64_t)step_ms();
            if (next < now) next = now; /* it was held up: don't race to catch up */
        } else if (got && (ev.kind == VEIL_UI_EVENT_KEY || ev.kind == VEIL_UI_EVENT_KEY_DOWN || ev.kind == VEIL_UI_EVENT_KEY_UP)) {
            continue; /* a turn shows with the next step */
        }
        draw();
    }
    veil_ui_close(win);
    return 0;
}

VEIL_APP_MAIN(app_main)
