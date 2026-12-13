// =============================================================
//  ui_demo's window (step N3, NATIVE_ABI_DESIGN.md §6)
//
//  Everything in the window comes from this file: the app itself
//  only opens it, answers what the buttons emit, writes `count`
//  and `status`, and draws the canvas.
//
//  The user's override, /home/<user>/apps/org.veilos.tests.ui_demo.vsh,
//  loads after this file (example_override.vsh is one to start from):
//  its `set APP_THEME = {...}` adds to the one below, so it changes
//  only the keys it names. APPUI RELOAD ui_demo loads both again.
// =============================================================

// The app writes these (veil_ui_set); they start here.
var count:  int    = 0;
var status: string = "Click a button, or draw in the box.";

// The app's own look, over the system theme. THEME is the result.
set APP_THEME = {
    accent:        #3c9a6e,
    accent_hover:  #4cb482,
    accent_press:  #2e7a56,
    border_radius: 6,
};

var Text: element.label = {
    color:       THEME[foreground],
    font_family: THEME[font_family],
    font_size:   THEME[font_size],
    padding:     (2, 4),
};

var Action: element.button = {
    size:             (96, 30),
    background:       THEME[accent],
    color:            THEME[on_accent],
    font_family:      THEME[font_family],
    font_size:        THEME[font_size],
    border_radius:    THEME[border_radius],
    border_thickness: 1,
    border:           if(THEME[high_contrast] == true, THEME[foreground], TRANSPARENT),
    cursor:           "pointer",
};

var Root: element.column = {
    size:       ("100%", "100%"),
    background: THEME[background],
    flow: {
        axis:    "vertical",
        justify: "start",
        align:   "start",
        gap:     8,
        padding: (12, 12),
    },
};

var Title: element.label = {
    ...Text,
    text:        "VSH-defined window",
    font_size:   THEME[font_size] + 6,
    font_weight: 600,
};

var Count: element.label = {
    ...Text,
    text: "Count: {format(int, count)}",
};

var Status: element.label = {
    ...Text,
    text:  "{status}",
    color: THEME[foreground_dim],
};

var Buttons: element.row = {
    flow: { axis: "horizontal", justify: "start", align: "center", gap: 8 },
};

var AddOne: element.button = {
    ...Action,
    label:    "+1",
    on_click: { emit("add", 1); },
};

var AddTen: element.button = {
    ...Action,
    label:    "+10",
    on_click: { emit("add", 10); },
};

var Reset: element.button = {
    ...Action,
    label:    "Reset",
    on_click: { emit("reset"); },
};

var View: element.canvas = {
    size:             ("100%", "100% - 150"),
    border:           THEME[border],
    border_thickness: 1,
};

on_event start {
    var root: element_ref = add element.column(Root, position: (0, 0, 0));
    add element.label(Title, parent: root);
    add element.label(Count, parent: root);
    var buttons: element_ref = add element.row(Buttons, parent: root);
    add element.button(AddOne, parent: buttons, id: "add");
    add element.button(AddTen, parent: buttons, id: "add10");
    add element.button(Reset,  parent: buttons, id: "reset");
    add element.canvas(View, parent: root, id: "view");
    add element.label(Status, parent: root);
}
