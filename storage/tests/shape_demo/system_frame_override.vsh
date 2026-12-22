// An example user override for shape_demo. Copy it to
//     /home/<you>/apps/org.veilos.tests.shape_demo.vsh
// (CP /tests/shape_demo/system_frame_override.vsh /home/<you>/apps/org.veilos.tests.shape_demo.vsh),
// then APPUI RELOAD shape_demo (or reopen the app).
//
// The Rounded window gets the desktop's title bar, border and buttons
// back, with only its top corners rounded: the border follows them. The
// Masked window is left as it is (a mask has no desktop frame).

if (WINDOW_TITLE == "Rounded") {
    own_frame = false;
    set WINDOW_FRAME = "system";
    set WINDOW_SHAPE = { radii: [12, 12, 0, 0] };
}
