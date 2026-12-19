// =============================================================
//  The app's window. Everything in it comes from this file:
//  the program opens the window, answers what the buttons emit,
//  and writes the variables `count` and `status`.
//
//  APPUI RELOAD <app> in the terminal loads this file again
//  while the app runs. A user can restyle the window with an
//  override, /home/<user>/apps/<app id>.vsh, because the
//  manifest has ui.user_script.
// =============================================================

// The program writes these (veil_ui_set / Window::set).
var count:  int    = 0;
var status: string = "";

// The app's own look, over the system theme. THEME is the result.
set APP_THEME = {
    accent:        #3c7dd9,
    accent_hover:  #5591e6,
    accent_press:  #2c64b4,
    border_radius: 6,
};

var Text: element.label = {
    color:       THEME[foreground],
    font_family: THEME[font_family],
    font_size:   THEME[font_size],
    padding:     (2, 4),
};

var Action: element.button = {
    size:             (80, 30),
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
        gap:     10,
        padding: (14, 14),
    },
};

var Count: element.label = {
    ...Text,
    text:        "{format(int, count)}",
    font_size:   THEME[font_size] + 14,
    font_weight: 600,
};

var Status: element.label = {
    ...Text,
    text:  "{status}",
    color: THEME[foreground_dim],
};

var Buttons: element.row = {
    flow: { axis: "horizontal", justify: "start", align: "center", gap: 8 },
};

// emit(name, value) reaches the program as an event.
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

on_event start {
    var root: element_ref = add element.column(Root, position: (0, 0, 0));
    add element.label(Count, parent: root);
    var buttons: element_ref = add element.row(Buttons, parent: root);
    add element.button(AddOne, parent: buttons, id: "add");
    add element.button(AddTen, parent: buttons, id: "add10");
    add element.button(Reset,  parent: buttons, id: "reset");
    add element.label(Status, parent: root);
}
