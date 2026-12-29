// An example of restyling the File Manager, and the window programs open
// and save files with. Copy it to your own folder:
//     MKDIR /home/<you>/apps
//     CP /system/apps/files/example_override.vsh /home/<you>/apps/org.veilos.files.vsh
// change what you like, then APPUI RELOAD files.
//
// It loads after the File Manager's ui.vsh, so it wins, and changes only
// what it names. If it has a mistake, you are told what is wrong and the
// File Manager opens as shipped.

set APP_THEME = {
    background:     #1c1a17,
    surface_raised: #2e2a25,
    foreground:     #f3e9dc,
    foreground_dim: #b5a48f,
    accent:         #d97b3f,
    accent_hover:   #ea8f54,
    accent_press:   #b7622c,
    titlebar:       #2e2a25,
    titlebar_text:  #f3e9dc,
    selection:      #6b4a2c,
    border:         #57493a,
    border_radius:  8,
};

// How it behaves. What is set here wins over what is chosen in the window:
// with a list of icons here, "Change icon..." can't change them any more.
set APP_OPTIONS = {
    // style: "windows",
    // hidden: false,
    // sidebar: false,
    // icons: [
    //     { match: "*.log", icon: "script", color: #c2603a },
    //     { kind: "audio", color: #8a5cd0 },
    // ],
};

// Any definition can be replaced too, as long as its name is kept.
// Here the bar at the top is taller, and its buttons have an edge.
var Bar: element.row = { ...Bar, size: ("100%", 52), min_height: 52 };
var Tool: element.button = { ...Tool, border: THEME[border], border_thickness: 1 };
