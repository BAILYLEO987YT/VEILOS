// =============================================================
//  The Mesh Manager's window (src/userland/mesh_manager.rs)
//
//  Restyle it with /home/<you>/apps/org.veilos.mesh.vsh, which loads
//  after this file, then APPUI RELOAD mesh. For example:
//
//      set APP_THEME   = { accent: #d9622b, border_radius: 14 };
//      set APP_OPTIONS = {
//          card_radius: 0,          // square cards
//          line_width:  5,
//          hub_color:   #7a3fb0,
//      };
//
//  The map is painted by the app, in APP_THEME's colours. Its options:
//      controller_color hub_color member_color
//      line_color asleep_color unpaired_color
//      controller_radius hub_radius card_radius (0 to 64)
//      line_width (1 to 12)
//      every_link: true    every way between two PCs, not only the shape
//      plain: true         the plain window instead of this one
//
//  You can also replace any of the elements below by giving a var of
//  the same name in your file, or the whole window with your own
//  on_event start. It needs an element.canvas with the id "map".
// =============================================================

// The app writes these.
var status:     string = "";
var name:       string = "";
var about:      string = "";
var more:       string = "";
var role:       string = "";
var share:      string = "";
var gain:       string = "";
var sleep:      string = "";
var every_link: bool = false;
var moved:      bool = false;
var can_role:   bool = false;
var can_link:   bool = false;
var can_pair:   bool = false;
var can_wake:   bool = false;
var can_remove: bool = false;
var asking:     bool = false;
// The window is too narrow for the map and the panel: Details swaps them.
var compact:    bool = false;
var details:    bool = false;

var bar_height:  int = 52;
var side_width:  int = 256;

// ---------- pieces ----------

var Text: element.label = {
    color:       THEME[foreground],
    font_family: if(THEME[font_family] == "default", "Poppins", THEME[font_family]),
    font_size:   THEME[font_size],
};

var Dim: element.label = {
    ...Text,
    color: THEME[foreground_dim],
};

var Heading: element.label = {
    ...Text,
    font_weight: 600,
};

var Plain: element.button = {
    size:             (112, 32),
    background:       THEME[background],
    color:            THEME[foreground],
    font_family:      if(THEME[font_family] == "default", "Poppins", THEME[font_family]),
    font_size:        THEME[font_size],
    border:           THEME[border],
    border_thickness: 1,
    border_radius:    THEME[border_radius],
    cursor:           "pointer",
};

var Main: element.button = {
    ...Plain,
    background:  THEME[accent],
    color:       THEME[on_accent],
    border:      THEME[accent],
    font_weight: 600,
};

// One of several, lit when it's the one in force.
var Choice: element.button = {
    ...Plain,
    background: if(role == what, THEME[accent], THEME[background]),
    color:      if(role == what, THEME[on_accent], THEME[foreground]),
    label:      "{what}",
    on_click:   { emit("role", self[what]); },
};

// ---------- the window ----------

var Root: element.column = {
    size:       ("100%", "100%"),
    background: THEME[background],
    flow: { axis: "vertical", justify: "start", align: "stretch", gap: 0 },
};

var Bar: element.row = {
    size:       ("100%", bar_height),
    background: THEME[surface_raised],
    flow: { axis: "horizontal", justify: "start", align: "center", gap: 8, padding: (0, 12) },
};

var Middle: element.row = {
    size: ("100%", "100% - 104"),
    flow: { axis: "horizontal", justify: "start", align: "stretch", gap: 0 },
};

var Inner: element.row = {
    size: ("100%", "100%"),
    flow: { axis: "horizontal", justify: "start", align: "stretch", gap: 0 },
};

var Map: element.canvas = {
    size: ("100%", "100%"),
};

var MapBeside: element.canvas = {
    size: ("100% - 256", "100%"),
};

var Side: element.column = {
    size:       (side_width, "100%"),
    background: THEME[surface_raised],
    flow: { axis: "vertical", justify: "start", align: "start", gap: 8, padding: (14, 12) },
};

var Pair2: element.row = {
    flow: { axis: "horizontal", justify: "start", align: "center", gap: 8 },
};

var Find: element.button = {
    ...Main,
    size:     (92, 32),
    label:    "Find PCs",
    on_click: { emit("find"); },
};

var EveryLink: element.button = {
    ...Plain,
    size:       (92, 32),
    background: if(every_link, THEME[accent], THEME[background]),
    color:      if(every_link, THEME[on_accent], THEME[foreground]),
    label:      "Every link",
    on_click:   { emit("every_link"); },
};

var Tidy: element.button = {
    ...Plain,
    size:     (76, 32),
    visible:  moved,
    label:    "Tidy up",
    on_click: { emit("tidy"); },
};

var Details: element.button = {
    ...Plain,
    size:       (76, 32),
    visible:    compact,
    background: if(details, THEME[accent], THEME[background]),
    color:      if(details, THEME[on_accent], THEME[foreground]),
    label:      "Details",
    on_click:   { emit("details"); },
};

var Status: element.label = {
    ...Dim,
    text: "{status}",
};

var ZoomOut: element.button = { ...Plain, size: (32, 32), label: "-", on_click: { emit("zoom_out"); } };
var ZoomFit: element.button = { ...Plain, size: (48, 32), label: "Fit", on_click: { emit("fit"); } };
var ZoomIn:  element.button = { ...Plain, size: (32, 32), label: "+", on_click: { emit("zoom_in"); } };

