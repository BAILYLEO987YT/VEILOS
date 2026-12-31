// =============================================================
//  /System/ui/desktop.vsh
//
//  Default VEILOS desktop shell.
//
//  This file is BOTH the default configuration AND the
//  reference implementation for the VSH UI toolkit. It is
//  written to be read top to bottom as documentation.
//
//  If you are:
//    - A USER customising your desktop   -> read Sections 3-6
//    - IMPLEMENTING the toolkit in Rust  -> read all sections
//    - DEBUGGING shell behaviour         -> read Section 7
//
//  ---------------------------------------------------------
//  THE MODEL IN ONE PARAGRAPH
//  ---------------------------------------------------------
//  A UI element is declared as a typed variable (a
//  "definition"). Nothing renders until you `add` it, at which
//  point the runtime takes a snapshot and creates an on-screen
//  instance. You cannot mutate a live instance from code.
//
//  Three things can change on screen, and only three:
//
//    1. LIVE PROPERTIES re-evaluate when their inputs change.
//       text:       "{time()}"       updates every frame
//       background: THEME[accent]    updates when THEME changes
//       visible:    MENU_OPEN        updates when MENU_OPEN is
//                                    reassigned
//       icon:       ICONS[search]    an icon before the text (see
//                                    /ICONS.VSH); `picture:` is a
//                                    file whose own icon is shown
//                                    instead, if it has one
//
//    2. SNAPSHOT PROPERTIES are baked at publish, never change.
//       border_radius: 4
//       padding: (4, 8)
//       on_click: handle_start
//
//    3. STRUCTURAL CHANGES (adding/removing elements) require
//       destroy + add. Never mutate in place.
//
//  This is what "deterministic" means here: every screen change
//  comes from either a variable write or a live expression
//  re-evaluation, nothing else. No hidden mutation, no order of
//  operations surprises.
//
//  ---------------------------------------------------------
//  AUDITABILITY RULE
//  ---------------------------------------------------------
//  All state writes live in Section 7. Element scripts never
//  write variables directly; they call a top-level handler.
//  This means the entire search space for shell misbehaviour is
//  a handful of named functions. Keep it that way.
//
//  ---------------------------------------------------------
//  Z-ORDER RULE
//  ---------------------------------------------------------
//  z = 0 is the element's own level (default).
//  z = -1 sits at the parent's level.
//  z = -2 sits behind the parent.
//  z =  1 sits at the child's level.
//  z =  2 sits above the children.
//
//  Within the same z level, elements are drawn in insertion
//  order: first added is behind, last added is on top.
// =============================================================


// CHANGED (shell runtime): DARK is defined in the theme file, so it is
// imported here. Without this, `set THEME = DARK;` in `start` fails.
import "/THEMES/DARK.VSH";
// The icons: ICONS and APP_ICONS.
import "/ICONS.VSH";

// =============================================================
//  SECTION 1 - System variables
//
//  These are the OS-level settings the shell reads and writes.
//  They are defined here so the file is self-contained; a user
//  theme file may override them via `set` at boot.
// =============================================================

// --- Wallpaper -------------------------------------------------
// If WALLPAPER_PATH is unset, the desktop falls back to a flat
// background colour taken from THEME[background].
// Paths are UNIX-style, relative to filesystem root.
// CHANGED (shell runtime): the wallpaper is set in /config.vsh
// (WALLPAPER_PATH, WALLPAPER_POSITION). Setting it here as well
// replaced config's choice, and the old path
// "/System/wallpaper/default.jpg" does not exist (and is not an
// 8.3 name), so the desktop ended up with no wallpaper at all.
// Valid positions: STRETCH (default), CENTER, TILE, CROP,
//                  BASIC, WINDOW_FIT, WINDOW_CENTER

// --- Window tiling and the clipboard ---------------------------
// CHANGED: set in /config.vsh (WINDOW_TILES, WINDOW_SNAP,
// CLIPBOARD_..., with what each means). They were set here too,
// and as the shell runs after config.vsh, its values replaced
// config's: config's WINDOW_TILES of (2,1) was never used.

// --- Mesh offload ---------------------------------------------
// Controls whether worker threads may be offloaded to remote
// mesh nodes. Read live by the OffloadBroker on every submit.
// "disabled" | "ask" (default) | "always"
var MESH_OFFLOAD_POLICY: string = "ask";

// --- Shell state ----------------------------------------------
// These are read by element definitions as live expressions.
// The kernel updates CPU_USAGE, MEM_USAGE, NETWORK_UP and
// PERFORMANCE_MODE; the shell only reads them.
var MENU_OPEN:      bool  = false;   // start menu visibility
var NOTIFY_COUNT:   int   = 0;       // unread notifications
var CPU_USAGE:      float = 0.0;     // 0.0 - 100.0
var MEM_USAGE:      float = 0.0;     // 0.0 - 100.0
var CPU_TEMP:       string = "";     // " 45C", or "" with no sensor
var VOLUME_LEVEL:   int   = 65;      // 0 - 100
var VOLUME_MUTED:   bool  = false;   // the kernel updates it
var NETWORK_UP:     bool  = true;
var PERFORMANCE_MODE: bool = false; // Security (false) or Performance Mode; the kernel updates it
var KBD_SHORT:      string = "US";  // the keyboard layout in use; the kernel updates it
var KBD_COUNT:      int   = 1;       // how many layouts the user has
var BROWSER_LABEL:  string = "Get a browser";  // or the browser's name; the kernel updates it
var BROWSER_PICTURE: string = "";    // the browser's program, once there is one: its icon is shown
var SCREEN_WIDTH:   int   = 1024;    // the main display's, in the units sizes here are; the kernel updates it
var BATTERY_PRESENT:  bool = false;  // a laptop's battery; the kernel updates these
var BATTERY_LEVEL:    int  = 100;    // 0 - 100
var BATTERY_CHARGING: bool = false;
var NET_ADDRESS:   string = "";      // the PC's address; the kernel updates these
var NET_WIRED:     bool   = false;   // by cable, not Wi-Fi
var WIFI_PRESENT:  bool   = false;   // it has a Wi-Fi card
var WIFI_SIGNAL:   int    = 0;       // 1 (weak) to 4 (strong); 0: on no Wi-Fi
var BT = { present: false, ready: false, state: "", searching: false, busy: false, trouble: "",
           code: "", code_name: "", paired: [], near: [] };  // Bluetooth, as bluetooth() has it
var BT_OPEN:       bool   = false;   // its panel shows
var FOCUSED_WINDOW: int   = 0;       // the active window's id
var ONLINE_ASK:    int    = 0;       // the question about a program going online:
                                     // its number, 0 when there's none
var ONLINE_NAME:   string = "";      // the program,
var ONLINE_PATH:   string = "";      // where it is,
var ONLINE_PLACE:  string = "";      // what it wants to reach,
var ONLINE_MORE:   int    = 0;       // and how many questions come after
var online_block_ref: element_ref;   // its buttons
var online_allow_ref: element_ref;
var POWER_ASK:     string = "";      // what the question asks: "shutdown",
                                     // "restart", "sign_out"; "" for hidden

// Transient: holds references to open-window taskbar buttons.
// Populated and drained by handlers in Section 7.
var window_refs: list = [];
// Each open window's title now: { id, title }.
var window_titles: list = [];
// How many have a button on the taskbar.
var window_count:  int  = 0;


