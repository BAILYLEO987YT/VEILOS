// The editor's window: a bar with the file's path and buttons, the canvases
// the program draws the folder and the text into, and a status line.

// The program writes these.
var status: string = "";
var place:  string = "";

var Root: element.column = {
    size:       ("100%", "100%"),
    background: THEME[background],
    flow: { axis: "vertical", justify: "start", align: "stretch", gap: 0 },
};

var Bar: element.row = {
    size:       ("100%", 44),
    background: THEME[surface_raised],
    flow: { axis: "horizontal", justify: "start", align: "center", gap: 8, padding: (10, 7) },
};

var Path: element.field = {
    size:             ("100% - 236", 30),
    background:       THEME[surface_sunken],
    color:            THEME[foreground],
    border:           THEME[border],
    border_thickness: 1,
    border_radius:    THEME[border_radius],
    font_size:        THEME[font_size],
    padding:          (8, 4),
    max_length:       250,
};

var Button: element.button = {
    size:          (70, 30),
    background:    THEME[accent],
    color:         THEME[on_accent],
    border_radius: THEME[border_radius],
    font_family:   THEME[font_family],
    font_size:     THEME[font_size],
    hover:         { background: THEME[accent_hover] },
};

var New:  element.button = { ...Button, label: "New",  on_click: { emit("new"); } };
var Open: element.button = { ...Button, label: "Open", on_click: { emit("open"); } };
var Save: element.button = { ...Button, label: "Save", on_click: { emit("save"); } };

var Main: element.row = {
    size: ("100%", "100% - 70"),
    flow: { axis: "horizontal", justify: "start", align: "stretch", gap: 0 },
};
var Files: element.canvas = { size: (190, "100%") };
var Text:  element.canvas = { size: ("100% - 190", "100%") };

var StatusBar: element.row = {
    size:       ("100%", 26),
    background: THEME[surface_raised],
    flow: { axis: "horizontal", justify: "space_between", align: "center", gap: 8, padding: (12, 3) },
};

var Small: element.label = {
    color:       THEME[foreground_dim],
    font_family: THEME[font_family],
    font_size:   THEME[font_size] - 1,
};

var Status: element.label = { ...Small, text: "{status}" };
var Place:  element.label = { ...Small, text: "{place}" };

on_event start {
    var root: element_ref = add element.column(Root, position: (0, 0, 0));
    var bar: element_ref = add element.row(Bar, parent: root);
    add element.field(Path, parent: bar, id: "path");
    add element.button(New,  parent: bar, id: "new");
    add element.button(Open, parent: bar, id: "open");
    add element.button(Save, parent: bar, id: "save");
    var main: element_ref = add element.row(Main, parent: root);
    add element.canvas(Files, parent: main, id: "files");
    add element.canvas(Text, parent: main, id: "text");
    var foot: element_ref = add element.row(StatusBar, parent: root);
    add element.label(Status, parent: foot);
    add element.label(Place, parent: foot);
}
