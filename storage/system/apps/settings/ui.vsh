// =============================================================
//  The Settings window (NATIVE_ABI_DESIGN.md §6)
//
//  Everything that's seen comes from this file: the pages, their
//  order, words and looks. The program (src/userland/settings_app.rs)
//  says what each setting is and changes it when asked, with the
//  signed-in user's rights. If this file is missing or broken, the
//  plain panel in /SETTINGS.VSH opens instead.
//
//  To change it, don't edit this file (updates replace it): write
//      /home/<you>/apps/org.veilos.settings.vsh
//  which loads after it: name only what you want different, such as
//      set APP_THEME = { accent: #c2603a, border_radius: 10 };
//  example_override.vsh, next to this file, is one to start from.
//  APPUI RELOAD settings loads it again without closing the window.
//
//  What the program keeps up to date:
//      page       the page shown ("pick": a list to choose from);
//                 on_event show_page when it changes
//      page_from  the page it belongs to
//      now        the settings, as texts and true/false: now[volume]
//      lists      the lists: lists.accounts, lists.volumes, ...;
//                 on_event lists_changed when one does, or anything
//                 a page is laid out by
//      narrow     there's no room for controls beside their names
//  What it does when asked: emit(what, value), as the buttons below
//  do with their `act` and `arg`.
//
//  Your own passwords are never typed here: the buttons that need one
//  open the system's own prompt. A new account's first one is, in
//  fields that are `secure`: nothing in this file can read them.
// =============================================================

var page:      string = "network";
var page_from: string = "network";
var narrow:    bool   = false;
var now   = {};
var lists = {};

// -- Looks ----------------------------------------------------

var Words: element = {
    color:       THEME[foreground],
    font_family: if(THEME[font_family] == "default", "Poppins", THEME[font_family]),
    font_size:   THEME[font_size],
};

var Root: element.row = {
    size:       ("100%", "100%"),
    background: THEME[background],
    flow:       { axis: "horizontal", justify: "start", align: "stretch", gap: 0 },
};

var Sidebar: element.column = {
    size:       (172, "100%"),
    background: THEME[surface_sunken],
    scroll:     true,
    flow:       { axis: "vertical", justify: "start", align: "stretch", gap: 2, padding: (14, 12) },
};

var SidebarNarrow: element.column = { ...Sidebar, size: (152, "100%"),
    flow: { axis: "vertical", justify: "start", align: "stretch", gap: 2, padding: (10, 14, 10, 8) } };

var Entry: element.button = {
    ...Words,
    size:             ("100%", 32),
    padding:          (0, 10),
    text_align:       "left",
    border_radius:    THEME[border_radius],
    border_thickness: 1,
    border:           if(THEME[high_contrast] == true, THEME[foreground], TRANSPARENT),
    background:       if(page_from == arg, THEME[accent], TRANSPARENT),
    color:            if(page_from == arg, THEME[on_accent], THEME[foreground]),
    cursor:           "pointer",
    on_click:         handle_act,
};
// Only an administrator can use what's there.
var EntryAdmin: element.button = { ...Entry, visible: now[admin] == true };

var Content: element.column = {
    size:   ("100% - 172", "100%"),
    scroll: true,
    flow:   { axis: "vertical", justify: "start", align: "stretch", gap: 8, padding: (20, 24, 24, 24) },
};
var ContentNarrow: element.column = { ...Content, size: ("100% - 152", "100%"),
    flow: { axis: "vertical", justify: "start", align: "stretch", gap: 8, padding: (14, 18, 14, 14) } };

var PageTitle: element.label = { ...Words, size: ("100%", "auto"), wrap: true, font_size: THEME[font_size] + 8, text: title };
var GroupTitle: element.label = { ...Words, size: ("100%", "auto"), wrap: true, padding: (10, 0, 0, 2), color: THEME[foreground_dim], text: title };

// A box of settings, one under another with a line between.
var Card: element.column = {
    size:             ("100%", "auto"),
    background:       THEME[surface_raised],
    border:           THEME[border],
    border_thickness: 1,
    border_radius:    THEME[border_radius] + 2,
    flow:             { axis: "vertical", justify: "start", align: "stretch", gap: 0 },
};
var CardLine: element.panel = { size: ("100%", 1), background: THEME[border], opacity: 0.6 };

// A setting: its name and what it is on the left, what changes it on
// the right (or under them, in a narrow window).
var Line: element.row = {
    size:       ("100%", "auto"),
    min_height: 54,
    flow:       { axis: "horizontal", justify: "space_between", align: "center", gap: 10, padding: (9, 16) },
};
var LineNarrow: element.column = {
    size: ("100%", "auto"),
    flow: { axis: "vertical", justify: "start", align: "stretch", gap: 8, padding: (10, 12) },
};
var LineText: element.column = {
    size: ("100% - 220", "auto"),
    flow: { axis: "vertical", justify: "start", align: "stretch", gap: 1 },
};
var LineTextWide: element.column = { ...LineText, size: ("100%", "auto") };
var Fact: element.column = { ...LineTextWide, flow: { axis: "vertical", justify: "start", align: "stretch", gap: 1, padding: (9, if(narrow, 12, 16)) } };
var Controls: element.row = {
    size: (210, "auto"),
    flow: { axis: "horizontal", justify: "end", align: "center", gap: 6 },
};
var ControlsNarrow: element.row = {
    size: ("100%", "auto"),
    flow: { axis: "horizontal", justify: "start", align: "center", gap: 6 },
};