// =============================================================
//  SECTION 2 - Theme contract
//
//  A theme is any object exposing the keys below. The default
//  theme file at /System/ui/themes/dark.vsh defines them; drop
//  in your own and `set THEME = YOURS;` to switch.
//
//  The toolkit does NOT require any of these keys. An element
//  that references a missing key evaluates to a visible error
//  colour rather than crashing, so themes can be built
//  incrementally.
//
//  Key               Purpose
//  ----------------  ----------------------------------------
//  background        Base window and panel surface
//  foreground        Primary text
//  foreground_dim    Secondary text, tray indicators
//  accent            Primary action / selection colour
//  accent_hover      Accent on hover
//  danger            Destructive actions (shutdown, delete)
//  border            Panel borders, dividers, separators
//  surface_raised    Menus, dropdowns (one shade up)
//  surface_sunken    Inputs, wells (one shade down)
//  border_radius     Default corner radius in pixels
//  font_family       Default UI font name
//  font_size         Default body size in pixels
// =============================================================


// =============================================================
//  SECTION 3 - Reusable bases
//
//  Bases are element definitions that never get added directly.
//  They exist to be spread (`...Base`) into concrete elements.
//  Spread order matters: later keys override earlier ones, so
//  the pattern is always `...Parent, ...overrides`.
//
//  A base can itself spread another base; inheritance chains
//  arbitrarily deep. In this file:
//      Surface  ->  Button  ->  BarButton  ->  concrete buttons
// =============================================================

// -- Surface: the visual foundation for anything with a body ---
// Every themed element starts here. Concrete elements override
// the pieces they need; everything else cascades.
var Surface: element = {
    background:       THEME[background],
    border:           THEME[border],
    border_thickness: 0,
    border_radius:    THEME[border_radius],
    color:            THEME[foreground],
    font_family:      THEME[font_family],
    font_size:        THEME[font_size],
    padding:          0,
};

// -- Button: base for anything clickable ----------------------
// Adds cursor feedback and default padding. Concrete buttons
// extend this to set their own hover/pressed visuals.
var Button: element.button = {
    // CHANGED (shell runtime): removed `...Button,` - a definition cannot
    // spread itself (it does not exist yet), which made every button fail.
    ...Surface,
    padding: (4, 10),
    cursor:  "pointer",
    // A high-contrast theme outlines everything that takes a click, as
    // Windows' contrast themes do; otherwise the edge isn't drawn.
    border_thickness: 1,
    border:  if(THEME[high_contrast] == true, THEME[foreground], TRANSPARENT),
    // text_align defaults to "center" for buttons.
    // Every button inherits the same interaction behaviour:
    //   on_hover_enter raises the element by 1 visual level
    //   on_press        lowers it
    // Implemented by the runtime, not by scripts.
};

// -- BarButton: compact button for the taskbar -----------------
// Narrower padding, no fill, tighter radius. Used everywhere
// on the bar so the whole row feels coherent.
var BarButton: element.button = {
    ...Button,
    border_radius:    4,
    padding:          (4, 8),
    background:       TRANSPARENT,
};

// -- TrayButton: an icon in the tray, with text beside it if it
//    has a `label` ---------------------------------------------
// `tip` names what tip_text() says about it while the pointer is
// on it (Section 7). Tabular numerals, so digits do not jitter.
var TrayButton: element.button = {
    ...BarButton,
    size:           ("auto", 32),
    padding:        (0, 7),
    icon_size:      18,
    icon_gap:       6,
    font_size:      THEME[font_size] - 1,
    color:          THEME[foreground],
    font_features:  "tnum",
    on_hover_enter: show_tip,
    on_hover_leave: hide_tip,
};

