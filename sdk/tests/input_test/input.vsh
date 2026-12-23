// =============================================================
//  input_test's window (step N9, sec.input; NATIVE_ABI_DESIGN.md §10)
//
//  Two `field` elements: `user`, and `pass`, which is `secure` (its text
//  shows as bullets and, with sec.input in force, no other program sees
//  its keys or its pixels). `code` is `private`: left out of screenshots
//  with sec.input in force. The fields' text never reaches this script:
//  the app gets it as FIELD events.
// =============================================================

var status: string = "Type a user name and a password, then Enter.";

var Text: element.label = {
    color:       THEME[foreground],
    font_family: THEME[font_family],
    font_size:   THEME[font_size],
    padding:     (2, 4),
};

var Input: element.field = {
    size:             (260, 30),
    background:       THEME[surface_sunken],
    color:            THEME[foreground],
    font_family:      THEME[font_family],
    font_size:        THEME[font_size],
    border:           THEME[border],
    border_thickness: 1,
    border_radius:    4,
    cursor:           "text",
};

var Root: element.column = {
    size:       ("100%", "100%"),
    background: THEME[background],
    flow: {
        axis:    "vertical",
        justify: "start",
        align:   "start",
        gap:     6,
        padding: (14, 14),
    },
};

var Title: element.label = {
    ...Text,
    text:        "Sign in",
    font_size:   THEME[font_size] + 6,
    font_weight: 600,
};
var UserLabel: element.label = { ...Text, text: "User name" };
var PassLabel: element.label = { ...Text, text: "Password" };
var User: element.field = { ...Input, text: "user name" };
var Pass: element.field = { ...Input, text: "password", secure: true, max_length: 64 };
var Code: element.label = {
    ...Text,
    text:       "Recovery code: 4417-2093-8851",
    background: THEME[surface_raised],
    private:    true,
};
var Status: element.label = {
    ...Text,
    text:  "{status}",
    color: THEME[foreground_dim],
};

on_event start {
    var root: element_ref = add element.column(Root, position: (0, 0, 0));
    add element.label(Title, parent: root);
    add element.label(UserLabel, parent: root);
    add element.field(User, parent: root, id: "user");
    add element.label(PassLabel, parent: root);
    add element.field(Pass, parent: root, id: "pass");
    add element.label(Code, parent: root, id: "code");
    add element.label(Status, parent: root);
}
