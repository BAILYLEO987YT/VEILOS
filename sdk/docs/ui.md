# Windows: `ui.vsh`

A Native app doesn't draw its buttons and labels. It ships a script in **VSH**,
VEILOS's own language, that says what is in the window and how it looks. VSH is
used nowhere else, so don't guess at it from JavaScript, CSS or Python: this page
is all of it that apps use.

Check a script on your computer, and see it, with:

```
veilpack ui FOLDER --png window.png
```

- [A whole window](#a-whole-window)
- [The language](#the-language)
- [Elements](#elements)
- [Properties](#properties)
- [Layout](#layout)
- [Handlers, and talking to the program](#handlers-and-talking-to-the-program)
- [Colours and themes](#colours-and-themes)
- [Recipes](#recipes)
- [What goes wrong](#what-goes-wrong)

## A whole window

```vsh
// Variables. The program sets them; the window follows.
var name: string = "world";
var clicks: int = 0;

// Definitions: what an element looks like. Nothing is on screen yet.
var Root: element.column = {
    size:       ("100%", "100%"),
    background: THEME[background],
    flow:       { axis: "vertical", align: "start", gap: 10, padding: (14, 14) },
};

var Hello: element.label = {
    text:      "Hello, {name}! {format(int, clicks)} clicks",
    color:     THEME[foreground],
    font_size: 16,
};

var Press: element.button = {
    label:         "Press me",
    size:          (110, 32),
    background:    THEME[accent],
    color:         THEME[on_accent],
    border_radius: THEME[border_radius],
    hover:         { background: THEME[accent_hover] },
    on_click:      { emit("pressed"); },
};

// When the window opens: put elements in it.
on_event start {
    var root: element_ref = add element.column(Root, position: (0, 0, 0));
    add element.label(Hello, parent: root);
    add element.button(Press, parent: root, id: "press");
}
```

Three steps, always the same: **variables**, **definitions**, and an
**`on_event start`** that `add`s elements. A window without `on_event start` is
empty.

## The language

**Statements** end in `;` (it may be left out at a line's end). Comments are
`// ...` and `/* ... */`.

**Variables:** `var name: type = value;`, then `name = value;`. Assigning to a
name never declared is an error. Types: `int`, `float`, `string`, `bool`,
`color`, `list`, `object`, `element.KIND` (a definition), `element_ref` (an
element on screen).

**Values**

| | |
|---|---|
| Numbers | `42`, `-3`, `0.5` |
| Text | `"hi"`, with `\"`, `\\`, `\n`, `\t`, and `\{` `\}` for plain braces |
| Text with values in it | `"Score {format(int, score)}"`: anything in `{ }` is worked out |
| True and false | `true`, `false` |
| Colours | `#3c7dd9`, or `#3c7dd980` with opacity; `TRANSPARENT` |
| Lists | `["a", "b"]`, or `(10, 20)` for sizes and the like |
| Objects | `{ width: 3, name: "x" }`, read as `thing[width]` |

**Operators:** `+ - * / %`, `== != < <= > >=`, `and` `or` `not`. `+` with a
string on either side joins text. There is **no** `+=`, `++`, `&&`, `||`, `!` or
`? :`.

**Choosing a value:** `if(condition, a, b)`.

**Statements in handlers and functions**

```vsh
function describe(n) {
    if n == 0 { return "none"; }
    else if n < 10 { return "a few"; }
    else { return "many"; }
}

function total(items) {
    var sum: int = 0;
    for x in items { sum = sum + x; }
    return sum;
}

var L: element.label = { text: "{describe(total([1, 2, 3]))}" };
on_event start { add element.label(L); }
```

`for x in list` goes through a list (or an object's keys); `break` and
`continue` work. There is **no `while` and no `range`**: anything that needs them
belongs in the program. Functions, `on_event` and `import` go at the top level
only.

**Lists:** `list[0]`, `list[-1]` (the last), `list.append(x)`,
`list.remove(...)`, `list.clear()`, `list.len`, `list.contains(x)`.
**Strings:** `text.len`. **Objects:** `thing[key]`, `thing.has("key")`; a key that
isn't there is `none`.

**Built in**

| | |
|---|---|
| `format(int, x)`, `format(float, x, 2)`, `format(string, x)` | A value as text; 2 is the decimals |
| `len(x)` | How many items or characters |
| `time("%H:%M")` | The time as text, kept up to date in a property. `%H %M %S %I %p %d %m %a %b %y %Y %%` |
| `emit("name", value)` | Tell the program ([below](#handlers-and-talking-to-the-program)) |
| `destroy(ref)` | Take an element, and what is in it, off the window |
| `notify("title", "text")` | A notification (`ui.notify` in `veil.toml`) |
| `print(x)` | To the kernel log, and to `veilpack ui`'s output |
| `window_close()`, `window_minimize()`, `window_maximize()` | The window's own buttons, for a frame you draw |

**More files:** `import "colors.vsh";` reads another script from the app's folder.

## Elements

`add element.KIND(Definition, parent: ref, id: "name");` puts one on the window
and gives back a ref. After the definition, every argument is `name: value`.
Without `parent` it goes straight in the window. `id` is the name the program
knows it by.

| Kind | What it is | It shows |
|---|---|---|
| `panel` | A box | `background`, `border`, whatever you put in it |
| `row` | A box that puts what is in it side by side | the same |
| `column` | A box that puts what is in it one under another; can `scroll` | the same |
| `button` | Text to click | `label`, `icon` |
| `label` | Text | `text`, `icon`. One line, unless `wrap: true` |
| `field` | One line the user types in. Needs an `id` | its text is the user's; the program gets each change |
| `canvas` | Pixels the program draws. Needs an `id` | what `va_show` or `Canvas::show` gave it |
| `divider` | A line | `background`; give it a `size` such as `("100%", 1)` |
| `icon` | A drawing | `icon`, `icon_color` |
| `menu` | A column that lies over the rest | with `z: 10` and `on_dismiss` |

There is no checkbox, slider, list, image or multi-line text box: they are made
from these ([recipes](#recipes)), and pictures and long text go in a `canvas`.

**Extra arguments become names the definition can use.** One definition can make a
list of different things:

```vsh
var Root: element.column = { size: ("100%", "100%"), background: THEME[background], flow: { axis: "vertical", gap: 4, padding: 8 } };
var Item: element.button = {
    label:      "{title}",
    size:       ("100%", 28),
    text_align: "left",
    padding:    (4, 10),
    color:      THEME[foreground],
    background: if(n % 2 == 0, THEME[surface_raised], TRANSPARENT),
    on_click:   { emit("open", self[n]); },
};
on_event start {
    var root: element_ref = add element.column(Root, position: (0, 0, 0));
    var n: int = 0;
    for t in ["One", "Two", "Three"] {
        add element.button(Item, parent: root, title: t, n: n);
        n = n + 1;
    }
}
```

In a handler, read the element's own values with `self[n]`; the bare name isn't
known there. A ref also gives `ref[x]`, `ref[y]`, `ref[width]`, `ref[height]` and
`ref[hovered]`.

**Share a look** with `...`: `var Big: element.label = { ...Text, font_size: 24 };`
takes everything in `Text` and changes one thing. `var Base: element = { ... };`
can be spread into any kind.

## Properties

**These follow variables**: written with a variable in them, they change when it
does. They may also go in `hover: { ... }` and `pressed: { ... }`.

| Property | Values | If left out |
|---|---|---|
| `text`, `label` | text | empty |
| `background` | a colour, or a gradient: `{ stops: [#112233, #445566], angle: 90 }` or `{ stops: [...], radial: true }` | none |
| `color` | the text's colour | near white |
| `border` | a colour; needs `border_thickness` | none |
| `border_radius` | 0 to 512 | 0 |
| `visible` | `true`, `false` (it keeps no room) | `true` |
| `opacity` | 0.0 to 1.0 | 1.0 |
| `font_size` | 1 to 256 | 14 |
| `font_family` | `"default"`, `"Cascadia Mono"` (fixed width) | default |
| `font_weight` | 400 normal, 600 bold; the default font has one weight, so it looks the same for now | 400 |
| `icon` | an SVG path on a 24 by 24 grid: `"M4 12h16M12 4v16"` is a plus | none |
| `icon_color` | a colour | `color` |
| `icon_stroke` | 0 to 12; 0 fills the shape | 1.8 |

**These are fixed when the element is added.** To change one, `destroy` the
element and `add` it again.

| Property | Values |
|---|---|
| `size` | `(width, height)`, each a [length](#layout) |
| `min_width`, `max_width`, `min_height`, `max_height` | pixels |
| `padding`, `border_thickness` | one number, `(top and bottom, left and right)`, or `(top, right, bottom, left)` |
| `flow` | how it lays out what is in it ([below](#layout)) |
| `position` | `(x, y)` or `(x, y, z)`: its place in its parent, out of the flow |
| `anchor` | where in the parent `position` counts from, `(horizontal, vertical)`: `("right", "bottom")` with `position: (10, 10)` is 10 pixels in from that corner; `"center"` with `position: (0, 0)` is the exact middle |
| `z` | higher is in front |
| `text_align` | `"left"`, `"center"`, `"right"` |
| `wrap` | `true`: a label breaks into lines. Runs of spaces become one, so not for code |
| `scroll` | `true`: a column taller than its box scrolls. Leave 14 pixels of padding on the right for the bar |
| `shadow` | `(x, y, blur, colour)` or `(x, y, blur, spread, colour)` |
| `rotation` | degrees |
| `icon_size`, `icon_gap` | pixels; 18 and 8 |
| `font_features` | `"tnum"`: digits of one width, for clocks and counters |
| `max_length` | a field's longest text, 1 to 256; 128 |
| `secure` | a field shows dots, for passwords |
| `private` | left out of screenshots (with the `sec.input` grant) |
| `drag_window` | dragging it moves the window |

An unknown property is an error, so a typo doesn't pass. A bad colour shows as
magenta and bad text as `?`.

## Layout

A **length** is pixels (`120`), a share of the parent (`"50%"`), a share less some
pixels (`"100% - 32"`), or `"auto"`: as big as what is in it (the default).

`row` and `column` place what is in them by their `flow`:

```
flow: {
    axis:    "vertical",     // for a column; "horizontal" for a row
    justify: "start",        // along: start, center, end, space_between, space_around, space_evenly
    align:   "stretch",      // across: start, center, end, stretch
    gap:     8,              // between them
    padding: (12, 10),       // around them: top and bottom, left and right
},
```

- **Always write the `axis`.** A VEILOS from before 2027 lays a `flow` without one out
  sideways, even in a column, and the rest ends up outside the window. `align` is
  `"start"` unless you give it.
- Give the outermost element `size: ("100%", "100%")` and `position: (0, 0, 0)`:
  it then fills the window at any size. Windows are often tiled, so yours
  won't always be the size it asked for. Try it: `--size 500x320`.
- "The rest of the space" is `"100% - N"`, where N is what the others and the gaps
  take: a 24 pixel bar and a gap of 8 leave `"100% - 32"`.
- For equal columns in a row, use percentages a little under the whole:
  `"49%"` twice, with `justify: "space_between"`.
- `position` takes an element out of the flow. It is for things that lie over
  others, not for ordinary layout.

## Handlers, and talking to the program

`on_click`, `on_hover_enter`, `on_hover_leave`, and for menus `on_dismiss` (a
click outside, or Esc) take a block:

```vsh
var open: bool = false;
var B: element.button = { label: "Menu", size: (80, 30), on_click: { open = not open; emit("menu", open); } };
on_event start { add element.button(B, id: "menu"); }
```

**From script to program:** `emit("name")` or `emit("name", value)` with an int,
float, bool or string. The program gets it as an event:

| C | Rust |
|---|---|
| `if (va_emitted(&ev, "menu")) use(ev.int_value);` | `Event::Emit { name, value }` |

**From program to script:** the program sets a variable that the script declared at
the top level, and every property that reads it updates:

| C | Rust |
|---|---|
| `va_set_int(win, "score", 12);` | `win.set("score", Value::Int(12))` |
| `va_set_text(win, "name", "Ann");` | `win.set("name", Value::Str("Ann"))` |

A variable can be an int, float, bool or string of up to 64 KB. Lists can't be
sent: use a string per row, or a canvas ([recipes](#recipes)).

**Other events the program gets:**

| Event | When | C fields |
|---|---|---|
| `CLOSE` | The close button. The program decides: leave its loop, or not. If it doesn't read events, a second click ends it | |
| `CANVAS` | A canvas has a size, at the start and whenever it changes. Draw then | `name`, `width`, `height` |
| `POINTER` | The left button pressed, moved while down, or released on a canvas | `name`, `int_value` (`VEIL_POINTER_PRESS`, `_DRAG`, `_RELEASE`), `x`, `y` |
| `KEY` | A key, when no field or button has the keyboard | `va_char(&ev)`, `va_key(&ev, "left")` |
| `FIELD` | A field's text changed, or Enter was pressed in it | `name`, `va_text_of(&ev)`, `int_value` (`VEIL_FIELD_CHANGED`, `_SUBMITTED`) |
| `ERROR` | A script error | `text`; `va_next` prints it |
| `RELOADED` | `APPUI RELOAD`: draw canvases again | |

**Who has the keyboard?** A field that was clicked takes what is typed. A button
that was clicked, or reached with Tab, takes Enter, Space and the arrows. A click
on a canvas or an empty part of the window gives keys back to the program, and so
does Esc in a field. Tab always moves between elements: the program never sees it.

## Colours and themes

`THEME[key]` is the system's look, and changes when the user picks another theme.
Use it for everything that isn't your app's own style:

`background`, `foreground` (text), `foreground_dim` (lesser text), `text_disabled`,
`surface_raised` (cards, bars), `surface_sunken` (fields), `border`, `accent`,
`accent_hover`, `accent_press`, `on_accent` (text on the accent), `selection`,
`danger`, `warning`, `success`, `titlebar`, `titlebar_text`, `border_radius`,
`font_family`, `font_size`. `THEME[high_contrast]` is `true` in high contrast
themes.

To give the app its own colours and keep the rest of the user's theme:

```
set APP_THEME = { accent: #e0559a, accent_hover: #ee6fae, border_radius: 10 };
```

The window's frame follows it too. The system gives a window round corners and a
shadow, and square corners while it is tiled. An app can also set `WINDOW_SHAPE`
(`{ radius: 12 }`, `{ radii: [12, 12, 0, 0] }`, `{ mask: "assets/shape.png" }`) and
`WINDOW_FRAME` (`"system"`, or `"none"` to draw its own title bar with
`drag_window` and `window_close()`: square unless it sets a shape;
[`tests/shape_demo`](../tests/shape_demo) does both). `WINDOW_TITLE` and
`WINDOW_MAXIMIZED` can be read. `set` works for nothing else.

With `ui.user_script` in `veil.toml`, people can restyle your window with a script
of their own, `/home/<user>/apps/<app id>.vsh`, loaded after yours.

## Recipes

**A checkbox**

```vsh
var sound: bool = true;
var Check: element.button = {
    label: "Sound", size: (110, 28), text_align: "left", color: THEME[foreground],
    icon: if(sound, "M4 4H20V20H4ZM7 12l4 4 6-8", "M4 4H20V20H4Z"),
    on_click: { sound = not sound; emit("sound", sound); },
};
on_event start { add element.button(Check, id: "sound"); }
```

**A bar that fills** (`progress` from 0.0 to 1.0). Sizes are fixed when an element is
added, so draw it in a small canvas, or show steps:

```vsh
var progress: float = 0.4;
var Bar: element.row = { size: (212, 12), flow: { axis: "horizontal", gap: 2 } };
var Step: element.panel = {
    size: (19, 12), border_radius: 2,
    background: if(progress * 10 > at, THEME[accent], THEME[surface_raised]),
};
on_event start {
    var bar: element_ref = add element.row(Bar);
    for i in [0, 1, 2, 3, 4, 5, 6, 7, 8, 9] { add element.panel(Step, parent: bar, at: i); }
}
```

**A list the program fills.** Add the most rows it shows, each with its own
variable, and hide the empty ones. For lists of any length use a canvas, as the
`editor-c` template does.

```vsh
var row0: string = "First";
var row1: string = "Second";
var row2: string = "";
var chosen: int = -1;
var Root: element.column = { size: ("100%", "100%"), background: THEME[background], flow: { axis: "vertical", gap: 2, padding: 8 } };
var Row: element.button = {
    size: ("100%", 26), text_align: "left", padding: (3, 8), color: THEME[foreground],
    hover: { background: THEME[surface_raised] },
};
function pick(n) { chosen = n; emit("pick", n); }
on_event start {
    var root: element_ref = add element.column(Root, position: (0, 0, 0));
    var R0: element.button = { ...Row, label: "{row0}", visible: row0 != "", on_click: { pick(0); } };
    var R1: element.button = { ...Row, label: "{row1}", visible: row1 != "", on_click: { pick(1); } };
    var R2: element.button = { ...Row, label: "{row2}", visible: row2 != "", on_click: { pick(2); } };
    add element.button(R0, parent: root);
    add element.button(R1, parent: root);
    add element.button(R2, parent: root);
}
```

**Pages** (or a dialog): give each its own column over the whole window, with
`visible: page == "settings"`, and set `page` in the buttons.

```vsh
var page: string = "home";
var Page: element.column = { size: ("100%", "100%"), background: THEME[background], flow: { axis: "vertical", align: "start", gap: 8, padding: 12 } };
var Home: element.column = { ...Page, visible: page == "home" };
var Settings: element.column = { ...Page, visible: page == "settings" };
var Go: element.button = { label: "{to}", size: (100, 30), background: THEME[accent], color: THEME[on_accent], on_click: { page = self[to]; } };
on_event start {
    var home: element_ref = add element.column(Home, position: (0, 0));
    var settings: element_ref = add element.column(Settings, position: (0, 0));
    add element.button(Go, parent: home, to: "settings", id: "go-settings");
    add element.button(Go, parent: settings, to: "home", id: "go-home");
}
```

**Something over the rest, in the middle** (a message on a game's canvas):

```vsh
var over: bool = true;
var Over: element.label = { text: "Game over", color: #ffffff, font_size: 24, visible: over };
on_event start { add element.label(Over, position: (0, 0, 1), anchor: "center"); }
```

**Text that is typed in:** a `field`, whose text the program gets as events. The
program can write it with `veil_ui_field_set` / `win.set_field`.

```vsh
var Name: element.field = {
    size: (220, 30), background: THEME[surface_sunken], color: THEME[foreground],
    border: THEME[border], border_thickness: 1, border_radius: 4,
};
on_event start { add element.field(Name, position: (10, 10), id: "name"); }
```

## What goes wrong

| What you see | Why |
|---|---|
| The window is empty | No `on_event start`, or the outer element has no size: give it `("100%", "100%")` |
| `undefined variable` in a handler | Use `self[name]` for an argument given to `add` |
| An element isn't there | It is outside the window: `veilpack ui` says so. A `flow` without `axis: "vertical"`, or `position` counted from another corner than you thought (`anchor`) |
| Magenta | A colour is wrong: often a `THEME` key that doesn't exist |
| Text is cut | A label is one line: `wrap: true`, or a wider `size` |
| A label with `wrap` lost its spaces | It joins runs of spaces. Show code or tables in a canvas |
| Setting a variable changes nothing | The name isn't exactly the script's, or the property is one of those fixed at `add` |
| Keys stop reaching the program | A button or field was clicked and has the keyboard: a click on the canvas gives it back |
| `step limit` | A handler did more than 500,000 steps: do the work in the program |
