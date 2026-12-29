// An example of restyling Settings. Copy it to your own folder
// (MKDIR only if you have no apps folder yet):
//     MKDIR /home/<you>/apps
//     CP /system/apps/settings/example_override.vsh /home/<you>/apps/org.veilos.settings.vsh
// change what you like, then APPUI RELOAD settings.
//
// It loads after Settings' ui.vsh, so it wins, and changes only what it
// names. A mistake in it can't cost you Settings: you are told what is
// wrong, and it opens as shipped.

// The colours, and how round the corners are.
set APP_THEME = {
    background:     #1d1426,
    surface_raised: #2b1d3a,
    surface_sunken: #160f1e,
    foreground:     #ffe9c7,
    foreground_dim: #b99ccf,
    accent:         #d9622b,
    on_accent:      #ffffff,
    border:         #4d3a63,
    titlebar:       #3d2752,
    titlebar_text:  #ffe9c7,
    border_radius:  10,
};

// Any definition can be replaced too, as long as its name is kept: here
// the list of pages is wider, with bigger entries.
var Sidebar: element.column = { ...Sidebar, size: (200, "100%") };
var Content: element.column = { ...Content, size: ("100% - 200", "100%") };
