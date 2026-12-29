// =============================================================
//  The Terminal's window (NATIVE_ABI_DESIGN.md §6)
//
//  Everything round the text comes from this file. The Terminal
//  itself runs what is typed and draws the text in the canvas
//  "screen"; if this file is missing or broken, the plain terminal
//  window opens instead.
//
//  To change it, don't edit this file (updates replace it): write
//      /home/<you>/apps/org.veilos.terminal.vsh
//  which loads after it. `set APP_THEME` and `set APP_OPTIONS` there
//  change only the keys they name; example_override.vsh, next to this
//  file, is one to start from. APPUI RELOAD terminal loads it again
//  without closing anything.
//
//  What the Terminal keeps up to date:
//      tabs     a list of { title, active }; on_event tabs_changed
//      split    how many terminals are side by side in this tab
//      wrap     long lines go on in the next row
//      zoom     the text size, in percent
//  What it does when asked: emit("new_tab"), emit("close_tab", n),
//  emit("select_tab", n) (n counts from 0), emit("split"),
//  emit("close_pane"), emit("wrap"), emit("zoom_in"),
//  emit("zoom_out"), emit("zoom_reset").
// =============================================================

var tabs:  list = [];
var split: int  = 1;
var wrap:  bool = true;
var zoom:  int  = 100;

// The Terminal's choices, and what they are unless changed. Wrapping
// and the text size are kept when they are changed in the window.
set APP_OPTIONS = {
    wrap:        true,
    zoom:        100,
    cursor:      "bar",     // "bar", "block" or "underline"
    open_in:     "tab",     // "tab", or "window": one for each terminal
    scroll_rows: 3,
    // font:   "a monospaced family in /FONTS",
    // colors: { background, text, prompt, input, cursor, selection },
};

// -- Bases ----------------------------------------------------

var Text: element = {
    color:         THEME[foreground],
    font_family:   THEME[font_family],
    font_size:     THEME[font_size],
    border_radius: THEME[border_radius],
};

var Tool: element.button = {
    ...Text,
    size:             (30, 26),
    background:       TRANSPARENT,
    border_thickness: 1,
    border:           if(THEME[high_contrast] == true, THEME[foreground], TRANSPARENT),
    cursor:           "pointer",
};

// -- The window -----------------------------------------------

var Root: element.column = {
    size:       ("100%", "100%"),
    background: THEME[background],
    flow:       { axis: "vertical", justify: "start", align: "stretch", gap: 0 },
};

var Bar: element.row = {
    size:       ("100%", 36),
    background: THEME[surface_raised],
    flow: { axis: "horizontal", justify: "space_between", align: "center", gap: 8, padding: (0, 6) },
};

var TabStrip: element.row = {
    flow: { axis: "horizontal", justify: "start", align: "center", gap: 4 },
};

var Tools: element.row = {
    flow: { axis: "horizontal", justify: "end", align: "center", gap: 2 },
};

var Tab: element.row = {
    border_radius: THEME[border_radius],
    background:    if(tab_active, THEME[background], TRANSPARENT),
    flow: { axis: "horizontal", justify: "start", align: "center", gap: 0 },
};

var TabName: element.button = {
    ...Text,
    size:       ("auto", 26),
    min_width:  28,
    max_width:  170,
    padding:    (0, 4, 0, 10),
    background: TRANSPARENT,
    color:      if(tab_active, THEME[foreground], THEME[foreground_dim]),
    label:      tab_title,
    text_align: "left",
    cursor:     "pointer",
    on_click:   handle_tab,
};

var TabClose: element.button = {
    ...Text,
    size:       (22, 22),
    background: TRANSPARENT,
    color:      THEME[foreground_dim],
    label:      "×",
    cursor:     "pointer",
    on_click:   handle_tab_close,
};

var NewTab:  element.button = { ...Tool, label: "+", on_click: { emit("new_tab"); } };
var Split:   element.button = { ...Tool, size: (52, 26), label: "Split", on_click: { emit("split"); } };
var Wrap:    element.button = {
    ...Tool,
    size:       (56, 26),
    label:      "Wrap",
    background: if(wrap, THEME[accent], TRANSPARENT),
    color:      if(wrap, THEME[on_accent], THEME[foreground_dim]),
    on_click:   { emit("wrap"); },
};
var ZoomOut: element.button = { ...Tool, label: "-", on_click: { emit("zoom_out"); } };
var ZoomNow: element.button = { ...Tool, size: (52, 26), label: "{zoom}%", on_click: { emit("zoom_reset"); } };
var ZoomIn:  element.button = { ...Tool, label: "+", on_click: { emit("zoom_in"); } };

var Screen: element.canvas = {
    size: ("100%", "100% - 36"),
};

// -- What happens ---------------------------------------------

var strip:    element_ref;
var tab_refs: list = [];

function handle_tab(self) {
    emit("select_tab", self[tab_index]);
}

function handle_tab_close(self) {
    emit("close_tab", self[tab_index]);
}

// The tabs are made again whenever one opens, closes, or changes its
// name, and when another is chosen.
function show_tabs() {
    for ref in tab_refs {
        destroy(ref);
    }
    tab_refs = [];
    var n: int = 0;
    for t in tabs {
        var tab: element_ref = add element.row(Tab, parent: strip, tab_active: t.active);
        add element.button(TabName, parent: tab, tab_index: n, tab_title: t.title, tab_active: t.active);
        add element.button(TabClose, parent: tab, tab_index: n);
        tab_refs.append(tab);
        n = n + 1;
    }
    var more: element_ref = add element.button(NewTab, parent: strip, id: "new_tab");
    tab_refs.append(more);
}

on_event tabs_changed {
    show_tabs();
}

on_event start {
    var root: element_ref = add element.column(Root, position: (0, 0, 0));
    var bar:  element_ref = add element.row(Bar, parent: root, id: "bar");
    strip = add element.row(TabStrip, parent: bar, id: "tabs");
    var tools: element_ref = add element.row(Tools, parent: bar, id: "tools");
    add element.button(Split,   parent: tools, id: "split");
    add element.button(Wrap,    parent: tools, id: "wrap");
    add element.button(ZoomOut, parent: tools, id: "zoom_out");
    add element.button(ZoomNow, parent: tools, id: "zoom");
    add element.button(ZoomIn,  parent: tools, id: "zoom_in");
    add element.canvas(Screen, parent: root, id: "screen");
    show_tabs();
}