// -- Tip: what a tray icon is, above it -------------------------
var Tip: element.label = {
    ...Surface,
    position:         (0, 40),
    anchor:           ("right", "bottom"),
    padding:          (6, 10),
    background:       THEME[surface_raised],
    border:           THEME[border],
    border_thickness: 1,
    border_radius:    6,
    shadow:           (0, 4, 12, #00000066),
    font_size:        THEME[font_size] - 1,
    text:             "{tip_text(tip)}",
};

// The same for a window's button, from its left edge.
var WindowTip: element.label = {
    ...Tip,
    anchor:    ("left", "bottom"),
    max_width: 480,
    text:      "{window_label(window_id)}",
};

// -- MenuItem: a full-width row for a menu of your own ----------
// Full width, left-aligned, generous padding.
var MenuItem: element.button = {
    ...Surface,
    size:         ("100%", 30),
    padding:      (0, 10),
    border_thickness: 1,
    border:       if(THEME[high_contrast] == true, THEME[foreground], TRANSPARENT),
    border_radius: 4,
    text_align:   "left",
    background:   TRANSPARENT,
};

// -- TrayDivider: a 1px vertical separator ---------------------
var TrayDivider: element.divider = {
    size:       (1, 16),
    background: THEME[border],
    // Divider has no other properties. It is a straight line.
};


// The settings panel (accounts, sign-in policy, idle lock). It
// builds on the bases above; settings_build() adds it in Section 8
// and the Settings menu item opens it.
import "/SETTINGS.VSH";


// =============================================================
//  SECTION 4 - Taskbar
//
//  The taskbar is a horizontal row pinned to the bottom of the
//  screen. It contains two flow groups:
//
//      [ left group ] ............ [ right group ]
//
//  The two groups are pushed to opposite ends by the parent's
//  `justify: "space_between"`. Neither group needs coordinates;
//  the flow engine places them.
//
//  Children added to a flow container WITHOUT a `position:`
//  argument are auto-placed in insertion order. Children added
//  WITH a `position:` argument are absolutely positioned inside
//  the container, ignoring flow. Mixing the two is allowed.
// =============================================================

// -- Desktop root ----------------------------------------------
// Full-screen container. Everything else hangs off this.
var DesktopRoot: element.panel = {
    size:       ("100%", "100%"),
    background: THEME[background],
    // Background image is composited by the runtime from
    // WALLPAPER_PATH / WALLPAPER_POSITION, layered under
    // everything else in this panel. It is not an element.
};

// -- Taskbar ---------------------------------------------------
// As high as you like: windows, flyouts and notifications keep off
// whatever it takes.
var TASKBAR_HEIGHT: int = 40;

var Taskbar: element.row = {
    ...Surface,
    size:             ("100%", TASKBAR_HEIGHT),
    border_thickness: (1, 0, 0, 0),   // top edge only
    border_radius:    0,
    reserve:          "bottom",       // windows keep off it
    // A bar (`reserve`) is hidden while a window fills the whole screen (a
    // film, a game), except while Start or a tray panel is open. To keep it:
    //     over_full_screen: true,
    // Other elements stay; `over_full_screen: false` hides one as well.
    flow: {
        axis:    "horizontal",
        justify: "space_between",
        align:   "center",
        padding: (0, 4),
    },
};

// -- Taskbar left group ----------------------------------------
// Start, Search, and the dynamic window list.
var TaskbarLeft: element.row = {
    flow: {
        axis:    "horizontal",
        justify: "start",
        align:   "center",
        gap:     4,
        padding: (0, 6),
    },
};

// -- Taskbar right group ---------------------------------------
// Tray indicators and the clock, packed to the right edge.
var TaskbarRight: element.row = {
    flow: {
        axis:    "horizontal",
        justify: "end",
        align:   "center",
        gap:     4,
        padding: (0, 6),
    },
};

// -- Window list container -------------------------------------
// Empty row that handlers in Section 7 append window buttons to.
// Making it a dedicated container keeps window buttons visually
// separated from the Start/Search buttons on the left.
var WindowList: element.row = {
    flow: {
        axis:    "horizontal",
        justify: "start",
        align:   "center",
        gap:     2,
        padding: (0, 4),
    },
};

// -- Start button ----------------------------------------------
// Live expressions, so it lights up while the menu is open without
// republishing the button.
var StartButton: element.button = {
    ...BarButton,
    size:       ("auto", 32),
    padding:    (0, if(bar_is_tight(), 9, 12)),
    icon:       ICONS[start],
    icon_color: if(MENU_OPEN, THEME[on_accent], THEME[accent_hover]),
    label:      if(bar_is_tight(), "", "Start"),
    color:      if(MENU_OPEN, THEME[on_accent], THEME[foreground]),
    background: if(MENU_OPEN, THEME[accent], TRANSPARENT),
    on_click:   handle_start_click,
};

// -- Search button ---------------------------------------------
// Opens Search, which finds apps, settings and files. It isn't part
// of the shell; the shell just launches it.
var SearchButton: element.button = {
    ...BarButton,
    size:     ("auto", 32),
    padding:  (0, if(bar_is_tight(), 9, 12)),
    icon:     ICONS[search],
    label:    if(bar_is_tight(), "", "Search"),
    on_click: handle_search_click,
};

// -- Per-window taskbar button ---------------------------------
// One instance per open window; the active window's is filled. Its
// `window_id`, `app` (one of VEILOS's own: "files") and `picture`
// (a program's file, whose icon it shows) are given when it is
// added - see Section 7. When there are many they get narrower,
// and before a title is too short to read, only the icons show
// (bar_is_tight and bar_is_full, Section 7).
var WindowButton: element.button = {
    ...BarButton,
    size:       ("auto", 32),
    padding:    (0, if(bar_is_tight(), 8, 10)),
    min_width:  38,
    max_width:  200,
    text_align: "left",
    icon:       app_icon(app),
    icon_gap:   if(bar_is_tight(), 6, 8),
    label:      if(bar_is_full(), "", window_label(window_id)),
    color:      if(FOCUSED_WINDOW == window_id, THEME[foreground], THEME[foreground_dim]),
    background: if(FOCUSED_WINDOW == window_id, THEME[surface_raised], TRANSPARENT),
    border:     if(FOCUSED_WINDOW == window_id, THEME[border], TRANSPARENT),
    on_click:   handle_window_click,
    // Its whole title, for when the button is too narrow for it.
    on_hover_enter: show_window_tip,
    on_hover_leave: hide_tip,
};

// -- Tray: volume ----------------------------------------------
var VolumeButton: element.button = {
    ...TrayButton,
    icon:     if(VOLUME_MUTED or VOLUME_LEVEL == 0, ICONS[volume_off],
                 if(VOLUME_LEVEL < 40, ICONS[volume_low], ICONS[volume])),
    on_click: { open_tray("volume"); },
};

// -- Tray: keyboard layout -------------------------------------
// The layout in use (KBD_SHORT, kept by the kernel), shown when the
// user has more than one; clicking goes to the next, as Win+Space.
var KeyboardButton: element.button = {
    ...TrayButton,
    label:    "{KBD_SHORT}",
    visible:  KBD_COUNT > 1,
    on_click: { launch("keyboard"); },
};

// -- Tray: network ---------------------------------------------
var NetworkButton: element.button = {
    ...TrayButton,
    icon:     if(not NETWORK_UP, ICONS[offline], if(NET_WIRED, ICONS[cable], ICONS[wifi])),
    // On Wi-Fi it's the dim part; WifiSignal over it is the lit one.
    icon_color: if(NETWORK_UP and not NET_WIRED,
                   if(THEME[high_contrast] == true, TRANSPARENT, THEME[border]), THEME[foreground]),
    on_click: { open_tray("network_settings"); },
};

// How strong the Wi-Fi is: as much of its icon as WIFI_SIGNAL says.
var WifiSignal: element.icon = {
    position:  (0, 0),
    anchor:    ("center", "center"),
    size:      (18, 18),
    icon_size: 18,
    visible:   NETWORK_UP and not NET_WIRED,
    color:     THEME[foreground],
    icon:      wifi_icon(WIFI_SIGNAL),
};

// -- Tray: Bluetooth -------------------------------------------
// On a PC that has it; lit while something is connected. Clicking
// opens its panel (BluetoothPanel).
var BluetoothButton: element.button = {
    ...TrayButton,
    icon:       ICONS[bluetooth],
    icon_color: if(bluetooth_on(BT) == "", THEME[foreground], THEME[accent_hover]),
    visible:    BT[present],
    on_click:   { hide_tip(); toggle_bluetooth(); },
};

// -- Tray: battery ---------------------------------------------
// Only on a laptop with its battery in. Clicking opens its flyout,
// with the brightness slider.
var BatteryButton: element.button = {
    ...TrayButton,
    icon:       battery_icon(BATTERY_LEVEL, BATTERY_CHARGING),
    icon_size:  22,
    icon_color: if(BATTERY_LEVEL <= 15 and not BATTERY_CHARGING, THEME[danger], THEME[foreground]),
    label:      "{format(int, BATTERY_LEVEL)}%",
    visible:    BATTERY_PRESENT,
    on_click:   { open_tray("battery"); },
};

// -- Tray: Security / Performance Mode --------------------------
// PERFORMANCE_MODE is kept up to date by the kernel. Performance
// Mode relaxes protections, so it is named, in the danger colour.
// Clicking opens Settings' System page, which switches it.
var ModeButton: element.button = {
    ...TrayButton,
    icon:     if(PERFORMANCE_MODE, ICONS[performance], ICONS[secure]),
    label:    "{if(PERFORMANCE_MODE, \"Performance\", \"\")}",
    color:    if(PERFORMANCE_MODE, THEME[danger], THEME[foreground]),
    on_click: { hide_tip(); handle_settings_page("system"); },
};

// -- Tray: CPU --------------------------------------------------
// The whole PC's, as the Task Manager has it, which a click opens.
var CpuButton: element.button = {
    ...TrayButton,
    icon:      ICONS[cpu],
    label:     "{format(float, CPU_USAGE, 0)}%{CPU_TEMP}",
    min_width: 64,
    on_click:  { hide_tip(); launch("taskmgr"); },
};

// -- Tray: notifications ---------------------------------------
// How many came since the notification centre was last opened
// (NOTIFY_COUNT, kept by the kernel); hidden at none. Clicking
// opens the notification centre, as the clock does.
var NotifyButton: element.button = {
    ...TrayButton,
    icon:     ICONS[bell],
    label:    "{format(int, NOTIFY_COUNT)}",
    color:    THEME[accent_hover],
    visible:  NOTIFY_COUNT > 0,
    on_click: { open_tray("notifications"); },
};

// -- Tray: clock -----------------------------------------------
// The time over the date. %H:%M is 24-hour time; %I:%M %p is
// 12-hour. Add :%S if you want ticking seconds; it redraws the
// clock every second.
var ClockLabel: element.label = {
    ...Surface,
    background:     TRANSPARENT,
    padding:        (0, 8),
    wrap:           true,
    align:          "right",
    font_size:      THEME[font_size] - 2,
    font_features:  "tnum",
    text:           "{time(\"%H:%M\")}\n{time(\"%d %b %Y\")}",
    on_click:       handle_clock_click,
};


// =============================================================
//  SECTION 5 - Start menu
//
//  A floating menu anchored to the bottom-left corner, above
//  the taskbar. Its visibility is bound to MENU_OPEN via a live
//  expression, so flipping the variable shows and hides it
//  without republishing - the structure stays put.
//
//  The menu body uses a `flow` column with `align: "stretch"`,
//  which makes every child fill the menu's width. Menu items
//  therefore do not need their own width set.
// =============================================================

var StartMenu: element.menu = {
    ...Surface,
    visible:          MENU_OPEN,        // live expression
    position:         (8, TASKBAR_HEIGHT + 8, 0),   // from the left and the bottom
    anchor:           ("left", "bottom"),
    // As tall as what's in it, up to the top of the screen. Then the
    // apps scroll (StartList).
    size:             (408, "auto"),
    max_height:       "100% - {format(int, TASKBAR_HEIGHT + 16)}",
    // A click outside the menu, or Esc, closes it.
    on_dismiss:       handle_menu_dismiss,
    // Typing while it's open searches, from the first letter.
    type_to_search:   true,
    background:       THEME[surface_raised],
    border_thickness: 1,
    border_radius:    10,
    shadow:           (0, 8, 24, #00000088),
    flow: {
        axis:    "vertical",
        justify: "start",
        align:   "stretch",
        gap:     4,
        padding: (12, 8),
    },
};

// The apps, the programs you installed and what you pinned, over the
// power buttons: this part scrolls when there are more than fit.
// Its bar goes in its right padding, at the menu's edge; the rest of
// the padding is room for the focus ring, which is cut off at its edge.
var StartList: element.column = {
    size:   (400, "auto"),
    scroll: true,
    flow: {
        axis:    "vertical",
        justify: "start",
        align:   "stretch",
        gap:     4,
        padding: (0, 12, 4, 4),
    },
};

// -- Menu: the apps ---------------------------------------------
// In this order, START_COLUMNS to a row. To add, remove or move
// one, edit this list: `app` is a name launch() knows, and its icon
// is in /ICONS.VSH. "browser" and "settings" open those.
var START_COLUMNS: int = 4;
var START_APPS: list = [
    { app: "files",     title: "File Manager" },
    { app: "browser",   title: "Browser" },
    { app: "terminal",  title: "Terminal" },
    { app: "editor",    title: "Text Editor" },
    { app: "music",     title: "Music" },
    { app: "clipboard", title: "Clipboard" },
    { app: "taskmgr",   title: "Task Manager" },
    { app: "logs",      title: "Logs" },
    { app: "settings",  title: "Settings" },
];

// A heading: "Apps", "Pinned".
var MenuHeading: element.label = {
    ...Surface,
    background:  TRANSPARENT,
    padding:     (2, 6),
    font_size:   THEME[font_size] - 1,
    color:       THEME[foreground_dim],
};

var TileRow: element.row = {
    flow: { axis: "horizontal", justify: "start", align: "center", gap: 0 },
};

// One app or pin: its icon over its name. A right click has "Add
// shortcut to desktop" (app_menu), or a pin's own menu. `app`, or
// for a pin `pin_target`, is given when it is added.
var Tile: element.button = {
    ...Button,
    size:          (96, 78),
    padding:       0,
    background:    TRANSPARENT,
    border_radius: 8,
    flow: {
        axis:    "vertical",
        justify: "center",
        align:   "center",
        gap:     5,
    },
};

var AppTile: element.button = {
    ...Tile,
    on_click:       handle_tile_click,
    on_right_click: handle_tile_menu,
};

// `tile_color` and `icon` (or a pin's `picture`) are given too.
var TileIcon: element.icon = {
    size:             (40, 40),
    icon_size:        24,
    color:            #ffffff,
    background:       if(THEME[high_contrast] == true, TRANSPARENT, tile_color),
    border_radius:    10,
};

// A pin with a picture of its own has no tile behind it.
var PinPicture: element.icon = {
    size:      (40, 40),
    icon_size: 32,
    color:     THEME[foreground],
    icon:      APP_ICONS[program][icon],
};

// The browser's tile, until there is one; then its own picture.
var BrowserIcon: element.icon = {
    ...TileIcon,
    visible: BROWSER_PICTURE == "",
};

var BrowserPicture: element.icon = {
    ...PinPicture,
    picture: BROWSER_PICTURE,
    visible: BROWSER_PICTURE != "",
};

var TileLabel: element.label = {
    ...Surface,
    background: TRANSPARENT,
    size:       ("100%", "auto"),
    padding:    (0, 2),
    align:      "center",
    font_size:  THEME[font_size] - 2,
    // The browser's is "Get a browser" until there is one
    // (sys/browser), then its name.
    text:       if(title == "Browser", BROWSER_LABEL, title),
};

// -- Menu: pinned ----------------------------------------------
// What the user pinned with "Pin to Start" (a File Manager's or
// the desktop's menu on a file, program or folder). pins() lists
// them; the list is rebuilt on `pins_changed` (Section 7). The
// heading and the list show only when something is pinned.
var pin_count: int = 0;
var pin_refs:  list = [];
var pin_list_ref: element_ref;

var PinHeading: element.label = {
    ...MenuHeading,
    visible: pin_count > 0,
    text:    "Pinned",
};

var PinList: element.column = {
    visible: pin_count > 0,
    size:    ("100%", "auto"),
    flow: {
        axis:    "vertical",
        justify: "start",
        align:   "stretch",
        gap:     0,
    },
};

var PinTile: element.button = {
    ...Tile,
    on_click:       handle_pin_click,
    on_right_click: handle_pin_menu,
};

// -- Menu: installed --------------------------------------------
// The programs you installed, by name: programs() lists the
// shortcuts their installers made, and VEILOS packages. The list is
// rebuilt on `programs_changed` (Section 7). A click opens one; a
// right click has Remove, which goes to Settings.
var program_count: int = 0;
var program_refs:  list = [];
var program_list_ref: element_ref;

var ProgramHeading: element.label = {
    ...MenuHeading,
    visible: program_count > 0,
    text:    "Installed",
};

var ProgramList: element.column = {
    ...PinList,
    visible: program_count > 0,
};

var MenuDivider: element.divider = {
    size:       ("100%", 1),
    background: THEME[border],
    // Margin is deliberately zero; the menu's own flow gap
    // provides the vertical rhythm.
};

// -- Menu: power ------------------------------------------------
// Along the bottom, each an icon over its name. Those that end the
// session ask first (PowerQuestion).
var PowerRow: element.row = {
    size: ("100%", "auto"),
    flow: { axis: "horizontal", justify: "space_between", align: "center", padding: (0, 4) },
};

var PowerButton: element.button = {
    ...Tile,
    size:     (70, 54),
    on_click: handle_power_click,
};

var PowerIcon: element.icon = {
    size:      (20, 20),
    icon_size: 20,
    color:     if(power == "shutdown", THEME[danger], THEME[foreground]),
};

var PowerLabel: element.label = {
    ...TileLabel,
    text: title,
};

// -- The question before the session ends -----------------------
// In the middle of the screen, until it's answered. Cancel is
// first, so Enter pressed by mistake ends nothing; a click
// elsewhere or Esc is Cancel too.
var PowerQuestion: element.menu = {
    ...Surface,
    visible:          POWER_ASK != "",
    position:         (0, 0, 0),
    anchor:           ("center", "center"),
    size:             (380, "auto"),
    on_dismiss:       handle_power_cancel,
    background:       THEME[surface_raised],
    border_thickness: 1,
    border_radius:    10,
    shadow:           (0, 8, 24, #00000088),
    flow: {
        axis:    "vertical",
        justify: "start",
        align:   "stretch",
        gap:     10,
        padding: 20,
    },
};

var QuestionTitle: element.label = {
    ...Surface,
    background:  TRANSPARENT,
    font_size:   THEME[font_size] + 4,
    icon_size:   24,
    icon_gap:    10,
    icon:        power_icon(POWER_ASK),
    text:        "{power_question(POWER_ASK)}",
};

var QuestionText: element.label = {
    ...Surface,
    background: TRANSPARENT,
    wrap:       true,
    color:      THEME[foreground_dim],
    text:       "Open programs close. Those with unsaved work ask you to save it first.",
};

var QuestionButtons: element.row = {
    size: ("100%", "auto"),
    flow: { axis: "horizontal", justify: "end", align: "center", gap: 10 },
};

var QuestionCancel: element.button = {
    ...Button,
    size:     (110, 34),
    border:   THEME[border],
    label:    "Cancel",
    on_click: handle_power_cancel,
};

var QuestionGo: element.button = {
    ...Button,
    size:       (130, 34),
    background: if(POWER_ASK == "shutdown", THEME[danger], THEME[accent]),
    color:      THEME[on_accent],
    label:      "{power_name(POWER_ASK)}",
    on_click:   handle_power_go,
};

// -- The question before a program goes online ------------------
// Near the top of the screen, until it's answered: the program
// waits, and everything else goes on. The answer is kept, and
// Settings, Apps changes it. Only a click here can give it (see
// on_event ask_online).
var OnlineQuestion: element.menu = {
    ...Surface,
    visible:          ONLINE_ASK != 0,
    position:         (0, 72, 0),
    anchor:           ("center", "top"),
    size:             (420, "auto"),
    background:       THEME[surface_raised],
    border_thickness: 1,
    border_radius:    10,
    shadow:           (0, 8, 24, #00000088),
    flow: {
        axis:    "vertical",
        justify: "start",
        align:   "stretch",
        gap:     10,
        padding: 20,
    },
};

var OnlineHead: element.row = {
    size: ("100%", "auto"),
    flow: { axis: "horizontal", justify: "start", align: "center", gap: 12 },
};

// The program's own icon, or a plain one if it has none.
var OnlinePicture: element.icon = {
    size:      (40, 40),
    icon_size: 32,
    color:     THEME[foreground],
    icon:      APP_ICONS[program][icon],
    picture:   ONLINE_PATH,
};

var OnlineTitle: element.label = {
    ...Surface,
    background: TRANSPARENT,
    size:       ("100% - 52", "auto"),
    wrap:       true,
    font_size:  THEME[font_size] + 4,
    text:       "Let {ONLINE_NAME} go online?",
};

var OnlineText: element.label = {
    ...QuestionText,
    size:  ("100%", "auto"),
    color: THEME[foreground],
    text:  "It wants to reach {ONLINE_PLACE}. Your answer is remembered, and you can change it in Settings, Apps.",
};

var OnlinePath: element.label = {
    ...QuestionText,
    size: ("100%", "auto"),
    text: "{ONLINE_PATH}",
};

var OnlineMore: element.label = {
    ...QuestionText,
    size:    ("100%", "auto"),
    visible: ONLINE_MORE > 0,
    text:    if(ONLINE_MORE == 1, "1 more program is waiting to ask.", "{ONLINE_MORE} more programs are waiting to ask."),
};

var OnlineBlock: element.button = {
    ...QuestionCancel,
    label:    "Block",
    on_click: handle_online_block,
};

var OnlineAllow: element.button = {
    ...QuestionGo,
    size:       (110, 34),
    background: THEME[accent],
    label:      "Allow",
    on_click:   handle_online_allow,
};

// -- Bluetooth's panel ------------------------------------------
// Above the tray: the devices paired with this PC, to connect or
// disconnect, and those around to pair with. Settings, Bluetooth
// has the same, and forgets them. What's in it is added by
// fill_bluetooth() (Section 7).
var BluetoothPanel: element.menu = {
    ...Surface,
    visible:          BT_OPEN,
    position:         (8, TASKBAR_HEIGHT + 8, 0),
    anchor:           ("right", "bottom"),
    size:             (360, "auto"),
    on_dismiss:       close_bluetooth,
    background:       THEME[surface_raised],
    border_thickness: 1,
    border_radius:    10,
    shadow:           (0, 8, 24, #00000088),
    flow: { axis: "vertical", justify: "start", align: "stretch", gap: 8, padding: 14 },
};

var BluetoothList: element.column = {
    size: ("100%", "auto"),
    flow: { axis: "vertical", justify: "start", align: "stretch", gap: 6 },
};

var BluetoothHead: element.row = {
    size: ("100%", "auto"),
    flow: { axis: "horizontal", justify: "space_between", align: "center", gap: 8 },
};

var BluetoothTitle: element.label = {
    ...Surface,
    background: TRANSPARENT,
    font_size:  THEME[font_size] + 3,
    text:       "Bluetooth",
};

// A device: its icon, its name over how it is, and a button.
var DeviceRow: element.row = {
    size:       ("100%", "auto"),
    min_height: 46,
    flow:       { axis: "horizontal", justify: "start", align: "center", gap: 10 },
};

var DeviceIcon: element.icon = {
    size:      (24, 24),
    icon_size: 22,
    color:     if(lit, THEME[accent_hover], THEME[foreground_dim]),
};

var DeviceWords: element.column = {
    size: ("100% - 148", "auto"),
    flow: { axis: "vertical", justify: "start", align: "stretch", gap: 1 },
};

var DeviceName: element.label = {
    ...Surface,
    background: TRANSPARENT,
    size:       ("100%", "auto"),
    wrap:       true,
    text:       title,
};

var DeviceState: element.label = {
    ...DeviceName,
    font_size: THEME[font_size] - 2,
    color:     THEME[foreground_dim],
};

// `what` and `address` are given too: see bluetooth_do().
var DeviceButton: element.button = {
    ...Button,
    size:       (104, 30),
    padding:    0,
    font_size:  THEME[font_size] - 1,
    border:     if(THEME[high_contrast] == true, THEME[foreground], THEME[border]),
    background: THEME[background],
    on_click:   handle_device,
};

var DeviceButtonMain: element.button = {
    ...DeviceButton,
    background: THEME[accent],
    color:      THEME[on_accent],
};

var BluetoothWords: element.label = {
    ...Surface,
    background: TRANSPARENT,
    size:       ("100%", "auto"),
    wrap:       true,
    font_size:  THEME[font_size] - 1,
    color:      THEME[foreground_dim],
    text:       title,
};

// What went wrong.
var BluetoothTrouble: element.label = {
    ...BluetoothWords,
    color: THEME[foreground],
    padding: (8, 10),
    background: THEME[surface_sunken],
};

// -- The question while pairing ---------------------------------
// Some devices show six digits, and so does the PC: the same on
// both says that it's that device, and nobody between. Shown until
// it's answered, or a minute has gone.
var CodeQuestion: element.menu = {
    ...Surface,
    visible:          BT[code] != "",
    position:         (0, 72, 0),
    anchor:           ("center", "top"),
    size:             (380, "auto"),
    background:       THEME[surface_raised],
    border_thickness: 1,
    border_radius:    10,
    shadow:           (0, 8, 24, #00000088),
    flow: { axis: "vertical", justify: "start", align: "stretch", gap: 10, padding: 20 },
};

var CodeTitle: element.label = {
    ...QuestionTitle,
    icon: ICONS[bluetooth],
    text: "Pair with {BT[code_name]}?",
};

var CodeDigits: element.label = {
    ...Surface,
    background:    TRANSPARENT,
    size:          ("100%", "auto"),
    align:         "center",
    font_size:     THEME[font_size] + 16,
    font_features: "tnum",
    text:          "{BT[code]}",
};

var CodeText: element.label = {
    ...QuestionText,
    size: ("100%", "auto"),
    text: "Pair only if it shows the same number.",
};

var CodeNo: element.button = {
    ...QuestionCancel,
    label:    "Don't pair",
    on_click: { bluetooth_do("no", ""); },
};

var CodeYes: element.button = {
    ...QuestionGo,
    background: THEME[accent],
    label:      "It's the same",
    on_click:   { bluetooth_do("yes", ""); },
};


// =============================================================
//  SECTION 6 - Dynamic elements
//
//  Window taskbar buttons are the shell's one dynamic element
//  list. They are the canonical example of the "structural
//  change" pattern: destroy + add, never mutate.
//
//  The runtime exposes two system events for this:
//      window_opened(id, title)
//      window_title_changed(id, title)
//      window_closed(id)
//
//  Handlers for these events live in Section 7. Every button
//  created here is tracked in `window_refs` so the close handler
//  can find it by id later.
// =============================================================

// The definition itself lives in Section 4 (WindowButton). It
// reads `window_id` and `window_title`, which the runtime
// injects into each instance at publish time.


// =============================================================
//  SECTION 7 - Top-level handlers
//
//  Every state write in the shell goes through a function in
//  this section. Element scripts call these by name; they never
//  write a variable directly.
//
//  Why: when the shell misbehaves, the entire search space is
//  this section. That is the whole point.
//
//  Naming convention: handle_* for UI events, on_event blocks
//  for system events (start, shutdown, etc).
// =============================================================

// -- Start menu ------------------------------------------------

function handle_start_click() {
    // MENU_OPEN is read by the StartButton label (live) and by
    // the StartMenu visible property (live). Flipping it is the
    // only action needed; the rest of the shell reacts.
    MENU_OPEN = not MENU_OPEN;
}

// A click outside the open menu, or Esc.
function handle_menu_dismiss() {
    MENU_OPEN = false;
}

// The Windows key pressed alone, or Ctrl+Esc: the same as the
// Start button. (A shell without this handler has MENU_OPEN
// flipped by the kernel instead.)
on_event start_key {
    handle_start_click();
}

// Settings asked for by the kernel: Search's results, the desktop's
// Personalise; `page` is the page to show ("" for the last one).
on_event open_settings(page) {
    handle_settings_page(page);
}

// The signed-in user's theme and accent (Settings, Personalise): the
// kernel reads their theme file and puts their accent in. Nothing to do
// with nobody signed in, or if it couldn't be read (said in a
// notification): the theme stays as it is.
function apply_personal() {
    var t = personal_theme();
    if (len(t) > 0) {
        set THEME = t;
    }
}

on_event login(user) {
    apply_personal();
}

// -- Search ----------------------------------------------------

function handle_search_click() {
    // Search app owns its own window. The shell just launches it
    // and closes the menu.
    MENU_OPEN = false;
    launch("search");
}

// -- Window list -----------------------------------------------

function handle_window_click(self) {
    // `self` is a reference to the button instance that fired.
    // Every window button carries its window's id as a
    // published property, so we can look it up directly.
    // The active window's button minimizes it; any other brings
    // its window to the front.
    toggle_window(self[window_id]);
}

// What a window's button says: its title now.
function window_label(id) {
    for w in window_titles {
        if (w.id == id) {
            return w.title;
        }
    }
    return "";
}

// The taskbar's room for window buttons is what Start, Search, the
// tray and the clock leave. With too little for the titles, Start and
// Search give up their words (tight); with too little even then, the
// titles go, and the icons and the tips are left (full). Larger text
// needs more, and what the tray shows only at times takes some.
function bar_room() {
    return SCREEN_WIDTH - if(NOTIFY_COUNT > 0, 45, 0) - if(BATTERY_PRESENT, 60, 0);
}

function bar_is_tight() {
    return window_count * 10 * THEME[font_size] > bar_room() - 490;
}

function bar_is_full() {
    return window_count * 15 * THEME[font_size] / 2 > bar_room() - 375;
}

// The titles without window `id`'s.
function titles_but(id) {
    var rest = [];
    for w in window_titles {
        if (w.id != id) {
            rest.append(w);
        }
    }
    return rest;
}

// `app` is one of VEILOS's own ("files"; "" for others), and
// `program` the file a program runs from ("" for VEILOS's own).
on_event window_opened(id, title, app, program) {
    window_titles.append({ id: id, title: title });
    var btn: element_ref = add element.button(
        WindowButton,
        parent:      window_list_ref,
        id:          "win_" + id,
        window_id:   id,
        app:         app,
        picture:     program,
    );
    window_refs.append(btn);
    window_count = len(window_refs);
}

on_event window_title_changed(id, title) {
    // The button reads window_titles, so it stays where it is.
    var titles = titles_but(id);
    titles.append({ id: id, title: title });
    window_titles = titles;
}

on_event window_closed(id) {
    // Find the button whose window_id matches, destroy it, and
    // remove it from the tracking list. This is the ONLY way to
    // remove a window button - never mutate in place.
    hide_tip();
    window_titles = titles_but(id);
    for ref in window_refs {
        if (ref[window_id] == id) {
            destroy(ref);
            window_refs.remove(ref);
            break;
        }
    }
    window_count = len(window_refs);
}

// -- Icons -----------------------------------------------------

// One of VEILOS's apps' (or "folder", "file"), else a program's.
function app_icon(app) {
    if (APP_ICONS.has(app)) {
        return APP_ICONS[app][icon];
    }
    return APP_ICONS[program][icon];
}

function app_color(app) {
    if (APP_ICONS.has(app)) {
        return APP_ICONS[app][color];
    }
    return APP_ICONS[program][color];
}

function wifi_icon(signal) {
    if (signal == 1) { return ICONS[wifi_1]; }
    if (signal == 2) { return ICONS[wifi_2]; }
    if (signal == 3) { return ICONS[wifi_3]; }
    return ICONS[wifi];
}

function wifi_words(signal) {
    if (signal == 1) { return "weak signal"; }
    if (signal == 2) { return "fair signal"; }
    if (signal == 3) { return "good signal"; }
    return "strong signal";
}

function battery_icon(level, charging) {
    if (charging) { return ICONS[battery_charging]; }
    if (level <= 10) { return ICONS[battery_0]; }
    if (level <= 35) { return ICONS[battery_1]; }
    if (level <= 60) { return ICONS[battery_2]; }
    if (level <= 85) { return ICONS[battery_3]; }
    return ICONS[battery_4];
}

// -- Tray ------------------------------------------------------

// What a tray icon is, in words, while the pointer is on it.
function tip_text(tip) {
    if (tip == "volume") {
        if (VOLUME_MUTED) { return "Volume: muted"; }
        return "Volume: {VOLUME_LEVEL}%";
    }
    if (tip == "network") {
        if (not NETWORK_UP) {
            return if(WIFI_PRESENT, "Not connected. Click to join Wi-Fi", "Not connected. Is the network cable in?");
        }
        if (NET_WIRED) { return "Connected by cable: {NET_ADDRESS}"; }
        return "Connected by Wi-Fi, {wifi_words(WIFI_SIGNAL)}: {NET_ADDRESS}";
    }
    if (tip == "bluetooth") {
        var on = bluetooth_on(BT);
        return if(on == "", "Bluetooth: nothing connected", "Bluetooth: {on}");
    }
    if (tip == "battery") {
        return "Battery: {BATTERY_LEVEL}%{if(BATTERY_CHARGING, \", charging\", \"\")}";
    }
    if (tip == "mode") {
        if (PERFORMANCE_MODE) { return "Performance Mode: some protections are off. Click to change"; }
        return "Security Mode: all protections are on";
    }
    if (tip == "cpu") { return "Processor use{if(CPU_TEMP == \"\", \"\", \" and temperature\")}. Click for the Task Manager"; }
    if (tip == "keyboard") { return "Keyboard layout. Click for the next"; }
    return "New notifications";
}

// One at a time, added above the icon and taken away again.
var tip_ref: element_ref;
var tip_shown: bool = false;

function show_tip(self) {
    hide_tip();
    tip_ref = add element.label(Tip, parent: self, tip: self[tip]);
    tip_shown = true;
}

function show_window_tip(self) {
    hide_tip();
    tip_ref = add element.label(WindowTip, parent: self, window_id: self[window_id]);
    tip_shown = true;
}

function hide_tip() {
    if (tip_shown) {
        tip_shown = false;
        destroy(tip_ref);
    }
}

// One of the tray's flyouts, where the tip was.
function open_tray(name) {
    hide_tip();
    launch(name);
}

function handle_clock_click() {
    // The notification centre, with the date at its top.
    launch("notifications");
}

// -- Bluetooth -------------------------------------------------

// The connected devices' names, or "".
function bluetooth_on(b) {
    var names: string = "";
    for d in b.paired {
        if (d.connected) {
            names = names + if(names == "", "", ", ") + d.name;
        }
    }
    return names;
}

var bt_panel_ref: element_ref;
var bt_list_ref:  element_ref;
var bt_filled:    bool = false;

function open_bluetooth() {
    MENU_OPEN = false;
    fill_bluetooth();
    BT_OPEN = true;
}

function close_bluetooth() {
    BT_OPEN = false;
}

function toggle_bluetooth() {
    if (BT_OPEN) {
        close_bluetooth();
    } else {
        open_bluetooth();
    }
}

// How a paired device is, in words.
function device_state(d) {
    if (d.doing == "pairing")    { return "Pairing..."; }
    if (d.doing == "connecting") { return "Connecting..."; }
    if (d.playing)   { return "Connected. Sound plays on it"; }
    if (d.connected) { return "Connected, no sound on it"; }
    return "Not connected";
}

function device_row(title, words, lit) {
    var row: element_ref = add element.row(DeviceRow, parent: bt_list_ref);
    add element.icon(DeviceIcon, parent: row, icon: ICONS[headphones], lit: lit);
    var w: element_ref = add element.column(DeviceWords, parent: row);
    add element.label(DeviceName, parent: w, title: title);
    add element.label(DeviceState, parent: w, title: words);
    return row;
}

// The panel's content, in place of what's there.
function fill_bluetooth() {
    if (bt_filled) {
        destroy(bt_list_ref);
    }
    bt_filled = true;
    bt_list_ref = add element.column(BluetoothList, parent: bt_panel_ref);
    var head: element_ref = add element.row(BluetoothHead, parent: bt_list_ref);
    add element.label(BluetoothTitle, parent: head);
    add element.button(DeviceButton, parent: head, label: "Settings", what: "settings", address: "");
    if (not BT.ready) {
        add element.label(BluetoothWords, parent: bt_list_ref, title: BT.state + ".");
        return;
    }
    if (BT.trouble != "") {
        add element.label(BluetoothTrouble, parent: bt_list_ref, title: BT.trouble);
    }
    for d in BT.paired {
        var row = device_row(d.name, device_state(d), d.connected);
        if (not BT.busy) {
            if (d.playing) {
                add element.button(DeviceButton, parent: row, label: "Disconnect", what: "disconnect", address: d.address);
            } else {
                add element.button(DeviceButtonMain, parent: row, label: "Connect", what: "connect", address: d.address);
            }
        }
    }
    add element.divider(MenuDivider, parent: bt_list_ref);
    var find: element_ref = add element.row(BluetoothHead, parent: bt_list_ref);
    add element.label(BluetoothWords, parent: find, size: ("100% - 112", "auto"),
        title: if(BT.searching, "Looking for headphones and speakers...", "New headphones? Put them in pairing mode, then search."));
    if (not BT.searching and not BT.busy) {
        add element.button(DeviceButton, parent: find, label: "Search", what: "search", address: "");
    }
    // A few, those that can be used; Settings has them all.
    var n: int = 0;
    for d in BT.near {
        if (d.usable and n < 5) {
            n = n + 1;
            var row = device_row(d.name, if(d.doing == "", d.kind, device_state({ doing: d.doing, playing: false, connected: false })), false);
            if (not BT.busy) {
                add element.button(DeviceButton, parent: row, label: "Pair", what: "pair", address: d.address);
            }
        }
    }
}

function handle_device(self) {
    if (self[what] == "settings") {
        close_bluetooth();
        handle_settings_page("bluetooth");
    } else {
        bluetooth_do(self[what], self[address]);
    }
}

// An adapter came or went, a device connected, a search found one.
on_event bluetooth_changed {
    BT = bluetooth();
    if (BT_OPEN) {
        if (BT.present) {
            fill_bluetooth();
        } else {
            close_bluetooth();
        }
    }
}

// -- App launching ---------------------------------------------

function handle_launch(app_name) {
    MENU_OPEN = false;
    launch(app_name);
}

function handle_tile_click(self) {
    var app = self[app];
    if (app == "browser") {
        MENU_OPEN = false;
        browser_open();
    } else if (app == "settings") {
        handle_settings();
    } else {
        handle_launch(app);
    }
}

// The browser's shows its version and looks for a newer one.
function handle_tile_menu(self) {
    if (self[app] == "browser") {
        MENU_OPEN = false;
        browser_dialog();
    } else {
        app_menu(self[app]);
    }
}

// -- Power -----------------------------------------------------

function power_name(what) {
    if (what == "restart") { return "Restart"; }
    if (what == "sign_out") { return "Sign out"; }
    return "Shut down";
}

function power_question(what) {
    if (what == "restart") { return "Restart this PC?"; }
    if (what == "sign_out") { return "Sign out?"; }
    return "Shut down this PC?";
}

function power_icon(what) {
    if (what == "restart") { return ICONS[restart]; }
    if (what == "sign_out") { return ICONS[sign_out]; }
    return ICONS[shut_down];
}

function handle_power_click(self) {
    var what = self[power];
    MENU_OPEN = false;
    if (what == "lock") {
        lock_session();
    } else if (what == "sleep") {
        // Nothing is lost by it, so it doesn't ask.
        sleep();
    } else {
        POWER_ASK = what;
    }
}

function handle_power_cancel() {
    POWER_ASK = "";
}

// -- A program going online ------------------------------------

// A program wants to go online and you haven't said whether it may.
// It comes again when `more`, how many are after it, changes.
// online_shown() says which elements answer it: VEILOS asks by
// itself, plainly, if they aren't on the screen.
on_event ask_online(id, name, path, place, more) {
    online_shown(online_block_ref, online_allow_ref);
    ONLINE_NAME  = name;
    ONLINE_PATH  = path;
    ONLINE_PLACE = place;
    ONLINE_MORE  = more;
    ONLINE_ASK   = id;
}

// Answered, or nothing is left that asks.
on_event ask_online_over {
    ONLINE_ASK = 0;
}

function handle_online_allow() {
    online_answer(ONLINE_ASK, true);
}

function handle_online_block() {
    online_answer(ONLINE_ASK, false);
}

function handle_power_go() {
    var what = POWER_ASK;
    POWER_ASK = "";
    // "now": asked already.
    if (what == "shutdown") {
        shutdown("now");
    } else if (what == "restart") {
        restart("now");
    } else if (what == "sign_out") {
        sign_out();
    }
}

on_event session_locked(user) {
    MENU_OPEN = false;
    BT_OPEN = false;
    POWER_ASK = "";
}

function handle_open(path) {
    MENU_OPEN = false;
    open(path);
}

// -- Start menu pins -------------------------------------------

function handle_pin_click(self) {
    handle_open(self[pin_target]);
}

// Right-click: Open, Open in Security/Performance Mode (a program),
// Unpin from Start. The Start menu stays open behind it.
function handle_pin_menu(self) {
    pin_menu(self[pin_target]);
}

// Tiles for what pins() or programs() gave, in rows: the rows.
function add_tiles(list, parent_ref) {
    var rows: list = [];
    var n: int = 0;
    var row: element_ref;
    for p in list {
        if (n % START_COLUMNS == 0) {
            row = add element.row(TileRow, parent: parent_ref);
            rows.append(row);
        }
        var tile: element_ref = add element.button(PinTile, parent: row, pin_target: p.target);
        if (p.picture != "") {
            add element.icon(PinPicture, parent: tile, picture: p.picture);
        } else {
            add element.icon(TileIcon, parent: tile, icon: app_icon(p.kind), tile_color: app_color(p.kind));
        }
        add element.label(TileLabel, parent: tile, title: p.title);
        n = n + 1;
    }
    return rows;
}

// The pinned list: destroy and add again (structural change).
function refresh_pins() {
    for ref in pin_refs {
        destroy(ref);
    }
    var list = pins();
    pin_refs = add_tiles(list, pin_list_ref);
    pin_count = len(list);
}

// The installed programs: the same.
function refresh_programs() {
    for ref in program_refs {
        destroy(ref);
    }
    var list = programs();
    program_refs = add_tiles(list, program_list_ref);
    program_count = len(list);
}

// The apps: once, as the shell starts.
function add_apps(menu_ref) {
    var n: int = 0;
    var row: element_ref;
    for a in START_APPS {
        if (n % START_COLUMNS == 0) {
            row = add element.row(TileRow, parent: menu_ref);
        }
        var tile: element_ref = add element.button(AppTile, parent: row, app: a.app);
        if (a.app == "browser") {
            add element.icon(BrowserIcon, parent: tile, icon: app_icon(a.app), tile_color: app_color(a.app));
            add element.icon(BrowserPicture, parent: tile);
        } else {
            add element.icon(TileIcon, parent: tile, icon: app_icon(a.app), tile_color: app_color(a.app));
        }
        add element.label(TileLabel, parent: tile, title: a.title);
        n = n + 1;
    }
}

function add_power(row, what, icon_path, title) {
    var b: element_ref = add element.button(PowerButton, parent: row, power: what);
    add element.icon(PowerIcon, parent: b, power: what, icon: icon_path);
    add element.label(PowerLabel, parent: b, title: title);
}

// Pinned or unpinned, or someone signed in.
on_event pins_changed {
    refresh_pins();
}

// Installed or removed, or someone signed in.
on_event programs_changed {
    refresh_programs();
}

// -- Notifications ---------------------------------------------
// Placeholder: real notifications are a dynamic element list
// living in the top-right corner. Left as an exercise - the
// pattern is identical to the window list above.


// =============================================================
//  SECTION 8 - Boot sequence
//
//  Runs once when the OS launches. Sets the theme, builds the
//  desktop tree, and publishes every element. Order matters:
//  THEME must be assigned before any element that references
//  it is published, or the reference evaluates to an error.
// =============================================================

// Reference holders. These are module-level because handlers in
// Section 7 need them (specifically: the window list).
var desktop_ref:     element_ref;
var taskbar_ref:     element_ref;
var taskbar_left_ref: element_ref;
var taskbar_right_ref: element_ref;
var window_list_ref: element_ref;

on_event start {
    // 1. Theme first. Every element below references THEME. A user
    //    signed in already (the shell restarted) gets their own.
    set THEME = DARK;
    apply_personal();

    // 2. Desktop root. Everything hangs off this.
    desktop_ref = add element.panel(
        DesktopRoot,
        position: (0, 0, 0),
    );

    // 3. Taskbar and its two flow groups.
    taskbar_ref = add element.row(
        Taskbar,
        parent:   desktop_ref,
        position: (0, 0, 0),
        anchor:   ("left", "bottom"),
    );

    taskbar_left_ref = add element.row(
        TaskbarLeft,
        parent: taskbar_ref,
    );

    taskbar_right_ref = add element.row(
        TaskbarRight,
        parent: taskbar_ref,
    );

    // 4. Left group: Start, Search, WindowList.
    add element.button(StartButton,  parent: taskbar_left_ref, id: "start");
    add element.button(SearchButton, parent: taskbar_left_ref, id: "search");
    window_list_ref = add element.row(WindowList, parent: taskbar_left_ref);

    // 5. Right group: tray indicators, divider, clock.
    //    Order within the group matters - flow places them left
    //    to right in the order added.
    add element.button(KeyboardButton, parent: taskbar_right_ref, tip: "keyboard");
    add element.button(CpuButton,      parent: taskbar_right_ref, tip: "cpu");
    add element.button(ModeButton,     parent: taskbar_right_ref, tip: "mode");
    var network_ref: element_ref = add element.button(NetworkButton, parent: taskbar_right_ref, tip: "network");
    add element.icon(WifiSignal, parent: network_ref);
    add element.button(BluetoothButton, parent: taskbar_right_ref, tip: "bluetooth");
    add element.button(VolumeButton,   parent: taskbar_right_ref, tip: "volume");
    add element.button(BatteryButton,  parent: taskbar_right_ref, tip: "battery");
    add element.divider(TrayDivider,   parent: taskbar_right_ref);
    add element.button(NotifyButton,   parent: taskbar_right_ref, tip: "notifications");
    add element.label(ClockLabel,      parent: taskbar_right_ref);

    // 6. Start menu, published last so it sits above the
    //    taskbar in the same z-level (see Z-ORDER RULE header).
    //    Its children are added with `parent:` and no position,
    //    so the menu's flow engine stacks them vertically.
    var menu_ref: element_ref = add element.menu(StartMenu, parent: desktop_ref);

    var list_ref: element_ref = add element.column(StartList, parent: menu_ref);
    add element.label(MenuHeading,  parent: list_ref, text: "Apps");
    add_apps(list_ref);
    add element.label(PinHeading,   parent: list_ref);
    pin_list_ref = add element.column(PinList, parent: list_ref);
    refresh_pins();
    add element.label(ProgramHeading, parent: list_ref);
    program_list_ref = add element.column(ProgramList, parent: list_ref);
    refresh_programs();
    add element.divider(MenuDivider, parent: menu_ref);
    var power_ref: element_ref = add element.row(PowerRow, parent: menu_ref);
    add_power(power_ref, "lock",     ICONS[lock],      "Lock");
    add_power(power_ref, "sleep",    ICONS[sleep],     "Sleep");
    add_power(power_ref, "sign_out", ICONS[sign_out],  "Sign out");
    add_power(power_ref, "restart",  ICONS[restart],   "Restart");
    add_power(power_ref, "shutdown", ICONS[shut_down], "Shut down");

    // The question before Sign out, Restart and Shut down: hidden
    // until one is chosen.
    var ask_ref: element_ref = add element.menu(PowerQuestion, parent: desktop_ref);
    add element.label(QuestionTitle, parent: ask_ref);
    add element.label(QuestionText,  parent: ask_ref);
    var answers: element_ref = add element.row(QuestionButtons, parent: ask_ref);
    add element.button(QuestionCancel, parent: answers);
    add element.button(QuestionGo,     parent: answers);

    // The question before a program goes online, likewise.
    var online_ref: element_ref = add element.menu(OnlineQuestion, parent: desktop_ref);
    var head: element_ref = add element.row(OnlineHead, parent: online_ref);
    add element.icon(OnlinePicture, parent: head);
    add element.label(OnlineTitle,  parent: head);
    add element.label(OnlineText,   parent: online_ref);
    add element.label(OnlinePath,   parent: online_ref);
    add element.label(OnlineMore,   parent: online_ref);
    var choice: element_ref = add element.row(QuestionButtons, parent: online_ref);
    online_block_ref = add element.button(OnlineBlock, parent: choice);
    online_allow_ref = add element.button(OnlineAllow, parent: choice);

    // Bluetooth's panel, and its question about a code.
    bt_filled = false;
    bt_panel_ref = add element.menu(BluetoothPanel, parent: desktop_ref);
    var code_ref: element_ref = add element.menu(CodeQuestion, parent: desktop_ref);
    add element.label(CodeTitle,  parent: code_ref);
    add element.label(CodeDigits, parent: code_ref);
    add element.label(CodeText,   parent: code_ref);
    var same: element_ref = add element.row(QuestionButtons, parent: code_ref);
    add element.button(CodeNo,  parent: same);
    add element.button(CodeYes, parent: same);

    // The settings panel (SETTINGS.VSH): hidden until opened.
    settings_build(desktop_ref);

    // To have a window open at each start, launch it here:
    // launch("files");
}