var Name:  element.label = { ...Words, size: ("100%", "auto"), wrap: true, text: title };
var Help:  element.label = { ...Words, size: ("100%", "auto"), wrap: true, color: THEME[foreground_dim], font_size: THEME[font_size] - 1, text: help };
// A value the program keeps up to date: `key` in `now`.
var NameOf: element.label = { ...Name, text: now[key] };
var HelpOf: element.label = { ...Help, text: now[key] };
var Value:  element.label = { ...Words, size: ("auto", 30), min_width: 84, text_align: "center", text: now[key] };

// Words with nothing to click.
var Note: element.label = { ...Help, padding: (0, 2) };

var Btn: element.button = {
    ...Words,
    size:             ("auto", 30),
    min_width:        38,
    padding:          (0, 13),
    background:       THEME[background],
    border_radius:    THEME[border_radius],
    border_thickness: 1,
    border:           if(THEME[high_contrast] == true, THEME[foreground], THEME[border]),
    cursor:           "pointer",
    on_click:         handle_act,
};
var BtnMain: element.button = { ...Btn, background: THEME[accent], border: if(THEME[high_contrast] == true, THEME[foreground], THEME[accent]), color: THEME[on_accent] };
var BtnDanger: element.button = { ...Btn, color: THEME[danger] };
var BtnStep: element.button = { ...Btn, size: (34, 30), min_width: 34, padding: 0 };
// The button's words are a value.
var BtnOf: element.button = { ...BtnMain, label: now[key] };
// One of a few to choose from.
var Chip: element.button = {
    ...Btn,
    background: if(chosen, THEME[accent], THEME[background]),
    color:      if(chosen, THEME[on_accent], THEME[foreground]),
};
var RoleChip: element.button = {
    ...Btn,
    background: if(now[new_admin] == admin, THEME[accent], THEME[background]),
    color:      if(now[new_admin] == admin, THEME[on_accent], THEME[foreground]),
};
// Why something can't be done; nothing while it can.
var Trouble: element.label = { ...Words, size: ("100%", "auto"), wrap: true, padding: (4, 2), color: THEME[danger], text: now[key], visible: now[key] != "" };
var Row: element.row = {
    size: ("100%", "auto"),
    flow: { axis: "horizontal", justify: "start", align: "center", gap: 8 },
};
var Pad: element.column = {
    size: ("100%", "auto"),
    flow: { axis: "vertical", justify: "start", align: "stretch", gap: 8, padding: (12, if(narrow, 12, 16)) },
};

var Swatch: element.button = {
    size:             (30, 30),
    border_radius:    15,
    border_thickness: 3,
    border:           if(chosen, THEME[foreground], TRANSPARENT),
    background:       paint,
    cursor:           "pointer",
    on_click:         handle_act,
};

// On or off. The knob is the one of two that shows.
var Switch: element.button = {
    size:             (44, 24),
    border_radius:    12,
    border_thickness: 1,
    border:           if(now[key] == true, THEME[accent], THEME[foreground_dim]),
    background:       if(now[key] == true, THEME[accent], TRANSPARENT),
    cursor:           "pointer",
    on_click:         handle_act,
};
var KnobOn:  element.panel = { size: (16, 16), border_radius: 8, background: THEME[on_accent],      visible: now[key] == true };
var KnobOff: element.panel = { size: (16, 16), border_radius: 8, background: THEME[foreground_dim], visible: not (now[key] == true) };

// The volume: ten pieces, lit up to where it is. A click sets it.
var Piece: element.button = {
    size:          (10, 24),
    border_radius: 3,
    background:    if(now[volume] >= level, if(now[muted], THEME[foreground_dim], THEME[accent]), THEME[border]),
    cursor:        "pointer",
    on_click:      handle_act,
};

// A speed, `key` in `now`: as the volume.
var SpeedPiece: element.button = { ...Piece, background: if(now[key] >= level, THEME[accent], THEME[border]) };

var Field: element.field = {
    ...Words,
    size:             (196, 30),
    background:       THEME[background],
    border:           if(THEME[high_contrast] == true, THEME[foreground], THEME[border]),
    border_thickness: 1,
    border_radius:    THEME[border_radius],
    padding:          (0, 10),
    max_length:       80,
};
var FieldSecret: element.field = { ...Field, secure: true };
var FieldWide: element.field = { ...Field, size: ("100%", 30) };

// How full a disk is.
var Meter:     element.panel = { size: ("100%", 8), border_radius: 4, background: THEME[surface_sunken], border: THEME[border], border_thickness: 1 };
var MeterFull: element.panel = { border_radius: 4, background: if(nearly, THEME[danger], THEME[accent]) };

// Something that needs attention.
var Notice: element.column = { ...Card, border: THEME[accent] };

