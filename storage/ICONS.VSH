// =============================================================
//  /ICONS.VSH - the shell's icons
//
//  Every icon on the taskbar, in the Start menu and in the
//  shell's questions, as text. Each is the path data of an SVG
//  drawing on a 24 x 24 grid (0,0 is the top left):
//
//      M x y   go to            L x y   a line to
//      H x     a line across    V y     a line up or down
//      C, Q    curves           A       a circle's arc
//      Z       close the shape
//
//  In small letters the numbers are from where the last command
//  ended. "M4 12h16M12 4v16" is a plus. Icons of outlines from
//  the web can be pasted from their <path d="..."> (S and T
//  aren't read; most have none).
//
//  An element shows one with `icon:`, in its text's colour or
//  `icon_color:`, `icon_size:` pixels big, with lines
//  `icon_stroke:` wide (1.8 if not given; 0 fills the shape).
//
//  To change one, change its text here and start VEILOS again,
//  or type SHELL RELOAD in the Terminal.
// =============================================================

// -- Apps -------------------------------------------------------
// By the name launch() knows them by; `color` is the tile the
// Start menu puts behind one. An app with none here gets
// `program`'s.
var APP_ICONS = {
    files:     { color: #b9801f, icon: "M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" },
    browser:   { color: #1e80d0, icon: "M3 12a9 9 0 1 0 18 0a9 9 0 1 0-18 0zM3 12h18M12 3c3 2.6 4 5.8 4 9c0 3.2-1 6.4-4 9c-3-2.6-4-5.8-4-9c0-3.2 1-6.4 4-9z" },
    terminal:  { color: #404862, icon: "M5 7l5 5l-5 5M12 18h7" },
    editor:    { color: #3a7ad6, icon: "M4 20l1-4L16 5l3 3L8 19zM13.5 7.5l3 3" },
    clipboard: { color: #a96a1c, icon: "M8 5H6a1 1 0 0 0-1 1v14a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V6a1 1 0 0 0-1-1h-2M9 3h6v4H9zM9 12h6M9 16h4" },
    logs:      { color: #606c84, icon: "M5 6h.1M9 6h10M5 12h.1M9 12h10M5 18h.1M9 18h7" },
    music:     { color: #9650be, icon: "M9 18V5l10-2v13M9 18a2.5 2.5 0 1 1-5 0a2.5 2.5 0 1 1 5 0zM19 16a2.5 2.5 0 1 1-5 0a2.5 2.5 0 1 1 5 0z" },
    taskmgr:   { color: #268e62, icon: "M3 12h4l3-7l4 14l3-7h4" },
    settings:  { color: #565e70, icon: "M4 7h9M17 7h3M4 17h3M11 17h9M13 7a2 2 0 1 0 4 0a2 2 0 1 0-4 0zM7 17a2 2 0 1 0 4 0a2 2 0 1 0-4 0z" },
    mesh:      { color: #2c6ebe, icon: "M9.5 5.5a2.5 2.5 0 1 0 5 0a2.5 2.5 0 1 0-5 0zM3 18a2.5 2.5 0 1 0 5 0a2.5 2.5 0 1 0-5 0zM16 18a2.5 2.5 0 1 0 5 0a2.5 2.5 0 1 0-5 0zM10.7 7.7L6.8 15.8M13.3 7.7L17.2 15.8M8 18h8" },
    installer: { color: #188c96, icon: "M12 4v11M7 11l5 5l5-5M5 20h14" },
    pdf:       { color: #be3c3c, icon: "M6 3h8l4 4v14H6zM14 3v4h4M9 12h6M9 16h6" },
    media:     { color: #30887a, icon: "M4 5h16v14H4zM4 16l5-5l4 4l2.5-2.5L20 17M15 9h.1" },
    zip:       { color: #7a6a4a, icon: "M4 5h16v4H4zM5.5 9v10h13V9M10 13h4" },
    folder:    { color: #b9801f, icon: "M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" },
    file:      { color: #565e70, icon: "M6 3h8l4 4v14H6zM14 3v4h4" },
    program:   { color: #4a5a8c, icon: "M4 5h16v14H4zM4 9.5h16" },
};

// -- The taskbar ------------------------------------------------
var ICONS = {
    start:       "M12 2.5L21.5 12L12 21.5L2.5 12zM12 8l4 4l-4 4l-4-4z",
    search:      "M4 10.5a6.5 6.5 0 1 0 13 0a6.5 6.5 0 1 0-13 0zM15.5 15.5L21 21",

    volume_off:  "M4 9.5v5h3.5L12 19V5L7.5 9.5zM16 9.5l5 5M21 9.5l-5 5",
    volume_low:  "M4 9.5v5h3.5L12 19V5L7.5 9.5zM15.5 9a4 4 0 0 1 0 6",
    volume:      "M4 9.5v5h3.5L12 19V5L7.5 9.5zM15.5 9a4 4 0 0 1 0 6M18 6.5a8 8 0 0 1 0 11",

    wifi:        "M3 9.5a13 13 0 0 1 18 0M6.5 13a8 8 0 0 1 11 0M9.7 16.3a3.5 3.5 0 0 1 4.6 0M11.2 19.3a.8.8 0 1 0 1.6 0a.8.8 0 1 0-1.6 0",
    // The part of it that shows a signal of 1 to 3 bars, over a dim one.
    wifi_1:      "M11.2 19.3a.8.8 0 1 0 1.6 0a.8.8 0 1 0-1.6 0",
    wifi_2:      "M9.7 16.3a3.5 3.5 0 0 1 4.6 0M11.2 19.3a.8.8 0 1 0 1.6 0a.8.8 0 1 0-1.6 0",
    wifi_3:      "M6.5 13a8 8 0 0 1 11 0M9.7 16.3a3.5 3.5 0 0 1 4.6 0M11.2 19.3a.8.8 0 1 0 1.6 0a.8.8 0 1 0-1.6 0",
    cable:       "M5 4h14v10h-3v3H8v-3H5zM12 17v4M9 7v3M12 7v3M15 7v3",
    offline:     "M3 12a9 9 0 1 0 18 0a9 9 0 1 0-18 0zM5.6 5.6L18.4 18.4",

    bluetooth:   "M7 7.5L17 16.5L12 21V3L17 7.5L7 16.5",
    headphones:  "M4 15v-3a8 8 0 0 1 16 0v3M4 14h3v6H4zM17 14h3v6h-3z",

    battery_0:   "M3 8h15v8H3zM21 11v2",
    battery_1:   "M3 8h15v8H3zM21 11v2M6 11v2",
    battery_2:   "M3 8h15v8H3zM21 11v2M6 11v2M9 11v2",
    battery_3:   "M3 8h15v8H3zM21 11v2M6 11v2M9 11v2M12 11v2",
    battery_4:   "M3 8h15v8H3zM21 11v2M6 11v2M9 11v2M12 11v2M15 11v2",
    battery_charging: "M8 8H3v8h4M14 8h4v8h-5M21 11v2M11.5 6L8 12.5h5L9.5 19",

    secure:      "M12 3l7 3v5c0 4.5-3 8-7 10c-4-2-7-5.5-7-10V6zM9 12l2.2 2.2L15.3 10",
    performance: "M13 3L5 14h6l-1 7l8-11h-6z",
    cpu:         "M7 7h10v10H7zM10 3.5V7M14 3.5V7M10 17v3.5M14 17v3.5M3.5 10H7M3.5 14H7M17 10h3.5M17 14h3.5",
    bell:        "M6 16V11a6 6 0 0 1 12 0v5l2 2H4zM10 21h4",

    lock:        "M6 11h12v9H6zM8.5 11V8a3.5 3.5 0 0 1 7 0v3",
    sleep:       "M20 14.5A8.5 8.5 0 1 1 9.5 4a6.8 6.8 0 0 0 10.5 10.5z",
    sign_out:    "M14 4H5v16h9M10 12h11M17.5 8.5L21 12l-3.5 3.5",
    restart:     "M19.5 12a7.5 7.5 0 1 1-2.2-5.3L20 9.5M20 4.5v5h-5",
    shut_down:   "M12 3v9M7 6.6a8 8 0 1 0 10 0",
};
