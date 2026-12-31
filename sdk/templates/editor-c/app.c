/* A small text editor for VEILOS, with coloured code: a start for an IDE, a
 * notes app or anything else that needs more than one line of text (VEILOS
 * has no multi-line text element, so the program draws the text itself).
 *
 * The file is one run of bytes, `text`, with the caret as an offset into it.
 * `on_key` changes them, `draw` shows the lines that are in sight.
 *
 * What it doesn't do, and what VEILOS can't do yet (a folder's list, the
 * clipboard, running a program): sdk/docs/limits.md. */
#include "veil_app.h"
#include <ctype.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static VeilHandle win;
static VaCanvas canvas;

static char *text;         /* `length` bytes and a NUL */
static size_t length, room;
static size_t caret;       /* a byte's offset, 0 to length */
static int wanted_column = -1; /* where up and down aim for; -1: the caret's own */
static int top_line, left_column;
static int changed;
static char path[256];

#define TAB 4
#define MARGIN (5 * VA_CHAR_W + 8) /* the line numbers */
#define LINE_H (VA_CHAR_H + 2)

/* ---------- the text ---------- */

static int is_continuation(char c) { return ((unsigned char)c & 0xc0) == 0x80; }

/* The offsets of the characters beside `at` (UTF-8: one to four bytes). */
static size_t before(size_t at) {
    if (at) at--;
    while (at && is_continuation(text[at])) at--;
    return at;
}
static size_t after(size_t at) {
    if (at < length) at++;
    while (at < length && is_continuation(text[at])) at++;
    return at;
}

static size_t line_start(size_t at) {
    while (at && text[at - 1] != '\n') at--;
    return at;
}
static size_t line_end(size_t at) {
    while (at < length && text[at] != '\n') at++;
    return at;
}
static int line_of(size_t at) {
    int n = 0;
    for (size_t i = 0; i < at; i++) n += text[i] == '\n';
    return n;
}

/* The column after character `c` at column `column`. */
static int next_column(int column, char c) { return c == '\t' ? (column / TAB + 1) * TAB : column + 1; }

static int column_of(size_t at) {
    int column = 0;
    for (size_t i = line_start(at); i < at; i = after(i)) column = next_column(column, text[i]);
    return column;
}
/* The character nearest `column` in the line that starts at `start`. */
static size_t at_column(size_t start, int column) {
    size_t i = start, end = line_end(start);
    for (int c = 0; i < end; i = after(i)) {
        int next = next_column(c, text[i]);
        if (next > column) break;
        c = next;
    }
    return i;
}

/* Replaces the bytes from `from` to `to` with `n` others. */
static void replace(size_t from, size_t to, const char *with, size_t n) {
    size_t new_length = length - (to - from) + n;
    if (new_length + 1 > room) {
        size_t more = new_length * 2 + 1024;
        char *bigger = realloc(text, more);
        if (!bigger) {
            va_set_text(win, "status", "No memory for that.");
            return;
        }
        text = bigger;
        room = more;
    }
    memmove(text + from + n, text + to, length - to);
    memcpy(text + from, with, n);
    length = new_length;
    text[length] = 0;
    caret = from + n;
    changed = 1;
}

/* ---------- files ---------- */

static void status(const char *what, VeilStatus s) {
    if (s < 0) va_set_textf(win, "status", "%s %s: %s", what, path, va_error(s));
    else va_set_textf(win, "status", "%s %s", what, path);
}

static void open_file(void) {
    size_t n;
    char *data = va_read_file(path, &n);
    if (!data) {
        status("Couldn't open", veil_last_error());
        return;
    }
    /* Windows line ends become plain ones. */
    size_t kept = 0;
    for (size_t i = 0; i < n; i++)
        if (data[i] != '\r') data[kept++] = data[i];
    replace(0, length, data, kept);
    free(data);
    caret = 0;
    top_line = left_column = 0;
    changed = 0;
    status("Opened", 0);
}

static void save_file(void) {
    if (!path[0]) {
        va_set_text(win, "status", "Type a file name first, for example notes.txt");
        return;
    }
    VeilStatus s = va_write_file(path, text, length);
    if (s >= 0) changed = 0;
    status(s < 0 ? "Couldn't save" : "Saved", s);
}

/* ---------- the picture ---------- */

enum { PLAIN = 0xffd8dee9, KEYWORD = 0xff81a1f1, STRING = 0xffa3be8c, COMMENT = 0xff7b88a1, NUMBER = 0xffe0a97c };