// One of a list to choose from.
var Option: element.button = {
    ...Words,
    size:          ("100%", 34),
    padding:       (0, 14),
    text_align:    "left",
    border_radius: THEME[border_radius],
    background:    if(chosen, THEME[accent], TRANSPARENT),
    color:         if(chosen, THEME[on_accent], THEME[foreground]),
    cursor:        "pointer",
    on_click:      handle_act,
};
var Options: element.column = {
    size: ("100%", "auto"),
    flow: { axis: "vertical", justify: "start", align: "stretch", gap: 2 },
};

// -- Building -------------------------------------------------

var root:     element_ref;
var sidebar:  element_ref;
var content:  element_ref;
var body:     element_ref;
var options:  element_ref;
var was_narrow: bool = false;
var first:    bool = true;    // in its card
var has_sidebar: bool = false; // `sidebar`, `content` and `body` are there
var has_content: bool = false;
var has_body:    bool = false;

function handle_act(self) {
    emit(self[act], self[arg]);
}

function card(title) {
    if (title != "") {
        add element.label(GroupTitle, parent: body, title: title);
    }
    first = true;
    var c: element_ref = add element.column(Card, parent: body);
    return c;
}

// A line between this setting and the one above.
function part(c) {
    if (not first) {
        add element.panel(CardLine, parent: c);
    }
    first = false;
}

// A setting's row, empty.
function line(c) {
    part(c);
    if (narrow) {
        var a: element_ref = add element.column(LineNarrow, parent: c);
        return a;
    }
    var b: element_ref = add element.row(Line, parent: c);
    return b;
}

function words(l) {
    if (narrow) {
        var a: element_ref = add element.column(LineTextWide, parent: l);
        return a;
    }
    var b: element_ref = add element.column(LineText, parent: l);
    return b;
}

function controls(l) {
    if (narrow) {
        var a: element_ref = add element.row(ControlsNarrow, parent: l);
        return a;
    }
    var b: element_ref = add element.row(Controls, parent: l);
    return b;
}

// A setting with fixed words under its name ("" for none; no
// name either for a button about the settings above it): gives back where
// its controls go.
function setting(c, title, help) {
    var l = line(c);
    if (title == "" and narrow) {
        return controls(l);
    }
    var t = words(l);
    add element.label(Name, parent: t, title: title);
    if (help != "") {
        add element.label(Help, parent: t, help: help);
    }
    return controls(l);
}

// A setting with its value under its name.
function valued(c, title, key) {
    var l = line(c);
    var t = words(l);
    add element.label(Name, parent: t, title: title);
    add element.label(HelpOf, parent: t, key: key);
    return controls(l);
}

// Something to read, the whole width.
function fact(c, title, key) {
    part(c);
    var t: element_ref = add element.column(Fact, parent: c);
    add element.label(Name, parent: t, title: title);
    add element.label(HelpOf, parent: t, key: key);
}

function button(p, label, act, arg) {
    add element.button(Btn, parent: p, label: label, act: act, arg: arg);
}

function switch(p, key, act, arg) {
    var s: element_ref = add element.button(Switch, parent: p, key: key, act: act, arg: arg);
    add element.panel(KnobOff, parent: s, key: key, position: (4, 4));
    add element.panel(KnobOn,  parent: s, key: key, position: (24, 4));
}

function steps(p, key, act, less, more) {
    add element.button(BtnStep, parent: p, label: "−", act: act, arg: less);
    add element.label(Value, parent: p, key: key);
    add element.button(BtnStep, parent: p, label: "+", act: act, arg: more);
}

function note(text) {
    add element.label(Note, parent: body, help: text);
}

// The kernel wants the password again for these after a while.
function confirm_first() {
    if (now[admin] and not now[confirmed]) {
        first = true;
        var c: element_ref = add element.column(Notice, parent: body);
        var p = setting(c, "Confirm it's you first", "Changes here need your password, if you haven't typed it lately.");
        add element.button(BtnMain, parent: p, label: "Confirm...", act: "confirm", arg: "");
    }
}

// -- The pages ------------------------------------------------

function page_network() {
    var c = card("");
    fact(c, "Status", "net_state");
    if (now[wifi]) {
        var w = valued(c, "Wi-Fi", "wifi_state");
        add element.button(BtnMain, parent: w, label: "Choose a network...", act: "wifi", arg: "");
    }

    c = card("This computer's address");
    if (now[dhcp]) {
        fact(c, "Address (given by the router)", "net_address");
    } else {
        var a = valued(c, "Address (typed in)", "net_address");
        if (now[admin]) {
            button(a, "Get it automatically", "net_auto", "");
        }
    }
    fact(c, "Router", "net_gateway");
    if (now[dns_auto] or not now[admin]) {
        fact(c, "DNS servers", "net_dns");
    } else {
        var d = valued(c, "DNS servers (typed in)", "net_dns");
        button(d, "Get them automatically", "dns_auto", "");
    }

    if (now[admin]) {
        c = card("Type them in yourself");
        var i = setting(c, "Address", "With its network's size after a /");
        add element.field(Field, parent: i, id: "net_ip", text: "192.168.1.20/24");
        var g = setting(c, "Router", "Leave it empty if there's none");
        add element.field(Field, parent: g, id: "net_gateway", text: "192.168.1.1");
        var s = setting(c, "", "");
        button(s, "Use this address", "net_save", "");
        var n = setting(c, "DNS servers", "Up to four, with commas between");
        add element.field(Field, parent: n, id: "net_dns", text: "1.1.1.1, 8.8.8.8");
        var u = setting(c, "", "");
        button(u, "Use these servers", "dns_save", "");
    } else {
        note("An administrator can type in an address and DNS servers.");
    }
}