var Name: element.label = {
    ...Heading,
    text:      "{name}",
    font_size: THEME[font_size] + 4,
    max_width: 232,
};

var About: element.label = { ...Dim, text: "{about}", max_width: 232 };
var More:  element.label = { ...Dim, text: "{more}", max_width: 232 };

var RoleHeading: element.label = { ...Heading, text: "Role", visible: can_role };
var RoleRow:     element.row   = { ...Pair2, visible: can_role };
var LinkHeading: element.label = { ...Heading, text: "Linked to", visible: can_link };

var Links: element.column = {
    visible: can_link,
    flow: { axis: "vertical", justify: "start", align: "start", gap: 6 },
};

var Link: element.button = {
    ...Plain,
    size:       (232, 32),
    background: if(on, THEME[accent], THEME[background]),
    color:      if(on, THEME[on_accent], THEME[foreground]),
    label:      "{to}",
    on_click:   { emit("link", self[hub]); },
};

var PairIt: element.button = {
    ...Main,
    size:     (232, 36),
    visible:  can_pair,
    label:    "Pair",
    on_click: { emit("pair"); },
};

var WakeIt: element.button = {
    ...Main,
    size:     (232, 36),
    visible:  can_wake,
    label:    "Wake",
    on_click: { emit("wake"); },
};

var Remove: element.button = {
    ...Plain,
    size:       (232, 32),
    visible:    can_remove,
    border:     THEME[danger],
    background: if(asking, THEME[danger], THEME[background]),
    label:      if(asking, "Press again to remove it", "Remove from the mesh"),
    on_click:   { emit("remove"); },
};

var Mine:  element.label  = { ...Heading, text: "This PC" };
var Share: element.button = { ...Plain, size: (132, 32), label: "{share}", on_click: { emit("share"); } };
var Gain:  element.button = { ...Plain, size: (132, 32), label: "{gain}", on_click: { emit("gain"); } };
var Sleep: element.button = { ...Plain, size: (132, 32), label: "{sleep}", on_click: { emit("sleep"); } };

var body:   element_ref;
var middle: element_ref;
var links_box: element_ref;
var link_buttons = [];
// What the middle shows: "beside" (the map and the panel), or, in a small
// window, "map" or "panel".
var shows: string = "beside";

// The panel, in one column or (in a small window) two.
function fill_panel(left, right) {
    add element.label(Name, parent: left);
    add element.label(About, parent: left);
    add element.label(More, parent: left);
    add element.button(PairIt, parent: left, id: "pair");
    add element.button(WakeIt, parent: left, id: "wake");
    if (shows == "panel") {
        fill_links(left);
    }
    add element.label(RoleHeading, parent: right);
    for pair in [["Controller", "Hub"], ["Compute", "Storage"], ["Delegate", "Tenant"]] {
        var row: element_ref = add element.row(RoleRow, parent: right);
        for what in pair {
            add element.button(Choice, parent: row, what: what);
        }
    }
    if (shows == "beside") {
        fill_links(right);
    }
    add element.button(Remove, parent: right, id: "remove");
}

function fill_links(box) {
    add element.label(LinkHeading, parent: box);
    links_box = add element.column(Links, parent: box);
}

function fill_middle() {
    if (shows == "map") {
        add element.canvas(Map, parent: middle, id: "map");
    }
    if (shows == "beside") {
        add element.canvas(MapBeside, parent: middle, id: "map");
        var side: element_ref = add element.column(Side, parent: middle);
        fill_panel(side, side);
    }
    if (shows == "panel") {
        var left: element_ref = add element.column(Side, parent: middle);
        var right: element_ref = add element.column(Side, parent: middle);
        fill_panel(left, right);
    }
}

on_event start {
    var root: element_ref = add element.column(Root, position: (0, 0, 0));

    var top: element_ref = add element.row(Bar, parent: root);
    add element.button(Find, parent: top, id: "find");
    add element.button(EveryLink, parent: top, id: "every_link");
    add element.button(ZoomOut, parent: top, id: "zoom_out");
    add element.button(ZoomFit, parent: top, id: "fit");
    add element.button(ZoomIn, parent: top, id: "zoom_in");
    add element.button(Tidy, parent: top, id: "tidy");
    add element.button(Details, parent: top, id: "details");
    add element.label(Status, parent: top);

    body = add element.row(Middle, parent: root);
    middle = add element.row(Inner, parent: body);
    fill_middle();

    var foot: element_ref = add element.row(Bar, parent: root);
    add element.label(Mine, parent: foot);
    add element.button(Share, parent: foot, id: "share");
    add element.button(Gain, parent: foot, id: "gain");
    add element.button(Sleep, parent: foot, id: "sleep");
}

// The app says when the window's width or Details changes what is shown.
on_event arrange(what) {
    shows = what;
    link_buttons = [];
    destroy(middle);
    middle = add element.row(Inner, parent: body);
    fill_middle();
}

// The Hubs changed: [{ hub, to, on }], the Controller first.
on_event hubs(list) {
    if (shows == "map") {
        return;
    }
    for b in link_buttons {
        destroy(b);
    }
    link_buttons = [];
    for h in list {
        link_buttons = link_buttons + [add element.button(Link, parent: links_box, hub: h["hub"], to: h["to"], on: h["on"])];
    }
}