static int is_keyword(const char *word, size_t n) {
    /* C, Rust and VSH together. */
    static const char *const words[] = {
        "and", "as", "bool", "break", "case", "char", "const", "continue", "default", "do", "double", "else", "enum",
        "extern", "false", "float", "fn", "for", "function", "if", "impl", "import", "in", "int", "let", "long", "loop",
        "match", "mod", "mut", "not", "on_event", "or", "pub", "return", "set", "short", "sizeof", "static", "string",
        "struct", "switch", "true", "typedef", "unsigned", "use", "var", "void", "while",
    };
    for (size_t i = 0; i < sizeof words / sizeof *words; i++)
        if (strlen(words[i]) == n && !memcmp(words[i], word, n)) return 1;
    return word[0] == '#';
}

/* The end of the word, string, comment or single character at `at`, and its
 * colour. */
static size_t token(size_t at, uint32_t *color) {
    size_t i = at;
    char c = text[at];
    *color = PLAIN;
    if (c == '/' && text[at + 1] == '/') {
        *color = COMMENT;
        return line_end(at);
    }
    if (c == '/' && text[at + 1] == '*') {
        *color = COMMENT;
        char *end = strstr(text + at + 2, "*/");
        return end ? (size_t)(end - text) + 2 : length;
    }
    if (c == '"') {
        *color = STRING;
        for (i++; i < length && text[i] != '\n'; i++) {
            if (text[i] == '\\' && i + 1 < length) i++;
            else if (text[i] == '"') return i + 1;
        }
        return i;
    }
    if (isalpha(c) || c == '_' || c == '#') {
        for (i++; i < length && (isalnum(text[i]) || text[i] == '_'); i++) {}
        if (is_keyword(text + at, i - at)) *color = KEYWORD;
        return i;
    }
    if (isdigit(c)) {
        *color = NUMBER;
        for (; i < length && (isalnum(text[i]) || text[i] == '.'); i++) {}
        return i;
    }
    return after(at);
}

static int lines_shown(void) { return canvas.height / LINE_H > 0 ? canvas.height / LINE_H : 1; }

static void draw(void) {
    if (!canvas.width || !canvas.height) return;
    va_clear(&canvas, 0xff1b1e28);
    va_rect(&canvas, 0, 0, MARGIN - 4, canvas.height, 0xff20242f);

    int line = 0, column = 0, caret_line = line_of(caret), last = top_line + lines_shown();
    va_rect(&canvas, MARGIN - 4, (caret_line - top_line) * LINE_H, canvas.width, LINE_H, 0xff252a37);
    for (int n = top_line; n <= last; n++) {
        /* The numbers of the lines there are. */
        static int lines;
        if (n == top_line) lines = line_of(length) + 1;
        if (n < lines) va_textf(&canvas, 4, (n - top_line) * LINE_H + 1, 1, n == caret_line ? 0xffb0b8c8 : 0xff5a6377, "%4d", n + 1);
    }
    /* From the start each time, as a comment may have begun far above. */
    for (size_t at = 0; at < length && line <= last;) {
        uint32_t color;
        size_t end = token(at, &color);
        for (size_t i = at; i < end; i = after(i)) {
            if (text[i] == '\n') {
                line++;
                column = 0;
                continue;
            }
            int x = MARGIN + (column - left_column) * VA_CHAR_W;
            if (line >= top_line && line <= last && column >= left_column && x < canvas.width && text[i] != '\t')
                va_text_n(&canvas, x, (line - top_line) * LINE_H + 1, 1, color, text + i, after(i) - i);
            column = next_column(column, text[i]);
        }
        at = end;
    }
    va_rect(&canvas, MARGIN + (column_of(caret) - left_column) * VA_CHAR_W - 1, (caret_line - top_line) * LINE_H, 2, LINE_H, 0xffffffff);
    va_show(win, "text", &canvas);
    va_set_textf(win, "place", "%sLine %d, column %d", changed ? "Not saved   " : "", caret_line + 1, column_of(caret) + 1);
}

/* Scrolls so that the caret is in sight. */
static void follow_caret(void) {
    int line = line_of(caret), column = column_of(caret);
    int lines = lines_shown(), columns = (canvas.width - MARGIN) / VA_CHAR_W - 1;
    if (line < top_line) top_line = line;
    if (line >= top_line + lines) top_line = line - lines + 1;
    if (column < left_column) left_column = column;
    if (columns > 0 && column > left_column + columns) left_column = column - columns;
}

/* ---------- events ---------- */

