// =============================================================
//  shape_demo's windows (step N4, NATIVE_ABI_DESIGN.md §6)
//
//  The app opens two windows, "Rounded" and "Masked"; both load
//  this file, and WINDOW_TITLE tells them apart.
//
//  - Rounded: 16 px corners, and a frame drawn here, not by the
//    desktop (WINDOW_FRAME = "script"): a title bar to drag it by
//    (drag_window) with its own minimize, maximize and close.
//  - Masked: the outline of mask.png, a disc with a hole. Where
//    the mask is clear the window isn't: the desktop shows through
//    and takes the clicks. Drag it by any part but its buttons.
//
//  The app counts the clicks each window emits and writes
//  `clicks` back (veil_ui_set).
//
//  system_frame_override.vsh, copied to the user's override
//  (/home/<user>/apps/org.veilos.tests.shape_demo.vsh), gives the
//  Rounded window the desktop's frame instead, with only its top
//  corners rounded: it loads after this file and before `start`,
//  so it sets `own_frame` to false and the WINDOW_* it wants.
// =============================================================

var clicks: int = 0;
// The Rounded window draws its own title bar (an override may say no).
var own_frame: bool = true;

set WINDOW_FRAME = "script";
if (WINDOW_TITLE == "Masked") {
    set WINDOW_SHAPE = { mask: "mask.png" };
} else {
    set WINDOW_SHAPE = { radius: 16 };
}

set APP_THEME = {
    accent:       #5b6ee1,
    accent_hover: #7182f0,
    accent_press: #4555bd,
    border_radius: 6,
};

var Text: element.label = {
    color:       THEME[foreground],
    font_family: THEME[font_family],
    font_size:   THEME[font_size],
};

var Action: element.button = {
    size:          (120, 32),
    background:    THEME[accent],
    color:         THEME[on_accent],
    font_family:   THEME[font_family],
    font_size:     THEME[font_size],
    border_radius: THEME[border_radius],
};

var Caption: element.button = {
    size:          (28, 24),
    background:    THEME[surface_sunken],
    color:         THEME[foreground],
    font_family:   THEME[font_family],
    font_size:     THEME[font_size],
    border_radius: 4,
};

// ---------- Rounded ----------

var Root: element.column = {
    size:       ("100%", "100%"),
    background: THEME[background],
    flow: { axis: "vertical", justify: "start", align: "stretch", gap: 0 },
};

var TitleBar: element.row = {
    size:        ("100%", 36),
    background:  THEME[titlebar],
    drag_window: true,
    flow: { axis: "horizontal", justify: "start", align: "center", gap: 6, padding: (0, 10, 0, 16) },
};

var TitleText: element.label = {
    ...Text,
    text:        "{WINDOW_TITLE}",
    color:       THEME[titlebar_text],
    font_weight: 600,
    size:        ("100% - 110", "auto"),
};

var MinButton: element.button = {
    ...Caption,
    label:    "-",
    on_click: { window_minimize(); },
};

var MaxButton: element.button = {
    ...Caption,
    label:    if(WINDOW_MAXIMIZED, "v", "^"),
    on_click: { window_maximize(); },
};

var CloseButton: element.button = {
    ...Caption,
    label:      "x",
    background: THEME[danger],
    color:      THEME[on_accent],
    on_click:   { window_close(); },
};

var Body: element.column = {
    size: ("100%", if(own_frame, "100% - 36", "100%")),
    flow: { axis: "vertical", justify: "center", align: "center", gap: 12 },
};

var Heading: element.label = {
    ...Text,
    text:        "Rounded corners, a frame of its own",
    font_size:   THEME[font_size] + 4,
    font_weight: 600,
};

var Count: element.label = {
    ...Text,
    text:  "Clicks: {format(int, clicks)}",
    color: THEME[foreground_dim],
};

var ClickMe: element.button = {
    ...Action,
    label:    "Click me",
    on_click: { emit("click"); },
};

// ---------- Masked ----------

var Disc: element.column = {
    size:        ("100%", "100%"),
    background:  THEME[accent],
    drag_window: true,
    flow: { axis: "vertical", justify: "center", align: "center", gap: 10 },
};

var DiscText: element.label = {
    ...Text,
    color: THEME[on_accent],
};

var DiscTitle: element.label = {
    ...DiscText,
    text:        "Masked window",
    font_size:   THEME[font_size] + 4,
    font_weight: 600,
};

var DiscCount: element.label = {
    ...DiscText,
    text: "Clicks: {format(int, clicks)}",
};

var DiscClick: element.button = {
    ...Action,
    background: THEME[background],
    color:      THEME[foreground],
    label:      "Click me",
    on_click:   { emit("click"); },
};

var DiscClose: element.button = {
    ...Action,
    size:       (80, 28),
    background: THEME[danger],
    color:      THEME[on_accent],
    label:      "Close",
    on_click:   { window_close(); },
};

on_event start {
    if (WINDOW_TITLE == "Masked") {
        var disc: element_ref = add element.column(Disc, position: (0, 0, 0));
        add element.label(DiscTitle, parent: disc);
        add element.label(DiscCount, parent: disc);
        add element.button(DiscClick, parent: disc, id: "click");
        add element.button(DiscClose, parent: disc, id: "close");
    } else {
        var root: element_ref = add element.column(Root, position: (0, 0, 0));
        if (own_frame) {
            var bar: element_ref = add element.row(TitleBar, parent: root);
            add element.label(TitleText, parent: bar);
            add element.button(MinButton, parent: bar, id: "min");
            add element.button(MaxButton, parent: bar, id: "max");
            add element.button(CloseButton, parent: bar, id: "close");
        }
        var body: element_ref = add element.column(Body, parent: root);
        add element.label(Heading, parent: body);
        add element.label(Count, parent: body);
        add element.button(ClickMe, parent: body, id: "click");
    }
}
