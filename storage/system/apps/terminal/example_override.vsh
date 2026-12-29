// An example of restyling the Terminal. Copy it to your own folder
// (MKDIR only if you have no apps folder yet):
//     MKDIR /home/<you>/apps
//     CP /system/apps/terminal/example_override.vsh /home/<you>/apps/org.veilos.terminal.vsh
// change what you like, then APPUI RELOAD terminal.
//
// It loads after the Terminal's ui.vsh, so it wins, and changes only
// what it names. A mistake in it can't cost you the Terminal: you are
// told what is wrong, and it opens as shipped.

// The bar, the tabs, the buttons and the window's frame.
set APP_THEME = {
    background:     #1d1426,
    surface_raised: #2b1d3a,
    foreground:     #ffe9c7,
    foreground_dim: #b99ccf,
    accent:         #d9622b,
    accent_hover:   #ef7a44,
    accent_press:   #b04c1e,
    titlebar:       #3d2752,
    titlebar_text:  #ffe9c7,
    border:         #7d5a9e,
    border_radius:  10,
};

// The text, and how the Terminal behaves.
set APP_OPTIONS = {
    cursor: "block",
    colors: {
        background: #1d1426,
        text:       #ffe9c7,
        prompt:     #ef7a44,
        input:      #ffffff,
        cursor:     #ef7a44,
        selection:  #7d5a9e,
    },
    // open_in: "window",
    // scroll_rows: 5,
};

// Any definition can be replaced too, as long as its name is kept.
// Here Split says what it does.
var Split: element.button = {
    ...Tool,
    size:     (100, 26),
    label:    "Side by side",
    on_click: { emit("split"); },
};