function bluetooth_button(p, base, label, what, address) {
    add element.button(base, parent: p, label: label, act: "bluetooth", arg: { what: what, address: address });
}

function page_bluetooth() {
    if (not now[bt_ready]) {
        var n = card("");
        setting(n, if(now[bt_present], "Bluetooth can't be used", "No Bluetooth"), now[bt_state] + ".");
        return;
    }
    if (now[bt_code] != "") {
        first = true;
        var q: element_ref = add element.column(Notice, parent: body);
        var a = setting(q, "Does " + now[bt_code_name] + " show " + now[bt_code] + "?", "Pair only if the number is the same.");
        bluetooth_button(a, Btn, "No", "no", "");
        bluetooth_button(a, BtnMain, "It's the same", "yes", "");
    }
    if (now[bt_trouble] != "") {
        first = true;
        var t: element_ref = add element.column(Notice, parent: body);
        part(t);
        var f: element_ref = add element.column(Fact, parent: t);
        add element.label(Name, parent: f, title: now[bt_trouble]);
    }

    var c = card("Your devices");
    if (len(lists.bt_paired) == 0) {
        setting(c, "Nothing is paired yet", "Search for your headphones below.");
    }
    for d in lists.bt_paired {
        var s: string = if(d.connected, "Connected, no sound on it", "Not connected");
        if (d.playing) { s = "Connected. Sound plays on it"; }
        if (d.doing == "connecting") { s = "Connecting..."; }
        if (d.doing == "pairing") { s = "Pairing..."; }
        var p = setting(c, d.name, s);
        if (not now[bt_busy]) {
            if (d.playing) {
                bluetooth_button(p, Btn, "Disconnect", "disconnect", d.address);
            } else {
                bluetooth_button(p, BtnMain, "Connect", "connect", d.address);
            }
            bluetooth_button(p, Btn, "Forget", "forget", d.address);
        }
    }

    c = card("Add headphones or a speaker");
    var l = setting(c, if(now[bt_searching], "Searching...", "Put them in pairing mode first"),
        "On most, hold the power or Bluetooth button until a light blinks.");
    if (not now[bt_searching] and not now[bt_busy]) {
        bluetooth_button(l, BtnMain, "Search", "search", "");
    }
    for d in lists.bt_near {
        var s: string = if(d.usable, d.kind, d.kind + ". VEILOS can't use these yet");
        if (d.doing == "connecting") { s = "Connecting..."; }
        if (d.doing == "pairing") { s = "Pairing..."; }
        var p = setting(c, d.name, s);
        if (d.usable and not now[bt_busy]) {
            bluetooth_button(p, Btn, "Pair", "pair", d.address);
        }
    }
    note("Bluetooth plays sound on headphones and speakers. Keyboards, mice, phones and microphones don't work with it yet.");
}

function page_display() {
    for d in lists.displays {
        var c = card(if(now[many_displays], d.name, ""));
        var r = setting(c, "Resolution", if(d.fixed == "", d.size, d.size + ". " + d.fixed));
        if (d.fixed == "") {
            button(r, "Change...", "pick_mode", d.n);
        }
        if (now[many_displays]) {
            var p = setting(c, "Place", "Left or right of the others");
            if (not d.first) {
                button(p, "Move left", "display_left", d.n);
            }
            if (not d.last) {
                button(p, "Move right", "display_right", d.n);
            }
            if (not d.main) {
                var m = setting(c, "Main display", "The taskbar goes on it");
                button(m, "Make it the main one", "display_main", d.n);
            }
        }
    }
    var s = card("Everything on it");
    var z = valued(s, "Scale", "scale");
    if (now[scales]) {
        button(z, "Change...", "pick", "scale");
    }
    if (not now[scales]) {
        note("This display is too small for a bigger scale.");
    }
    note("A change is undone after 15 seconds unless you keep it, so one your screen can't show can't lock you out. For bigger words only, see Accessibility.");
}

function page_sound() {
    var c = card("");
    var v = valued(c, "Volume", "volume_text");
    add element.button(BtnStep, parent: v, label: "−", act: "volume_by", arg: -5);
    var bar: element_ref = add element.row(Row, parent: v, size: (118, 24), flow: { axis: "horizontal", justify: "start", align: "center", gap: 2 });
    for n in [10, 20, 30, 40, 50, 60, 70, 80, 90, 100] {
        add element.button(Piece, parent: bar, level: n, act: "volume", arg: n);
    }
    add element.button(BtnStep, parent: v, label: "+", act: "volume_by", arg: 5);
    var m = setting(c, "Mute", "");
    switch(m, "muted", "mute", "");
    var o = valued(c, "Play sound on", "output");
    if (now[sound]) {
        button(o, "Change...", "pick", "output");
    }
    add element.label(HelpOf, parent: body, key: "output_now", padding: (0, 2));
}

