// =============================================================
//  /LOOK.VSH - what windows, buttons and boxes look like
//
//  The title bars of every window, and the buttons, fields,
//  tick boxes and panels of the parts of VEILOS that aren't
//  scripts of their own: the sign-in screen, Search, the
//  notifications, the questions, Text Editor, Music, Task
//  Manager, Logs... (The taskbar and Start are /SHELL.VSH.)
//
//  A colour is the name of one of the theme's (/THEMES), such as
//  "accent" or "surface_raised", so it follows the theme, or one
//  of its own, such as #5882dc. Sizes are in pixels. Icons are
//  drawn as those of /ICONS.VSH, which says how to write one.
//
//  What's left out is as it is here. To change something, change
//  it here and start VEILOS again, or type SHELL RELOAD in the
//  Terminal. A shell can also set part of it for itself:
//  `set LOOK = { window: { radius: 0 } };`
// =============================================================

var LOOK = {
    // -- A window's title bar -----------------------------------
    title_bar: {
        height:        32,
        color:         "titlebar",        // of the window in use
        text:          "titlebar_text",
        idle_color:    "background",      // of the others
        idle_text:     "foreground_dim",
        align:         "left",            // or "center"
        padding:       12,

        buttons:       ["minimize", "maximize", "close"],  // left to right
        side:          "right",           // or "left"
        button_size:   (34, 24),
        button_radius: 6,
        button_gap:    2,
        button_edge:   4,                 // from the window's edge
        hover:         "border",          // behind a button the pointer is on
        close_hover:   "danger",
        close_text:    #ffffff,           // its icon then

        icon_size:     16,
        icon_stroke:   1.7,
        minimize:      "M6 12h12",
        maximize:      "M6.5 6.5h11v11h-11z",
        restore:       "M9 9V5.5h9.5V15H15M5.5 9H15v9.5H5.5z",
        close:         "M6.5 6.5l11 11M17.5 6.5l-11 11",
    },

    // -- A window's edge ----------------------------------------
    // Square corners in a theme whose border_radius is 0, for a
    // maximized window, and for one tiled in a corner of the
    // screen (that one has no shadow either).
    window: {
        radius:         10,
        border:         "border",
        shadow_size:    14,               // 0: no shadow
        shadow_down:    4,
        shadow_opacity: 0.55,
    },

    // -- A box on top of the windows: a question, Search... ------
    panel: {
        color:          "surface_raised",
        border:         "border",
        radius:         10,
        shadow_size:    20,
        shadow_down:    6,
        shadow_opacity: 0.55,
    },

    // -- Buttons ------------------------------------------------
    button: {
        radius:         6,
        color:          "background",
        text:           "foreground",
        border:         "border",
        hover:          "border",
        main:           "accent",         // the one Enter presses
        main_text:      "on_accent",
        main_hover:     "accent_hover",
        disabled_text:  "text_disabled",
    },

    // -- Boxes to type in ---------------------------------------
    field: {
        radius:         6,
        color:          "background",
        border:         "border",
        focus:          "accent",         // its edge while typing in it
    },

    // -- Tick boxes ---------------------------------------------
    check: {
        size:           18,
        radius:         5,
        color:          "background",
        border:         "foreground_dim",
        on:             "accent",
        mark:           "on_accent",
        icon:           "M6 12.5l4 4l8-9",
        icon_stroke:    2.6,
    },

    // -- The chosen line of a list ------------------------------
    row: {
        radius:         6,
        chosen:         "selection",
        hover:          "border",
    },
};
