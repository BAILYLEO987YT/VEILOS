// =============================================================
//  The File Manager's window, and the window programs open and save
//  files with (a browser's upload and download): one look for both.
//
//  Don't change this file: it's replaced when VEILOS is updated. Put your
//  changes in /home/<user>/apps/org.veilos.files.vsh, which is loaded after
//  this one: name only what you want different, such as
//
//      set APP_THEME = { accent: #c2603a, border_radius: 8 };
//      set APP_OPTIONS = { style: "windows", sidebar: false };
//      var Bar: element.row = { ...Bar, background: THEME[background] };
//
//  APP_OPTIONS:
//      style:   "unix" or "windows"
//      hidden:  true shows hidden files too: names that start with a
//               dot, and VEILOS's and programs' own in a home folder
//      sidebar: false leaves out the places at the side
//      icons:   which files have which icon, the first that fits:
//               [ { match: "*.log", icon: "script", color: #c2603a },
//                 { match: "*.psd", icon: "/home/me/icons/psd.png" },
//                 { kind: "audio", color: #8a5cd0 } ]
//
//  What the program draws itself are canvases: "files" (there must be one),
//  "places", "address", and "name" (the name of the file to open or save).
//  They can have any size and place, and any but "files" can be left out.
//  (Something with a size in percent and a minimum gets what the others in
//  its row or column leave: "files" and "address" are "100%".)
//
//  What a button can emit:
//      back, forward, up, refresh, new_folder
//      view    (switches details and icons; or emit("view", "icons"))
//      style   (switches Unix and Windows; or emit("style", "windows"))
//      hidden  (shows and leaves out hidden files)
//      ok, cancel, types   (when a program is choosing a file)
// =============================================================

// The program writes these.
var can_back:    bool   = false;
var can_forward: bool   = false;
var can_up:      bool   = false;
var can_new:     bool   = false;
var folder:      string = "";
var status:      string = "";
var icons_view:  bool   = false;   // big icons, not the details
var windows:     bool   = false;   // the Windows style
var sidebar:     bool   = true;    // there's room for it, and it's wanted
// A program is opening or saving a file.
var picking:     bool   = false;
var can_ok:      bool   = true;
var ok_label:    string = "Open";
var name_label:  string = "File name";
var type_label:  string = "";

// -----| looks |-----

// The words: in the font the files' names are drawn in.
var Words: element = {
    color:       THEME[foreground],
    font_family: if(THEME[font_family] == "default", "Poppins", THEME[font_family]),
    font_size:   THEME[font_size],
};

var Root: element.column = {
    size:       ("100%", "100%"),
    background: THEME[background],
    flow: { axis: "vertical", justify: "start", align: "stretch", gap: 0 },
};

var Bar: element.row = {
    size:       ("100%", 42),
    min_height: 42,
    background: THEME[surface_raised],
    flow: { axis: "horizontal", justify: "start", align: "center", gap: 6, padding: (0, 8) },
};

var Line: element.panel = {
    size:       ("100%", 1),
    min_height: 1,
    background: THEME[border],
};

// Back, Forward, Up.
var Tool: element.button = {
    ...Words,
    size:          (32, 28),
    min_width:     32,
    background:    TRANSPARENT,
    font_size:     THEME[font_size] + 2,
    border_radius: THEME[border_radius],
    cursor:        "pointer",
    hover:         { background: THEME[selection] },
};

// A button with words on it.
var Action: element.button = {
    ...Words,
    size:             (96, 28),
    min_width:        96,
    background:       THEME[background],
    border_radius:    THEME[border_radius],
    border:           THEME[border],
    border_thickness: 1,
    cursor:           "pointer",
    hover:            { border: THEME[accent] },
};

// One half of a switch.
var Choice: element.button = {
    ...Words,
    size:          (72, 22),
    min_width:     72,
    font_size:     THEME[font_size] - 1,
    border_radius: THEME[border_radius],
    cursor:        "pointer",
};

var Switch: element.row = {
    size:             (148, 26),
    min_width:        148,
    background:       THEME[background],
    border:           THEME[border],
    border_thickness: 1,
    border_radius:    THEME[border_radius],
    flow: { axis: "horizontal", justify: "center", align: "center", gap: 2 },
};

var Switches: element.row = {
    size:      (304, 26),
    min_width: 304,
    flow: { axis: "horizontal", justify: "end", align: "center", gap: 8 },
};

var Address: element.canvas = {
    size:      ("100%", 28),
    min_width: 80,
    cursor:    "text",
};

var Body: element.row = {
    size:       ("100%", "100%"),
    min_height: 80,
    flow: { axis: "horizontal", justify: "start", align: "stretch", gap: 0 },
};

var Places: element.canvas = {
    size:      (164, "100%"),
    min_width: 164,
    visible:   sidebar,
};