// How fast the pointer goes, 1 to 10: a click on a piece sets it.
function speed(c, key) {
    var v = valued(c, "Pointer speed", key + "_text");
    add element.button(BtnStep, parent: v, label: "−", act: key + "_by", arg: -1);
    var bar: element_ref = add element.row(Row, parent: v, size: (118, 24), flow: { axis: "horizontal", justify: "start", align: "center", gap: 2 });
    for n in [1, 2, 3, 4, 5, 6, 7, 8, 9, 10] {
        add element.button(SpeedPiece, parent: bar, key: key, level: n, act: key, arg: n);
    }
    add element.button(BtnStep, parent: v, label: "+", act: key + "_by", arg: 1);
}

function page_mouse() {
    var c = card(if(now[touchpad], "Mouse", ""));
    speed(c, "mouse_speed");
    var w = setting(c, "Reverse the wheel", "Turning it towards you then shows what's further up");
    switch(w, "wheel_reversed", "wheel_reversed", "");

    if (now[touchpad]) {
        c = card("Touchpad");
        speed(c, "touchpad_speed");
        var f = setting(c, "The page follows your fingers", "Two fingers moved up show what's further down. Off, they scroll the other way.");
        switch(f, "touchpad_page_follows", "touchpad_page_follows", "");
        var t = setting(c, "Tap to click", "A tap clicks, and one with two fingers right-clicks. Off, only a press does.");
        switch(t, "touchpad_tap", "touchpad_tap", "");
        if (not now[touchpad_works]) {
            note("Right now the touchpad works as a plain mouse, so the mouse's settings count for it.");
        }
    }
    if (now[laptop] and not now[touchpad]) {
        note("This laptop's touchpad works as a plain mouse, so these count for it too.");
    }
    note("These are your own: everyone who signs in has theirs.");
}

function page_personalise() {
    var c = card("Theme");
    var p: element_ref = add element.column(Pad, parent: c);
    var r: element_ref;
    var n: int = 0;
    for t in lists.themes {
        if (n % if(narrow, 2, 4) == 0) {
            r = add element.row(Row, parent: p);
        }
        add element.button(Chip, parent: r, label: t.name, chosen: t.on, act: "theme", arg: t.n);
        n = n + 1;
    }

    c = card("Accent colour");
    p = add element.column(Pad, parent: c);
    r = add element.row(Row, parent: p);
    n = 0;
    for a in lists.accents {
        if (a.n == 0) {
            add element.button(Chip, parent: r, label: a.name, chosen: a.on, act: "accent", arg: a.n);
            r = add element.row(Row, parent: p);
        } else {
            if (n > 0 and n % if(narrow, 5, 9) == 0) {
                r = add element.row(Row, parent: p);
            }
            add element.button(Swatch, parent: r, paint: a.color, chosen: a.on, act: "accent", arg: a.n);
            n = n + 1;
        }
    }

    c = card("Wallpaper");
    var w = valued(c, "Picture", "wallpaper");
    button(w, "Change...", "pick", "wallpaper");
    var f = valued(c, "How it fits", "position");
    button(f, "Change...", "pick", "position");
    note("Any picture can be the wallpaper: right-click it, then Set as wallpaper.");
}

function page_accessibility() {
    var c = card("");
    var t = valued(c, "Text size", "text_size");
    if (now[text_sizes]) {
        button(t, "Change...", "pick", "text_size");
    }
    var m = setting(c, "Magnifier", "Makes part of the screen bigger, and follows the pointer");
    steps(m, "magnifier_text", "magnifier", -1, 1);
    var h = setting(c, "High contrast", "It's one of the themes");
    button(h, "Personalise", "page", "personalise");
    if (not now[text_sizes]) {
        note("Bigger text needs a display of 1280 x 960 or more. The magnifier works on any.");
    }
    note("Without a mouse: Tab and the arrows move between buttons, Enter presses one, and the Windows key opens Start.");
}

function page_account() {
    var c = card("");
    part(c);
    var t: element_ref = add element.column(Fact, parent: c);
    add element.label(NameOf, parent: t, key: "user", font_size: THEME[font_size] + 4);
    add element.label(HelpOf, parent: t, key: "role");
    var p = setting(c, "Password", "You type it in a window of the system's own");
    button(p, "Change...", "password", "");
    for m in lists.methods {
        var s = setting(c, m.label, if(m.mine, "You can sign in with it", "Another way to sign in"));
        button(s, if(m.mine, "Turn off...", "Turn on..."), if(m.mine, "signin_drop", "signin_add"), m.name);
    }

    c = card("When you're away");
    var l = setting(c, "Lock the screen after", if(now[my_lock_own], "Your own choice", "The same as everyone here"));
    steps(l, "my_lock", "my_lock", -60, 60);
    if (now[my_lock_own]) {
        var d = setting(c, "", "");
        button(d, "Same as everyone", "my_lock_default", "");
    }
}