static void move_lines(int by) {
    if (wanted_column < 0) wanted_column = column_of(caret);
    size_t at = line_start(caret);
    for (; by < 0 && at; by++) at = line_start(at - 1);
    for (; by > 0 && line_end(at) < length; by--) at = line_end(at) + 1;
    caret = at_column(at, wanted_column);
}

static void on_key(const VeilUiEvent *ev) {
    int vertical = 1;
    if (va_key(ev, "up")) move_lines(-1);
    else if (va_key(ev, "down")) move_lines(1);
    else if (va_key(ev, "page_up")) move_lines(1 - lines_shown());
    else if (va_key(ev, "page_down")) move_lines(lines_shown() - 1);
    else vertical = 0;
    if (vertical) return;
    wanted_column = -1;

    uint32_t c = va_char(ev);
    if (va_key(ev, "left")) caret = before(caret);
    else if (va_key(ev, "right")) caret = after(caret);
    else if (va_key(ev, "home")) caret = line_start(caret);
    else if (va_key(ev, "end")) caret = line_end(caret);
    else if (va_key(ev, "f2")) save_file();
    else if (va_key(ev, "backspace")) {
        size_t from = before(caret);
        if (from < caret) replace(from, caret, "", 0);
    } else if (va_key(ev, "delete")) {
        size_t to = after(caret), from = caret;
        if (to > from) replace(from, to, "", 0);
    } else if (c == '\n') {
        /* The new line starts where this one's text does. */
        char start[128] = "\n";
        size_t n = 1;
        for (size_t i = line_start(caret); i < caret && (text[i] == ' ' || text[i] == '\t') && n < sizeof start; i++) start[n++] = text[i];
        replace(caret, caret, start, n);
    } else if (c >= 32) {
        /* ev->text is the character as UTF-8. */
        replace(caret, caret, ev->text, ev->text_len);
    }
}

/* 0: the window was closed. */
static int on_event(VeilUiEvent *ev) {
    switch (ev->kind) {
    case VEIL_UI_EVENT_CLOSE:
        if (!changed) return 0;
        /* Once more closes it all the same. */
        changed = 0;
        va_set_text(win, "status", "Not saved. Close again to leave without saving.");
        return 1;
    case VEIL_UI_EVENT_CANVAS:
        va_resize(&canvas, (int)ev->width, (int)ev->height);
        break;
    case VEIL_UI_EVENT_KEY:
        on_key(ev);
        follow_caret();
        break;
    case VEIL_UI_EVENT_POINTER: {
        if (ev->int_value == VEIL_POINTER_RELEASE) break;
        int line = top_line + (ev->y > 0 ? ev->y : 0) / LINE_H, x = ev->x - MARGIN + VA_CHAR_W / 2;
        size_t at = 0;
        for (; line > 0 && line_end(at) < length; line--) at = line_end(at) + 1;
        caret = at_column(at, left_column + (x > 0 ? x / VA_CHAR_W : 0));
        wanted_column = -1;
        follow_caret();
        break;
    }
    case VEIL_UI_EVENT_FIELD:
        snprintf(path, sizeof path, "%s", va_text_of(ev));
        if (ev->int_value == VEIL_FIELD_SUBMITTED) open_file();
        break;
    case VEIL_UI_EVENT_EMIT:
        if (va_emitted(ev, "open")) open_file();
        else if (va_emitted(ev, "save")) save_file();
        else if (va_emitted(ev, "new")) {
            replace(0, length, "", 0);
            top_line = left_column = 0;
            changed = 0;
            va_set_text(win, "status", "A new file");
        }
        break;
    }
    return 1;
}

static int app_main(void) {
    static const char hello[] =
        "// Type here. F2 or Save writes the file named above;\n"
        "// Open, or Enter in the name, reads it.\n"
        "// A name without a folder is in this app's own folder.\n"
        "int main(void) {\n"
        "    printf(\"hello %d\\n\", 42);\n"
        "    return 0;\n"
        "}\n";
    win = va_open(0, 760, 520);
    if (!win) return 1;
    replace(0, 0, hello, sizeof hello - 1);
    caret = 0;
    changed = 0;
    snprintf(path, sizeof path, "hello.c");
    veil_ui_field_set(win, "path", 4, path, strlen(path));

    static VeilUiEvent ev;
    int got;
    while ((got = va_next(win, &ev, -1)) >= 0) {
        /* Everything that waits, then one picture: fast typing stays fast. */
        for (; got > 0; got = va_next(win, &ev, 0))
            if (!on_event(&ev)) {
                veil_ui_close(win);
                return 0;
            }
        draw();
    }
    return 0;
}

VEIL_APP_MAIN(app_main)