var Files: element.canvas = {
    size:      ("100%", "100%"),
    min_width: 80,
};

var Foot: element.row = {
    size:       ("100%", 34),
    min_height: 34,
    background: THEME[surface_raised],
    flow: { axis: "horizontal", justify: "space_between", align: "center", gap: 8, padding: (0, 8) },
};

var Status: element.label = {
    ...Words,
    text:        "{status}",
    color:       THEME[foreground_dim],
    padding:     (0, 4),
};

// A program's file: its name, the kinds listed, and the answer.
var Ask: element.row = {
    size:       ("100%", 42),
    min_height: 42,
    background: THEME[surface_raised],
    visible:    picking,
    flow: { axis: "horizontal", justify: "end", align: "center", gap: 8, padding: (0, 8) },
};

var AskLabel: element.label = {
    ...Words,
    text:        "{name_label}",
    padding:     (0, 4),
};

var Name: element.canvas = {
    size:      ("100%", 28),
    min_width: 80,
    cursor:    "text",
};

// -----| the window |-----

// (Those made from one above are inside the event, so they follow what your
// script made of it.)
on_event start {
    var Back:    element.button = { ...Tool, label: "←", on_click: { emit("back"); },
        color: if(can_back, THEME[foreground], THEME[text_disabled]) };
    var Forward: element.button = { ...Tool, label: "→", on_click: { emit("forward"); },
        color: if(can_forward, THEME[foreground], THEME[text_disabled]) };
    var Up:      element.button = { ...Tool, label: "↑", on_click: { emit("up"); },
        color: if(can_up, THEME[foreground], THEME[text_disabled]) };
    var NewFolder: element.button = { ...Action, label: "New folder", on_click: { emit("new_folder"); },
        color: if(can_new, THEME[foreground], THEME[text_disabled]) };

    var root: element_ref = add element.column(Root, position: (0, 0, 0));

    var bar: element_ref = add element.row(Bar, parent: root);
    add element.button(Back, parent: bar, id: "back");
    add element.button(Forward, parent: bar, id: "forward");
    add element.button(Up, parent: bar, id: "up");
    add element.canvas(Address, parent: bar, id: "address");
    add element.button(NewFolder, parent: bar, id: "new_folder");
    add element.panel(Line, parent: root);

    var body: element_ref = add element.row(Body, parent: root);
    add element.canvas(Places, parent: body, id: "places");
    add element.canvas(Files, parent: body, id: "files");
    add element.panel(Line, parent: root);

    var Types:  element.button = { ...Action, size: (190, 28), min_width: 120, label: "{type_label}",
        visible: type_label != "", on_click: { emit("types"); } };
    var Ok:     element.button = { ...Action, label: "{ok_label}", on_click: { emit("ok"); },
        background: if(can_ok, THEME[accent], THEME[background]),
        color: if(can_ok, THEME[on_accent], THEME[text_disabled]) };
    var Cancel: element.button = { ...Action, label: "Cancel", on_click: { emit("cancel"); } };

    var ask: element_ref = add element.row(Ask, parent: root);
    add element.label(AskLabel, parent: ask);
    add element.canvas(Name, parent: ask, id: "name");
    add element.button(Types, parent: ask, id: "types");
    add element.button(Ok, parent: ask, id: "ok");
    add element.button(Cancel, parent: ask, id: "cancel");

    // The switches: details or icons, and the Unix or the Windows style.
    var Details: element.button = { ...Choice, label: "Details", on_click: { emit("view", "details"); },
        background: if(icons_view, TRANSPARENT, THEME[accent]),
        color: if(icons_view, THEME[foreground], THEME[on_accent]) };
    var Icons:   element.button = { ...Choice, label: "Icons", on_click: { emit("view", "icons"); },
        background: if(icons_view, THEME[accent], TRANSPARENT),
        color: if(icons_view, THEME[on_accent], THEME[foreground]) };
    var Unix:    element.button = { ...Choice, label: "Unix", on_click: { emit("style", "unix"); },
        background: if(windows, TRANSPARENT, THEME[accent]),
        color: if(windows, THEME[foreground], THEME[on_accent]) };
    var Windows: element.button = { ...Choice, label: "Windows", on_click: { emit("style", "windows"); },
        background: if(windows, THEME[accent], TRANSPARENT),
        color: if(windows, THEME[on_accent], THEME[foreground]) };

    var foot: element_ref = add element.row(Foot, parent: root);
    add element.label(Status, parent: foot);
    var switches: element_ref = add element.row(Switches, parent: foot);
    var view: element_ref = add element.row(Switch, parent: switches);
    add element.button(Details, parent: view, id: "details");
    add element.button(Icons, parent: view, id: "icons");
    var style: element_ref = add element.row(Switch, parent: switches);
    add element.button(Unix, parent: style, id: "unix");
    add element.button(Windows, parent: style, id: "windows");
}