function page_time() {
    var c = card("");
    var n = valued(c, "Date", "date");
    add element.label(Value, parent: n, key: "clock", font_size: THEME[font_size] + 8);
    var z = valued(c, "Time zone", "zone");
    button(z, "Change...", "pick", "zone");
    var i = valued(c, "Set the clock from the internet", "time_auto_text");
    if (now[admin]) {
        switch(i, "time_auto", "time_auto", "");
    }

    c = card("Keyboard");
    var k = valued(c, "Layout", "keyboard");
    button(k, "Change...", "pick", "keyboard");
    var a = valued(c, "Second layout (Win+Space switches)", "keyboard_also");
    button(a, "Change...", "pick", "keyboard_also");
    if (now[admin]) {
        var s = valued(c, "On the sign-in screen", "keyboard_signin");
        button(s, "Use mine", "keyboard_signin", "");

        c = card("The clock");
        if (not now[time_auto]) {
            var d = setting(c, "Date", "Year-month-day");
            add element.field(Field, parent: d, id: "date", text: "2026-12-31");
            var t = setting(c, "Time", "24 hours");
            add element.field(Field, parent: t, id: "time", text: "18:30");
            var b = setting(c, "", "");
            button(b, "Set the clock", "set_time", "");
        }
        var r = setting(c, "The PC's own clock keeps local time", "Turn it on if Windows is on this PC too, or its clock will be wrong");
        switch(r, "rtc_local", "rtc_local", "");
    }
}

function page_apps() {
    var c = card("Web browser");
    var b = valued(c, "Browser", "browser");
    button(b, "Open...", "browser", "");

    c = card("Installed programs");
    if (len(lists.programs) == 0) {
        setting(c, "You haven't installed any programs yet", "Open an installer you downloaded, and its program shows here and in Start.");
    }
    for i in lists.programs {
        var r = setting(c, i.name, program_help(i));
        if (i.can != "") {
            add element.button(BtnDanger, parent: r, label: if(i.sure, "Sure?", if(i.can == "forget", "Take off the list", "Remove")),
                act: "program_remove", arg: i.id);
        }
    }

    c = card("What opens your files");
    if (len(lists.apps) == 0) {
        setting(c, "You haven't chosen any apps yet", "Right-click a file, then Open with..., and pick Always.");
    }
    for a in lists.apps {
        var p = setting(c, a.name + " open in " + a.app, a.otherwise);
        button(p, "Forget it", "app_reset", a.ext);
    }
    note("Text files open in the Text Editor and pictures in Pictures, unless you choose something else.");

    c = card("Going online");
    var s = setting(c, "Ask before a program goes online", "The first time each one does. It waits for your answer.");
    switch(s, "online_asks", "online_asks", "");
    for o in lists.online {
        var l = line(c);
        var t: element_ref = add element.column(LineTextWide, parent: l, size: if(narrow, ("100%", "auto"), ("100% - 230", "auto")));
        add element.label(Name, parent: t, title: o.name);
        add element.label(Help, parent: t, help: online_state(o.state) + "  (" + o.path + ")");
        var b: element_ref = add element.row(ControlsNarrow, parent: l, size: ("auto", "auto"));
        if (o.state != "allowed") {
            button(b, "Allow", "online_allow", o.path);
        }
        if (o.state != "blocked") {
            button(b, "Block", "online_block", o.path);
        }
        if (o.state != "waiting") {
            button(b, "Ask again", "online_forget", o.path);
        }
    }
    note("What a blocked program was already connected to stays connected until it closes. Programs in Performance Mode aren't asked about or blocked, and an administrator's rules (FIREWALL in the Terminal) come first.");
}

function online_state(state) {
    if (state == "allowed") { return "Allowed"; }
    if (state == "blocked") { return "Blocked"; }
    return "Waiting for your answer";
}

function program_help(i) {
    if (i.can == "")       { return i.about + if(i.about == "", "", ". ") + "It can't be removed"; }
    if (i.can == "forget") { return "Its own uninstaller is gone, so only this entry is left"; }
    if (i.sure)            { return "Press again to remove it"; }
    return i.about;
}

function page_storage() {
    var c = card("");
    for v in lists.volumes {
        part(c);
        var p: element_ref = add element.column(Pad, parent: c);
        add element.label(Name, parent: p, title: v.name);
        if (v.used >= 0) {
            var m: element_ref = add element.panel(Meter, parent: p);
            add element.panel(MeterFull, parent: m, position: (0, 0), size: (format(int, v.used) + "%", 8), nearly: v.used >= 90);
        }
        add element.label(Help, parent: p, help: if(v.space == "", v.kind, v.space + "  (" + v.kind + ")"));
    }
    if (now[admin]) {
        c = card("Another disk");
        var i = setting(c, "Install VEILOS on a disk", "Copies this system to it. You choose the disk next.");
        button(i, "Install...", "install", "");
    }
}

function policy(c, title, help, key, name, by, lowest) {
    var p = setting(c, title, help);
    steps(p, key, "policy", { name: name, by: 0 - by, lowest: lowest }, { name: name, by: by, lowest: lowest });
}

