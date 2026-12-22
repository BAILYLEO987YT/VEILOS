// An example user override for ui_demo. Copy it to
//     /home/<you>/apps/org.veilos.tests.ui_demo.vsh
// (CP /tests/ui_demo/example_override.vsh /home/<you>/apps/org.veilos.tests.ui_demo.vsh),
// change what you like, then APPUI RELOAD ui_demo (or reopen the app).
//
// It loads after the app's ui.vsh, so it wins. APP_THEME adds to the
// app's: only the keys named here change. The window's frame takes the
// colours too.

set APP_THEME = {
    background:     #2b1d3a,
    foreground:     #ffe9c7,
    foreground_dim: #d9b98f,
    accent:         #d9622b,
    accent_hover:   #ef7a44,
    accent_press:   #b04c1e,
    titlebar:       #3d2752,
    titlebar_text:  #ffe9c7,
    border:         #7d5a9e,
    font_family:    "Poppins",
    font_size:      16,
    border_radius:  14,
};