function page_admin() {
    confirm_first();
    var c = card("");
    for u in lists.accounts {
        var l = line(c);
        var t: element_ref = add element.column(LineTextWide, parent: l, size: if(narrow, ("100%", "auto"), ("100% - 330", "auto")));
        add element.label(Name, parent: t, title: u.name);
        add element.label(Help, parent: t, help: u.role + if(u.mine, ", you", "") + if(u.on, "", ", turned off") + if(u.deleting, ". Press again to delete it", ""));
        // Your own is changed on the Account page.
        if (not u.mine) {
            var p: element_ref = add element.row(ControlsNarrow, parent: l, size: ("auto", "auto"));
            button(p, if(u.admin, "Make standard", "Make admin"), "account_role", u.name);
            button(p, if(u.on, "Turn off", "Turn on"), "account_on", u.name);
            add element.button(BtnDanger, parent: p, label: if(u.deleting, "Sure?", "Delete"), act: "account_delete", arg: u.name);
        }
    }
    var n = setting(c, "Someone else", "They get their own files, desktop and settings");
    button(n, "New account...", "account_new", "");
    var g = setting(c, "Guest account", "Anyone can sign in; what they do isn't kept");
    switch(g, "guest", "guest", "");

    c = card("Rules for everyone");
    policy(c, "Lock the screen after", "Unless they choose their own", "all_lock", "LOCK_IDLE_TIMEOUT", 60, 0);
    var a = setting(c, "Administrators need a password", "");
    switch(a, "steps_admin", "steps", "MIN_STEPS_ADMIN");
    var s = setting(c, "Standard users need a password", "");
    switch(s, "steps_standard", "steps", "MIN_STEPS_STANDARD");
    policy(c, "Shortest PIN", "", "pin_length", "PIN_MIN_LENGTH", 1, 4);
    policy(c, "Shortest password", "", "password_length", "PASSWORD_MIN_LENGTH", 1, 4);
    policy(c, "Wrong passwords before a wait", "", "tries", "LOGIN_BACKOFF_AFTER", 1, 1);
    policy(c, "Longest wait", "It starts short and grows", "wait", "LOGIN_BACKOFF_MAX", 30, 1);
}

// The form for a new account ("New account...").
function page_new_account() {
    var r: element_ref = add element.row(Row, parent: body);
    add element.button(Btn, parent: r, label: "‹ Accounts", act: "page", arg: "admin");
    confirm_first();
    var c = card("");
    var n = setting(c, "Name", "To sign in with: small letters, digits, and . _ -");
    add element.field(Field, parent: n, id: "new_name", text: "anna", max_length: 32);
    var p = setting(c, "Password", "They choose their own when they first sign in. Leave it empty for none");
    add element.field(FieldSecret, parent: p, id: "new_password", text: "");
    var g = setting(c, "The password again", "");
    add element.field(FieldSecret, parent: g, id: "new_again", text: "");
    var k = setting(c, "What they may do", "An administrator can change everything here, and other people's accounts");
    add element.button(RoleChip, parent: k, label: "Standard", admin: false, act: "new_role", arg: "standard");
    add element.button(RoleChip, parent: k, label: "Admin", admin: true, act: "new_role", arg: "admin");
    add element.label(Trouble, parent: body, key: "new_error");
    var b: element_ref = add element.row(Row, parent: body);
    add element.button(BtnMain, parent: b, label: "Create account", act: "account_create", arg: "");
    button(b, "Cancel", "page", "admin");
}

// What an unused PC does. `on`: "battery" or "mains", each with its own.
function page_power_unused(title, on) {
    var c = card(title);
    var s = setting(c, "Turn the screen off after", "");
    steps(s, "screen_" + on, "idle", { on: on, what: "screen", by: -1 }, { on: on, what: "screen", by: 1 });
    var z = setting(c, "Sleep after", "");
    steps(z, "sleep_" + on, "idle", { on: on, what: "sleep", by: -1 }, { on: on, what: "sleep", by: 1 });
    if (now[lid]) {
        var l = valued(c, "When the lid closes", "lid_" + on);
        button(l, "Change...", "pick", "lid_" + on);
    }
}

function page_power() {
    if (now[laptop]) {
        page_power_battery();
    }
    var c = card("Power mode");
    part(c);
    var w: element_ref = add element.column(Pad, parent: c);
    var modes: element_ref = add element.row(Row, parent: w);
    for m in ["Efficient", "Balanced", "Performance"] {
        add element.button(Chip, parent: modes, label: m, chosen: now[power] == m, act: "power", arg: m);
    }
    add element.label(HelpOf, parent: w, key: "power_help");

    if (now[laptop]) {
        page_power_unused("When you're away, on battery", "battery");
        page_power_unused("When you're away, plugged in", "mains");
    } else {
        page_power_unused("When you're away", "mains");
    }
    add element.label(HelpOf, parent: body, key: "sleep_note", padding: (0, 2));
    note("Video, sound, copying and other work keep the PC awake. When it wakes, it asks for your password.");
}

function page_power_battery() {
    var c = card("");
    fact(c, "Battery", "battery");
}

function page_system() {
    var c = card("Updates");
    part(c);
    var u: element_ref = add element.column(Pad, parent: c);
    add element.label(NameOf, parent: u, key: "update");
    if (now[admin]) {
        if (now[update_next] != "") {
            var r: element_ref = add element.row(Row, parent: u);
            add element.button(BtnOf, parent: r, key: "update_button", act: "update", arg: "");
            if (now[update_next] == "install" or now[update_next] == "restart") {
                button(r, "Cancel", "update_cancel", "");
            }
        }
    } else {
        add element.label(Help, parent: u, help: "An administrator can look for updates.");
    }
    if (now[admin]) {
        var t = setting(c, "Test builds", "Newer and less tested. The VEILOS from before one is kept, to go back to.");
        switch(t, "update_test", "update_test", "");
        if (now[update_back] != "") {
            var b = setting(c, "The VEILOS from before this test build", "Your files, programs and settings stay.");
            button(b, "Go back to " + now[update_back], "update_back", "");
        }
    }

    c = card("How it runs");
    var m = setting(c, "Performance Mode", "Faster, with fewer checks between programs. Off is Security Mode.");
    switch(m, "performance", "mode", "");
    var s = setting(c, "Safe mode", "For when something keeps going wrong. The next start is as usual again.");
    button(s, "Restart in safe mode...", "safe_mode", "");

    c = card("About this computer");
    fact(c, "VEILOS", "version");
    fact(c, "Processor", "processor");
    fact(c, "Memory", "memory");
    fact(c, "Running for", "uptime");
}

function show_options() {
    for o in lists.choices {
        add element.button(Option, parent: options, label: o.name, chosen: o.on, act: "choose", arg: o.n);
    }
    if (len(lists.choices) == 0) {
        add element.label(Note, parent: options, help: "Nothing by that name.");
    }
}

// A list to choose from.
function page_pick() {
    var r: element_ref = add element.row(Row, parent: body);
    add element.button(Btn, parent: r, label: "‹ Back", act: "back", arg: "");
    if (now[pick_many]) {
        add element.field(FieldWide, parent: body, id: "find", text: "Type to find one");
    }
    options = add element.column(Options, parent: body);
    show_options();
}

var titles = {
    network: "Network", bluetooth: "Bluetooth", display: "Display", sound: "Sound", mouse: "Mouse and touchpad", personalise: "Personalise",
    accessibility: "Accessibility", account: "My account", time: "Time and keyboard",
    apps: "Apps", storage: "Storage", admin: "Accounts", power: "Power", system: "System",
    new_account: "New account",
};

// The page's content, in place of what's there.
function fill() {
    if (has_body) {
        destroy(body);
    }
    has_body = true;
    body = add element.column(Options, parent: content, flow: { axis: "vertical", justify: "start", align: "stretch", gap: 8 });
    add element.label(PageTitle, parent: body, title: if(page == "pick", now[pick_title], titles[page]));
    if (page == "network")       { page_network(); }
    if (page == "bluetooth")     { page_bluetooth(); }
    if (page == "display")       { page_display(); }
    if (page == "sound")         { page_sound(); }
    if (page == "mouse")         { page_mouse(); }
    if (page == "personalise")   { page_personalise(); }
    if (page == "accessibility") { page_accessibility(); }
    if (page == "account")       { page_account(); }
    if (page == "time")          { page_time(); }
    if (page == "apps")          { page_apps(); }
    if (page == "storage")       { page_storage(); }
    if (page == "admin")         { page_admin(); }
    if (page == "new_account")   { page_new_account(); }
    if (page == "power")         { page_power(); }
    if (page == "system")        { page_system(); }
    if (page == "pick")          { page_pick(); }
}

// A new page starts at its top.
function show_page() {
    if (has_content) {
        destroy(content);
    }
    has_content = true;
    has_body = false;
    content = add element.column(if(narrow, ContentNarrow, Content), parent: root, id: "content");
    fill();
}

function entry(label, name) {
    add element.button(Entry, parent: sidebar, label: label, act: "page", arg: name);
}

function show_all() {
    was_narrow = narrow;
    if (has_sidebar) {
        destroy(sidebar);
    }
    if (has_content) {
        destroy(content);
        has_content = false;
    }
    has_sidebar = true;
    sidebar = add element.column(if(narrow, SidebarNarrow, Sidebar), parent: root, id: "sidebar");
    entry("Network", "network");
    entry("Bluetooth", "bluetooth");
    entry("Display", "display");
    entry("Sound", "sound");
    entry("Mouse", "mouse");
    entry("Personalise", "personalise");
    entry("Accessibility", "accessibility");
    entry("My account", "account");
    entry("Time and keys", "time");
    entry("Apps", "apps");
    entry("Storage", "storage");
    add element.button(EntryAdmin, parent: sidebar, label: "Accounts", act: "page", arg: "admin");
    entry("Power", "power");
    entry("System", "system");
    show_page();
}

on_event show_page {
    show_page();
}

on_event lists_changed {
    if (narrow != was_narrow) {
        show_all();
        return;
    }
    // Typing in the box above the list goes on.
    if (page == "pick") {
        destroy(options);
        options = add element.column(Options, parent: body);
        show_options();
        return;
    }
    fill();
}

on_event start {
    root = add element.row(Root, position: (0, 0, 0));
    show_all();
}
