// =============================================================
//  /SETTINGS.VSH - the plain settings panel, for when it's needed
//
//  Settings is a window of its own: /system/apps/settings/ui.vsh.
//  This panel is what opens instead when that can't be used (its
//  script is missing or broken, safe mode), so that settings can
//  always be reached. handle_settings() decides, further down.
//
//  Imported by /SHELL.VSH and opened from its Settings menu item.
//  It is an ordinary VSH script: copy it, change it, or write your
//  own. It uses only the public functions (ACCOUNTS_DESIGN.md,
//  section 9), so it can do exactly what the signed-in user could
//  do in the terminal - no more:
//
//    read    session_user() session_role() session_is_admin()
//            policy() users() signin_methods()
//    change  policy_set(name, value)   (admins)
//            my_lock_timeout(seconds)  (anyone, for themselves)
//            user_role / user_enable / user_delete (admins)
//    secrets request_password_change() user_create_dialog()
//            request_signin_add(method) request_signin_drop(method)
//            open the kernel's hidden prompts: no script ever sees
//            a password.
//
//    look    personal() personal_theme() personal_step(what, delta)
//    system  mode() mode_switch() about() storage()
//            display_mode(n, delta) display_main(n) display_move(n, delta)
//            display_keep() display_revert()
//            default_apps() default_app_reset(ext) default_app_text(ext)
//
//  Every change returns true, or false with the reason shown as a
//  notification. The panel then re-reads everything.
//
//  It has pages, as Windows' Settings has: a row of tabs, and one
//  column per page that's shown while SETTINGS_PAGE names it (a hidden
//  element takes no room). open_settings(page) in SHELL.VSH opens it
//  at one ("personalise" from the desktop's menu, Search's results).
// =============================================================

var SETTINGS_OPEN: bool = false;
// The page shown: account, personalise, time, apps, system, admin.
var SETTINGS_PAGE: string = "account";

// What the panel shows. settings_refresh() fills these; the labels
// read them, so they re-render when it does.
var S_USER:        string = "";
var S_ROLE:        string = "";
var S_ADMIN:       bool   = false;
var S_MY_LOCK:     string = "";
var S_SYS_LOCK:    string = "";
var S_GUEST:       string = "";
var S_BACKOFF:     string = "";
var S_LENGTHS:     string = "";
var S_STEPS_ADMIN: string = "";
var S_STEPS_STD:   string = "";
var S_TZ:          string = "";
var S_RTC:         string = "";
var S_TIME_AUTO:   string = "";
var S_KBD:         string = "";
var S_KBD_ALSO:    string = "";
var S_KBD_SIGNIN:  string = "";
var S_THEME:       string = "";
var S_ACCENT:      string = "";
var S_WALL:        string = "";
var S_WALLPOS:     string = "";
var S_TEXT_SIZE:   string = "";
// MAGNIFIER: the kernel keeps it current.
var MAGNIFIER:     string = "";
var S_MODE:        string = "";
var S_VERSION:     string = "";
var S_CPU:         string = "";
var S_RAM:         string = "";
var S_UPTIME:      string = "";
var S_APPS_NONE:   bool   = true;
var S_ONLINE_ASKS: bool   = true;
// NET_ADDRESS and NET_DNS: the kernel keeps them current.
var NET_ADDRESS:   string = "";
var NET_DNS:       string = "";
// The displays, left to right, and seconds until a change not kept is
// undone (0: none): the kernel keeps them current.
var DISPLAY_COUNT:   int    = 1;
var DISPLAY_1:       string = "";
var DISPLAY_2:       string = "";
var DISPLAY_3:       string = "";
var DISPLAY_4:       string = "";
var DISPLAY_CONFIRM: int    = 0;
// Kept current by the kernel: what online updates say, and the next step.
var UPDATE_1: string       = "";
var UPDATE_2: string       = "";
var UPDATE_3: string       = "";
var UPDATE_NEXT: string    = "";
var UPDATE_TEST: bool      = false;
var UPDATE_BACK: string    = "";
var POWER_MODE: string     = "";
// When the screen goes off, when the PC sleeps and what the lid does: plugged
// in, and (_B) on battery.
var IDLE_LAPTOP: bool      = false;
var IDLE_SCREEN: string    = "";
var IDLE_SLEEP: string     = "";
var IDLE_LID: string       = "";
var IDLE_SCREEN_B: string  = "";
var IDLE_SLEEP_B: string   = "";
var IDLE_LID_B: string     = "";
// And what there is of a browser.
var BROWSER_1: string      = "";
var BROWSER_2: string      = "";
var DISPLAY_SIZES:   string = "";
var DISPLAY_SCALE:   string = "";
var S_POLICY = {};

// What it's added to, and whether it has been.
var settings_parent: element_ref;
var settings_built:  bool = false;
var settings_ref:      element_ref;
var settings_list_ref: element_ref;
var settings_rows: list = [];
// The Apps page's choices and the System page's volumes, rebuilt.
var settings_apps_ref:    element_ref;
var settings_online_ref:  element_ref;
var settings_online_rows  = [];
var settings_app_rows: list = [];
var settings_storage_ref: element_ref;
var settings_storage_rows: list = [];
// The password row, and the sign-in method buttons rebuilt in it.
var settings_pw_ref:    element_ref;
var settings_method_btns: list = [];

// -- Definitions ----------------------------------------------

var SettingsPanel: element.panel = {
    ...Surface,
    visible:          SETTINGS_OPEN,
    position:         (240, 24, 0),
    anchor:           ("left", "top"),
    size:             (560, 708),
    background:       THEME[surface_raised],
    border_thickness: 1,
    border_radius:    8,
    shadow:           (0, 8, 24, #00000088),
    flow: {
        axis:    "vertical",
        justify: "start",
        align:   "stretch",
        gap:     4,
        padding: 12,
    },
};

var SettingsRow: element.row = {
    size: ("100%", 28),
    flow: {
        axis:    "horizontal",
        justify: "start",
        align:   "center",
        gap:     6,
    },
};

var SettingsTitle: element.label = {
    ...Surface,
    background:  TRANSPARENT,
    font_weight: 700,
    size:        ("100%", 24),
};

var SettingsText: element.label = {
    ...Surface,
    background: TRANSPARENT,
    size:       ("auto", 24),
};

var SettingsButton: element.button = {
    ...Button,
    size:             ("auto", 24),
    background:       THEME[surface_sunken],
    border_thickness: 1,
    border_radius:    4,
    padding:          (2, 8),
};

var SettingsSmall: element.button = {
    ...SettingsButton,
    size: (28, 24),
};

// A page of Settings, its tab, and a list rebuilt on it.
var SettingsPage: element.column = {
    size: ("100%", 600),
    flow: {
        axis:    "vertical",
        justify: "start",
        align:   "stretch",
        gap:     4,
    },
};

var SettingsTab: element.button = {
    ...SettingsButton,
    on_click: settings_tab_click,
};

var ChoiceList: element.column = {
    size: ("100%", 300),
    flow: {
        axis:    "vertical",
        justify: "start",
        align:   "stretch",
        gap:     2,
    },
};

// Live text and admin-only parts. Live properties (text, visible)
// must be in a definition: `add` arguments are evaluated once.
var AdminRow: element.row = {
    ...SettingsRow,
    visible: S_ADMIN,
};

var AdminTitle: element.label = {
    ...SettingsTitle,
    visible: S_ADMIN,
    text:    "For everyone on this computer",
};

var AccountTitle: element.label = {
    ...SettingsTitle,
    text: "This account: {S_USER} ({S_ROLE})",
};

var MyLockText:   element.label = { ...SettingsText, text: "Lock my screen after {S_MY_LOCK}" };
var SysLockText:  element.label = { ...SettingsText, text: "Lock everyone after {S_SYS_LOCK}" };
var GuestText:    element.label = { ...SettingsText, text: "Guest account: {S_GUEST}" };
var BackoffText:  element.label = { ...SettingsText, text: "Sign-in delay {S_BACKOFF}" };
var LengthsText:  element.label = { ...SettingsText, text: "Shortest: {S_LENGTHS}" };
var StepsAdmText: element.label = { ...SettingsText, text: "Admins need a password: {S_STEPS_ADMIN}" };
var StepsStdText: element.label = { ...SettingsText, text: "Standard users need a password: {S_STEPS_STD}" };
var TzText:       element.label = { ...SettingsText, text: "Time zone: {S_TZ}" };
var TimeAutoText: element.label = { ...SettingsText, text: "The clock sets itself from the internet: {S_TIME_AUTO}" };
var RtcText:      element.label = { ...SettingsText, text: "The PC's clock keeps {S_RTC}" };
var KbdText:      element.label = { ...SettingsText, text: "Keyboard: {S_KBD}" };
var KbdAlsoText:  element.label = { ...SettingsText, text: "  also: {S_KBD_ALSO}" };
var KbdSigninText: element.label = { ...SettingsText, visible: S_ADMIN, text: "Sign-in screen keyboard: {S_KBD_SIGNIN}" };
var ThemeText:    element.label = { ...SettingsText, text: "Theme: {S_THEME}" };
var AccentText:   element.label = { ...SettingsText, text: "Accent colour: {S_ACCENT}" };
var WallText:     element.label = { ...SettingsText, text: "Wallpaper: {S_WALL}" };
var WallPosText:  element.label = { ...SettingsText, text: "Fit: {S_WALLPOS}" };
var TextSizeText: element.label = { ...SettingsText, text: "Text size: {S_TEXT_SIZE}" };
var MagnifierText: element.label = { ...SettingsText, text: "Magnifier: {MAGNIFIER}" };
var PowerText:    element.label = { ...SettingsText, text: "Power: {POWER_MODE}" };
var IdleText:     element.label = { ...SettingsText, text: "Away: screen {IDLE_SCREEN}, sleep {IDLE_SLEEP}" };
var IdleLidText:  element.label = { ...SettingsText, text: "  lid: {IDLE_LID}" };
var IdleTextB:    element.label = { ...SettingsText, text: "On battery: screen {IDLE_SCREEN_B}, sleep {IDLE_SLEEP_B}" };
var IdleLidTextB: element.label = { ...SettingsText, text: "  lid: {IDLE_LID_B}" };
var ModeText:     element.label = { ...SettingsText, text: "Mode: {S_MODE}" };
var VersionText:  element.label = { ...SettingsText, text: "Version: {S_VERSION}" };
var CpuText:      element.label = { ...SettingsText, text: "Processor: {S_CPU}" };
var RamText:      element.label = { ...SettingsText, text: "Memory: {S_RAM}" };
var DisplayText:  element.label = { ...SettingsText, text: "Display: {DISPLAY_SIZES}" };
var ScaleText:    element.label = { ...SettingsText, text: "Scale: {DISPLAY_SCALE}" };
var UpdateText1:  element.label = { ...SettingsText, text: "{UPDATE_1}" };
var UpdateText2:  element.label = { ...SettingsText, visible: UPDATE_2 != "", text: "{UPDATE_2}" };
var UpdateText3:  element.label = { ...SettingsText, visible: UPDATE_3 != "", text: "{UPDATE_3}" };
var BrowserText1: element.label = { ...SettingsText, text: "{BROWSER_1}" };
var BrowserText2: element.label = { ...SettingsText, visible: BROWSER_2 != "", text: "{BROWSER_2}" };
var UptimeText:   element.label = { ...SettingsText, text: "Up for: {S_UPTIME}" };
var OnlineAskBtn: element.button = { ...SettingsButton, label: if(S_ONLINE_ASKS, "Ask first: on", "Ask first: off"), on_click: settings_online_ask };
var OnlineSetBtn: element.button = { ...SettingsButton, on_click: settings_online_set };
var AppsNoneText: element.label = { ...SettingsText, visible: S_APPS_NONE, text: "None yet: Open with..., then Always, makes one." };

// A display's row (up to four), and the question after a change.
var DispRow1:  element.row   = { ...SettingsRow, visible: DISPLAY_COUNT >= 1 };
var DispRow2:  element.row   = { ...SettingsRow, visible: DISPLAY_COUNT >= 2 };
var DispRow3:  element.row   = { ...SettingsRow, visible: DISPLAY_COUNT >= 3 };
var DispRow4:  element.row   = { ...SettingsRow, visible: DISPLAY_COUNT >= 4 };
var DispText1: element.label = { ...SettingsText, size: (250, 24), text: "{DISPLAY_1}" };
var DispText2: element.label = { ...SettingsText, size: (250, 24), text: "{DISPLAY_2}" };
var DispText3: element.label = { ...SettingsText, size: (250, 24), text: "{DISPLAY_3}" };
var DispText4: element.label = { ...SettingsText, size: (250, 24), text: "{DISPLAY_4}" };
var DispHint:  element.label = { ...SettingsText, visible: DISPLAY_COUNT >= 2,
    text: "<< >> move a display left or right; Main puts the taskbar on it." };

var DisplayConfirm: element.panel = {
    ...Surface,
    visible:          DISPLAY_CONFIRM > 0,
    position:         (0, 0, 0),
    anchor:           ("center", "center"),
    size:             (420, 92),
    background:       THEME[surface_raised],
    border_thickness: 1,
    border_radius:    8,
    shadow:           (0, 8, 24, #00000088),
    z:                10,
    flow: {
        axis:    "vertical",
        justify: "start",
        align:   "stretch",
        gap:     6,
        padding: 12,
    },
};
var DisplayConfirmText: element.label = {
    ...SettingsText,
    text: "Keep these display settings? Undone in {DISPLAY_CONFIRM} s.",
};

// The accent colour itself, beside its name.
var AccentSwatch: element.label = {
    ...SettingsText,
    size:          (40, 20),
    background:    THEME[accent],
    border_radius: 4,
    text:          "",
};

// A page: shown while SETTINGS_PAGE names it.
var PageAccount:  element.column = { ...SettingsPage, visible: SETTINGS_PAGE == "account" };
var PagePersonal: element.column = { ...SettingsPage, visible: SETTINGS_PAGE == "personalise" };
var PageTime:     element.column = { ...SettingsPage, visible: SETTINGS_PAGE == "time" };
var PageApps:     element.column = { ...SettingsPage, visible: SETTINGS_PAGE == "apps" };
var PageSystem:   element.column = { ...SettingsPage, visible: SETTINGS_PAGE == "system" };
var PageAdmin:    element.column = { ...SettingsPage, visible: SETTINGS_PAGE == "admin" and S_ADMIN };

// The tabs: the page shown in the accent colour.
var TabAccount:  element.button = { ...SettingsTab, label: "Account",     background: if(SETTINGS_PAGE == "account", THEME[accent], THEME[surface_sunken]), color: if(SETTINGS_PAGE == "account", THEME[on_accent], THEME[foreground]) };
var TabPersonal: element.button = { ...SettingsTab, label: "Personalise", background: if(SETTINGS_PAGE == "personalise", THEME[accent], THEME[surface_sunken]), color: if(SETTINGS_PAGE == "personalise", THEME[on_accent], THEME[foreground]) };
var TabTime:     element.button = { ...SettingsTab, label: "Time & keys", background: if(SETTINGS_PAGE == "time", THEME[accent], THEME[surface_sunken]), color: if(SETTINGS_PAGE == "time", THEME[on_accent], THEME[foreground]) };
var TabApps:     element.button = { ...SettingsTab, label: "Apps",        background: if(SETTINGS_PAGE == "apps", THEME[accent], THEME[surface_sunken]), color: if(SETTINGS_PAGE == "apps", THEME[on_accent], THEME[foreground]) };
var TabSystem:   element.button = { ...SettingsTab, label: "System",      background: if(SETTINGS_PAGE == "system", THEME[accent], THEME[surface_sunken]), color: if(SETTINGS_PAGE == "system", THEME[on_accent], THEME[foreground]) };
var TabAdmin:    element.button = { ...SettingsTab, label: "Admin",       visible: S_ADMIN, background: if(SETTINGS_PAGE == "admin", THEME[accent], THEME[surface_sunken]), color: if(SETTINGS_PAGE == "admin", THEME[on_accent], THEME[foreground]) };
var NetText:      element.label = { ...SettingsText, text: "Network: {NET_ADDRESS}" };
var DnsText:      element.label = { ...SettingsText, text: "  DNS: {NET_DNS}" };

var AccountList: element.column = {
    visible: S_ADMIN,
    size:    ("100%", 180),
    flow: {
        axis:    "vertical",
        justify: "start",
        align:   "stretch",
        gap:     2,
    },
};

// Buttons. Handlers must be in a definition (`add` takes on_click
// only from there); labels and parameters can be `add` arguments.
var CloseBtn:         element.button = { ...SettingsButton, label: "Close", on_click: settings_close };
var PasswordBtn:      element.button = { ...SettingsButton, label: "Change password...", on_click: settings_password };
var MyLockBtn:        element.button = { ...SettingsSmall, on_click: settings_my_lock_click };
var MyLockDefaultBtn: element.button = { ...SettingsButton, label: "Default", on_click: settings_my_lock_default };
var PolicyBtn:        element.button = { ...SettingsSmall, on_click: settings_policy_click };
var GuestBtn:         element.button = { ...SettingsButton, label: "Turn on/off", on_click: settings_toggle_guest };
var StepsBtn:         element.button = { ...SettingsButton, label: "Change", on_click: settings_steps_click };
var NewAccountBtn:    element.button = { ...SettingsButton, label: "New account...", on_click: settings_new_account };
var ElevateBtn:       element.button = { ...SettingsButton, label: "Confirm it's me...", on_click: settings_elevate };
var AccountToggleBtn: element.button = { ...SettingsButton, on_click: settings_toggle_account };
var AccountRoleBtn:   element.button = { ...SettingsButton, on_click: settings_toggle_role };
var MethodBtn:        element.button = { ...SettingsButton, on_click: settings_method_click };
var TzBtn:            element.button = { ...SettingsSmall, on_click: settings_tz_click };
var TimeAutoBtn:      element.button = { ...SettingsButton, label: "Change", on_click: settings_time_auto };
var RtcBtn:           element.button = { ...SettingsButton, label: "Change", on_click: settings_rtc_toggle };
var KbdBtn:           element.button = { ...SettingsSmall, on_click: settings_kbd_click };
var KbdSigninBtn:     element.button = { ...SettingsButton, label: "Use mine", on_click: settings_kbd_signin };
var TimeSetBtn:       element.button = { ...SettingsButton, label: "Set the time...", on_click: settings_time_set };
var NetWifiBtn:       element.button = { ...SettingsButton, label: "Wi-Fi and network...", on_click: settings_wifi };
var NetDhcpBtn:       element.button = { ...SettingsButton, label: "Use DHCP", on_click: settings_net_dhcp };
var NetAddrBtn:       element.button = { ...SettingsButton, label: "Set address...", on_click: settings_net_address };
var NetDnsBtn:        element.button = { ...SettingsButton, label: "Set DNS...", on_click: settings_net_dns };
var DispModeBtn:      element.button = { ...SettingsSmall, on_click: settings_display_mode };
var ScaleBtn:         element.button = { ...SettingsSmall, on_click: settings_display_scale };
// Main and moving: with two displays or more.
var DispMainBtn:      element.button = { ...SettingsButton, label: "Main", visible: DISPLAY_COUNT >= 2, on_click: settings_display_main };
var DispMoveBtn:      element.button = { ...SettingsSmall, size: (36, 24), visible: DISPLAY_COUNT >= 2, on_click: settings_display_move };
var DispKeepBtn:      element.button = { ...SettingsButton, label: "Keep changes", on_click: settings_display_keep };
var DispUndoBtn:      element.button = { ...SettingsButton, label: "Undo", on_click: settings_display_undo };
var PersonalBtn:      element.button = { ...SettingsSmall, on_click: settings_personal_click };
var ModeBtn:          element.button = { ...SettingsButton, label: if(S_MODE == "Security", "Switch to Performance...", "Switch to Security"), on_click: settings_mode_switch };
// Online updates (administrators): one step at a time, each asked for.
var UpdateBtn:        element.button = { ...SettingsButton, visible: S_ADMIN and UPDATE_NEXT != "",
    label: if(UPDATE_NEXT == "download", "Download", if(UPDATE_NEXT == "install", "Install at next start", if(UPDATE_NEXT == "restart", "Restart now...", if(UPDATE_NEXT == "stop", "Stop", "Look for updates")))),
    on_click: settings_update_step };
var UpdateCancelBtn:  element.button = { ...SettingsButton, label: "Cancel", visible: S_ADMIN and (UPDATE_NEXT == "install" or UPDATE_NEXT == "restart"), on_click: settings_update_cancel };
// Test builds, and the way back from one.
var UpdateTestText:   element.label  = { ...SettingsText, text: if(UPDATE_TEST, "Test builds: on", "Test builds: off") };
var UpdateTestBtn:    element.button = { ...SettingsButton, visible: S_ADMIN, label: if(UPDATE_TEST, "Turn off", "Turn on"), on_click: settings_update_test };
var UpdateBackBtn:    element.button = { ...SettingsButton, visible: S_ADMIN and UPDATE_BACK != "", label: "Go back to {UPDATE_BACK}", on_click: settings_update_back };
// Get one, or a newer version (sys/browser).
var PowerBtn:         element.button = { ...SettingsButton, label: "Next", on_click: { power_mode_next(); } };
var IdleBtn:          element.button = { ...SettingsButton, on_click: settings_idle_next };
var IdleRow:          element.row    = { ...SettingsRow, visible: IDLE_LAPTOP };
var BrowserBtn:       element.button = { ...SettingsButton, label: "Browser...", on_click: { browser_dialog(); } };
// For this one start (sys/recovery): nothing on the disk changes.
var SafeModeBtn:      element.button = { ...SettingsButton, label: "Restart in safe mode...", on_click: { restart("safe"); } };
var InstallBtn:       element.button = { ...SettingsButton, label: "Install VEILOS on a disk...", visible: S_ADMIN, on_click: settings_install };
var AppResetBtn:      element.button = { ...SettingsButton, label: "Reset", on_click: settings_app_reset };
var AccountDeleteBtn: element.button = { ...SettingsButton, label: "Delete", color: THEME[danger], on_click: settings_delete_account };

// A line of a rebuilt list (a default app, a volume): its text is
// published on it.
var RowText: element.label = {
    ...SettingsText,
    text: "{row_text}",
};

// One account in the list: its name is published on each button
// (`account`), so the handlers know which one was clicked.
var AccountLabel: element.label = {
    ...SettingsText,
    size: (200, 24),
    text: "{account_text}",
};

// -- Reading ----------------------------------------------------

function minutes_text(seconds) {
    if (seconds == 0) {
        return "never";
    }
    return format(int, seconds / 60) + " min";
}

function yes_no(b) {
    return if(b, "yes", "no");
}

function settings_refresh() {
    S_USER  = session_user();
    S_ROLE  = session_role();
    S_ADMIN = session_is_admin();
    S_POLICY = policy();
    var p = S_POLICY;
    if (p.MY_LOCK_TIMEOUT == 0) {
        S_MY_LOCK = "the system's (" + minutes_text(p.LOCK_IDLE_TIMEOUT) + ")";
    } else {
        S_MY_LOCK = minutes_text(p.MY_LOCK_TIMEOUT);
    }
    S_SYS_LOCK    = minutes_text(p.LOCK_IDLE_TIMEOUT);
    S_GUEST       = if(p.LOGIN_GUEST, "on", "off");
    S_BACKOFF     = "after " + format(int, p.LOGIN_BACKOFF_AFTER) + " wrong tries, up to " + format(int, p.LOGIN_BACKOFF_MAX) + " s";
    S_LENGTHS     = "PIN " + format(int, p.PIN_MIN_LENGTH) + "+ digits, password " + format(int, p.PASSWORD_MIN_LENGTH) + "+";
    S_STEPS_ADMIN = yes_no(p.MIN_STEPS_ADMIN > 0);
    S_STEPS_STD   = yes_no(p.MIN_STEPS_STANDARD > 0);
    var z = time_zone();
    S_TZ          = z.name;
    S_TIME_AUTO   = yes_no(z.auto);
    S_RTC         = if(z.rtc_local, "local time (as Windows)", "UTC");
    var k = keyboard();
    S_KBD         = k.first;
    S_KBD_ALSO    = k.others;
    S_KBD_SIGNIN  = k.signin;
    var look = personal();
    S_THEME       = look.theme;
    S_ACCENT      = look.accent;
    S_WALL        = look.wallpaper;
    S_WALLPOS     = look.position;
    S_TEXT_SIZE   = look.text_size;
    S_MODE        = mode();
    var a = about();
    S_VERSION     = a.version;
    S_CPU         = a.processor;
    S_RAM         = a.memory;
    S_UPTIME      = a.uptime;
    if (SETTINGS_PAGE == "admin" and not S_ADMIN) {
        SETTINGS_PAGE = "account";
    }
    settings_rebuild_methods();
    settings_rebuild_accounts();
    settings_rebuild_apps();
    settings_rebuild_storage();
}

// Updates: the next step, or none of it.
function settings_update_step(btn) {
    if (UPDATE_NEXT == "restart") {
        restart();
    } else {
        update_step(UPDATE_NEXT);
    }
}
function settings_update_cancel(btn) {
    update_step("cancel");
}
function settings_idle_next(self) {
    idle_next(self[what]);
}

function settings_update_test(btn) {
    update_step(if(UPDATE_TEST, "test-off", "test-on"));
}
function settings_update_back(btn) {
    update_step("back");
}

// Default apps: the user's choices (Open with..., Always), each with
// Reset (what opens the kind otherwise does again).
function settings_rebuild_apps() {
    for ref in settings_app_rows {
        destroy(ref);
    }
    settings_app_rows = [];
    var list = default_apps();
    S_APPS_NONE = len(list) == 0;
    for c in list {
        var row: element_ref = add element.row(SettingsRow, parent: settings_apps_ref);
        settings_app_rows.append(row);
        add element.label(RowText, parent: row, size: (300, 24),
            row_text: "." + c.ext + " files: " + c.app);
        add element.button(AppResetBtn, parent: row, ext: c.ext,
            label: "Reset (" + default_app_text(c.ext) + ")");
    }
    settings_rebuild_online();
}

// Who may go online: the user's answers, each with what changes it.
function settings_rebuild_online() {
    for ref in settings_online_rows {
        destroy(ref);
    }
    settings_online_rows = [];
    S_ONLINE_ASKS = online_asks();
    for p in online_programs() {
        var row: element_ref = add element.row(SettingsRow, parent: settings_online_ref);
        settings_online_rows.append(row);
        add element.label(RowText, parent: row, size: (300, 24), row_text: p.name + ": " + p.state);
        if (p.state != "allowed") {
            add element.button(OnlineSetBtn, parent: row, program: p.path, what: "allow", label: "Allow");
        }
        if (p.state != "blocked") {
            add element.button(OnlineSetBtn, parent: row, program: p.path, what: "block", label: "Block");
        }
        if (p.state != "waiting") {
            add element.button(OnlineSetBtn, parent: row, program: p.path, what: "forget", label: "Ask again");
        }
    }
}
function settings_online_ask(btn) {
    online_ask(not S_ONLINE_ASKS);
    settings_rebuild_online();
}
function settings_online_set(btn) {
    online_set(btn[program], btn[what]);
    settings_rebuild_online();
}

// Storage: a line per volume.
function settings_rebuild_storage() {
    for ref in settings_storage_rows {
        destroy(ref);
    }
    settings_storage_rows = [];
    for v in storage() {
        var text = v.text;
        if (v.used_pct >= 0) {
            text = text + " (" + format(int, v.used_pct) + "% used)";
        }
        var l: element_ref = add element.label(RowText, parent: settings_storage_ref, row_text: text);
        settings_storage_rows.append(l);
    }
}

// Installed sign-in methods (security keys and the like), for this
// account: one button each, beside Change password.
function settings_rebuild_methods() {
    for ref in settings_method_btns {
        destroy(ref);
    }
    settings_method_btns = [];
    for m in signin_methods() {
        if (m.builtin) {
            continue;
        }
        var b: element_ref = add element.button(MethodBtn, parent: settings_pw_ref,
            method: m.name, on_now: m.mine,
            label: if(m.mine, "Turn off ", "Turn on ") + m.label + "...");
        settings_method_btns.append(b);
    }
}

// The account list: destroy and add again (structural change).
function settings_rebuild_accounts() {
    for ref in settings_rows {
        destroy(ref);
    }
    settings_rows = [];
    if (not S_ADMIN) {
        return;
    }
    for u in users() {
        if (u.role == "guest") {
            continue;
        }
        var row: element_ref = add element.row(SettingsRow, parent: settings_list_ref);
        settings_rows.append(row);
        add element.label(AccountLabel, parent: row,
            account_text: u.name + " (" + u.role + ")" + if(u.enabled, "", " - off"));
        add element.button(AccountToggleBtn, parent: row, account: u.name,
            label: if(u.enabled, "Turn off", "Turn on"),
            enabled_now: u.enabled);
        add element.button(AccountRoleBtn, parent: row, account: u.name,
            label: if(u.role == "admin", "Make standard", "Make admin"),
            role_now: u.role);
        add element.button(AccountDeleteBtn, parent: row, account: u.name);
    }
}

// -- Changing ---------------------------------------------------

function handle_settings() {
    handle_settings_page("");
}

// Opened at a page (SHELL.VSH's open_settings; "" keeps the last): the
// Settings window, or this panel if there can't be one.
function handle_settings_page(page) {
    MENU_OPEN = false;
    if (settings_window(page)) {
        return;
    }
    // Bluetooth is all in the taskbar's panel (SHELL.VSH).
    if (page == "bluetooth") {
        open_bluetooth();
        return;
    }
    // The window has more pages than this.
    if (page == "accessibility") {
        page = "personalise";
    }
    if (page == "network" or page == "display" or page == "sound" or page == "storage") {
        page = "system";
    }
    if (page != "") {
        SETTINGS_PAGE = page;
    }
    // Made when it's first needed.
    if (not settings_built) {
        settings_built = true;
        settings_build_panel(settings_parent);
    }
    settings_refresh();
    SETTINGS_OPEN = true;
}

// The theme or accent was changed in the Settings window.
on_event look_changed {
    apply_personal();
}

function settings_close() {
    SETTINGS_OPEN = false;
}

function settings_tab_click(self) {
    SETTINGS_PAGE = self[page];
    settings_refresh();
}

// Personalise: the theme and accent are the shell's THEME
// (apply_personal in SHELL.VSH); the wallpaper the kernel puts up.
function settings_personal_click(self) {
    personal_step(self[what], self[delta]);
    if (self[what] == "theme" or self[what] == "accent") {
        apply_personal();
    }
    settings_refresh();
}

// Security or Performance Mode (Performance asks an administrator to
// confirm it's them).
function settings_mode_switch() {
    mode_switch();
    settings_refresh();
}

// The displays (System page): a change is made at once and undone in
// 15 s unless kept (DisplayConfirm), so one the screen can't show can't
// leave it dark.
function settings_display_mode(self) {
    display_mode(self[display], self[delta]);
}

// The scale: Automatic, 100%, 200%, 300% (as big as the display allows);
// undone in 15 s unless kept, as a mode.
function settings_display_scale(self) {
    display_scale(self[delta]);
}

function settings_display_main(self) {
    display_main(self[display]);
}

function settings_display_move(self) {
    display_move(self[display], self[delta]);
}

function settings_display_keep() {
    display_keep();
}

function settings_display_undo() {
    display_revert();
}

function settings_app_reset(self) {
    default_app_reset(self[ext]);
    settings_refresh();
}

// The dialogs are terminal windows: close the panel so it doesn't cover them.
function settings_install() {
    SETTINGS_OPEN = false;
    launch("installer");
}

function settings_password() {
    SETTINGS_OPEN = false;
    request_password_change();
}

function settings_my_lock(delta) {
    var p = policy();
    var now = p.MY_LOCK_TIMEOUT;
    if (now == 0) {
        now = p.LOCK_IDLE_TIMEOUT;
    }
    var next = now + delta;
    if (next < 60) {
        next = 60;
    }
    my_lock_timeout(next);
    settings_refresh();
}

// The buttons carry their parameters (`delta`, `setting`, `lowest`):
// handlers in `add` arguments must be functions, not blocks.
function settings_my_lock_click(self) {
    settings_my_lock(self[delta]);
}

function settings_policy_click(self) {
    settings_policy_step(self[setting], self[delta], self[lowest]);
}

function settings_steps_click(self) {
    settings_toggle_steps(self[setting]);
}

// Date and time: the time zone (anyone), what the PC's clock keeps and
// the time itself (administrators; DATE SET in a terminal).
function settings_tz_click(self) {
    time_zone_step(self[delta]);
    settings_refresh();
}

// Keyboard layouts (anyone, their own): the first, in use at sign-in,
// and another for Win+Space (more in a terminal: KEYBOARD SET). An
// administrator's go to the sign-in screen with Use mine.
function settings_kbd_click(self) {
    keyboard_step(self[slot], self[delta]);
    settings_refresh();
}

function settings_kbd_signin() {
    keyboard_signin();
    settings_refresh();
}

function settings_time_auto() {
    time_auto(not time_zone().auto);
    settings_refresh();
}

function settings_rtc_toggle() {
    time_rtc_local(not time_zone().rtc_local);
    settings_refresh();
}

// The network (administrators): DHCP; an address or DNS servers to give,
// in a terminal (NET SET STATIC, NET DNS), as there's no box to type them
// in here.
function settings_net_dhcp() {
    net_use_dhcp();
    settings_refresh();
}

// The network flyout: Wi-Fi networks to join, for every user.
function settings_wifi() {
    SETTINGS_OPEN = false;
    launch("network_settings");
}

function settings_net_address() {
    SETTINGS_OPEN = false;
    net_dialog("address");
}

function settings_net_dns() {
    SETTINGS_OPEN = false;
    net_dialog("dns");
}

function settings_time_set() {
    SETTINGS_OPEN = false;
    time_set_dialog();
}

function settings_my_lock_default() {
    my_lock_timeout(0);
    settings_refresh();
}

function settings_policy_step(name, delta, lowest) {
    var next = policy()[name] + delta;
    if (next < lowest) {
        next = lowest;
    }
    policy_set(name, next);
    settings_refresh();
}

function settings_toggle_guest() {
    policy_set("LOGIN_GUEST", not policy().LOGIN_GUEST);
    settings_refresh();
}

function settings_toggle_steps(name) {
    policy_set(name, if(policy()[name] > 0, 0, 1));
    settings_refresh();
}

// Sensitive changes need you to have confirmed it's you lately (sign-in
// counts for 10 minutes): the kernel's hidden prompt.
function settings_elevate() {
    SETTINGS_OPEN = false;
    request_elevation();
}

// Your password, then the method: the kernel's hidden prompts.
function settings_method_click(self) {
    SETTINGS_OPEN = false;
    if (self[on_now]) {
        request_signin_drop(self[method]);
    } else {
        request_signin_add(self[method]);
    }
}

function settings_new_account() {
    SETTINGS_OPEN = false;
    user_create_dialog();
}

function settings_toggle_account(self) {
    user_enable(self[account], not self[enabled_now]);
    settings_refresh();
}

function settings_toggle_role(self) {
    user_role(self[account], if(self[role_now] == "admin", "standard", "admin"));
    settings_refresh();
}

function settings_delete_account(self) {
    user_delete(self[account]);
    settings_refresh();
}

// -- Building (called once by SHELL.VSH's start) ----------------

function settings_build(parent) {
    settings_parent = parent;
    settings_built = false;

    // After a display change, from Settings or DISPLAYS in a terminal.
    var dc: element_ref = add element.panel(DisplayConfirm, parent: parent);
    add element.label(DisplayConfirmText, parent: dc);
    var dcb: element_ref = add element.row(SettingsRow, parent: dc);
    add element.button(DispKeepBtn, parent: dcb);
    add element.button(DispUndoBtn, parent: dcb);
}

function settings_build_panel(parent) {
    settings_ref = add element.panel(SettingsPanel, parent: parent);
    var top: element_ref = add element.row(SettingsRow, parent: settings_ref);
    add element.label(SettingsTitle, parent: top, size: (460, 24), text: "Settings");
    add element.button(CloseBtn, parent: top);

    var tabs: element_ref = add element.row(SettingsRow, parent: settings_ref);
    add element.button(TabAccount,  parent: tabs, page: "account");
    add element.button(TabPersonal, parent: tabs, page: "personalise");
    add element.button(TabTime,     parent: tabs, page: "time");
    add element.button(TabApps,     parent: tabs, page: "apps");
    add element.button(TabSystem,   parent: tabs, page: "system");
    add element.button(TabAdmin,    parent: tabs, page: "admin");

    // Account: everyone, for themselves.
    var acc: element_ref = add element.column(PageAccount, parent: settings_ref);
    add element.label(AccountTitle, parent: acc);
    settings_pw_ref = add element.row(SettingsRow, parent: acc);
    add element.button(PasswordBtn, parent: settings_pw_ref);
    var lock: element_ref = add element.row(SettingsRow, parent: acc);
    add element.label(MyLockText, parent: lock);
    add element.button(MyLockBtn, parent: lock, label: "-", delta: -60);
    add element.button(MyLockBtn, parent: lock, label: "+", delta: 60);
    add element.button(MyLockDefaultBtn, parent: lock);

    // Personalise: this user's look.
    var per: element_ref = add element.column(PagePersonal, parent: settings_ref);
    add element.label(SettingsTitle, parent: per, text: "Your look");
    var th: element_ref = add element.row(SettingsRow, parent: per);
    add element.label(ThemeText, parent: th);
    add element.button(PersonalBtn, parent: th, label: "<", what: "theme", delta: -1);
    add element.button(PersonalBtn, parent: th, label: ">", what: "theme", delta: 1);
    var ac: element_ref = add element.row(SettingsRow, parent: per);
    add element.label(AccentText, parent: ac);
    add element.label(AccentSwatch, parent: ac);
    add element.button(PersonalBtn, parent: ac, label: "<", what: "accent", delta: -1);
    add element.button(PersonalBtn, parent: ac, label: ">", what: "accent", delta: 1);
    var wl: element_ref = add element.row(SettingsRow, parent: per);
    add element.label(WallText, parent: wl);
    add element.button(PersonalBtn, parent: wl, label: "<", what: "wallpaper", delta: -1);
    add element.button(PersonalBtn, parent: wl, label: ">", what: "wallpaper", delta: 1);
    var wp: element_ref = add element.row(SettingsRow, parent: per);
    add element.label(WallPosText, parent: wp);
    add element.button(PersonalBtn, parent: wp, label: "<", what: "position", delta: -1);
    add element.button(PersonalBtn, parent: wp, label: ">", what: "position", delta: 1);
    add element.label(SettingsText, parent: per,
        text: "Any picture: right-click it, Set as wallpaper. Themes are /THEMES/*.VSH.");
    // Accessibility: bigger text, the magnifier; the High contrast theme
    // is a theme above.
    add element.label(SettingsTitle, parent: per, text: "Accessibility");
    var ts: element_ref = add element.row(SettingsRow, parent: per);
    add element.label(TextSizeText, parent: ts);
    add element.button(PersonalBtn, parent: ts, label: "<", what: "text_size", delta: -1);
    add element.button(PersonalBtn, parent: ts, label: ">", what: "text_size", delta: 1);
    var mg: element_ref = add element.row(SettingsRow, parent: per);
    add element.label(MagnifierText, parent: mg);
    add element.button(PersonalBtn, parent: mg, label: "<", what: "magnifier", delta: -1);
    add element.button(PersonalBtn, parent: mg, label: ">", what: "magnifier", delta: 1);
    add element.label(SettingsText, parent: per,
        text: "High contrast is a theme. Start and Settings: Tab, arrows, Enter.");

    // Time and keyboard.
    var tim: element_ref = add element.column(PageTime, parent: settings_ref);
    var tzr: element_ref = add element.row(SettingsRow, parent: tim);
    add element.label(TzText, parent: tzr);
    add element.button(TzBtn, parent: tzr, label: "<", delta: -1);
    add element.button(TzBtn, parent: tzr, label: ">", delta: 1);
    var tau: element_ref = add element.row(SettingsRow, parent: tim);
    add element.label(TimeAutoText, parent: tau);
    add element.button(TimeAutoBtn, parent: tau);
    var rtc: element_ref = add element.row(SettingsRow, parent: tim);
    add element.label(RtcText, parent: rtc);
    add element.button(RtcBtn, parent: rtc);
    add element.button(TimeSetBtn, parent: rtc);
    var kb: element_ref = add element.row(SettingsRow, parent: tim);
    add element.label(KbdText, parent: kb);
    add element.button(KbdBtn, parent: kb, label: "<", slot: 0, delta: -1);
    add element.button(KbdBtn, parent: kb, label: ">", slot: 0, delta: 1);
    add element.label(KbdAlsoText, parent: kb);
    add element.button(KbdBtn, parent: kb, label: "<", slot: 1, delta: -1);
    add element.button(KbdBtn, parent: kb, label: ">", slot: 1, delta: 1);
    var ks: element_ref = add element.row(AdminRow, parent: tim);
    add element.label(KbdSigninText, parent: ks);
    add element.button(KbdSigninBtn, parent: ks);

    // Apps: what opens each kind of file.
    var app: element_ref = add element.column(PageApps, parent: settings_ref);
    add element.label(SettingsTitle, parent: app, text: "Default apps");
    add element.label(SettingsText, parent: app,
        text: "Programs open as installed, text in the Text Editor, pictures");
    add element.label(SettingsText, parent: app,
        text: "in Pictures; anything else asks. Your choices:");
    add element.label(AppsNoneText, parent: app);
    settings_apps_ref = add element.column(ChoiceList, parent: app);
    add element.label(SettingsTitle, parent: app, text: "Going online");
    var onl: element_ref = add element.row(SettingsRow, parent: app);
    add element.label(SettingsText, parent: onl, text: "Before a program goes online the first time:");
    add element.button(OnlineAskBtn, parent: onl);
    settings_online_ref = add element.column(ChoiceList, parent: app);

    // System: the displays, the mode, About, Storage.
    var sys: element_ref = add element.column(PageSystem, parent: settings_ref);
    add element.label(SettingsTitle, parent: sys, text: "Displays (- + resolution)");
    settings_display_row(sys, DispRow1, DispText1, 1);
    settings_display_row(sys, DispRow2, DispText2, 2);
    settings_display_row(sys, DispRow3, DispText3, 3);
    settings_display_row(sys, DispRow4, DispText4, 4);
    add element.label(DispHint, parent: sys);
    var sc: element_ref = add element.row(SettingsRow, parent: sys);
    add element.label(ScaleText, parent: sc);
    add element.button(ScaleBtn, parent: sc, label: "<", delta: -1);
    add element.button(ScaleBtn, parent: sc, label: ">", delta: 1);
    var nw: element_ref = add element.row(SettingsRow, parent: sys);
    add element.label(NetText, parent: nw);
    add element.button(NetWifiBtn, parent: nw);
    var md: element_ref = add element.row(SettingsRow, parent: sys);
    add element.label(ModeText, parent: md);
    add element.button(ModeBtn, parent: md);
    var pw: element_ref = add element.row(SettingsRow, parent: sys);
    add element.label(PowerText, parent: pw);
    add element.button(PowerBtn, parent: pw);
    var aw: element_ref = add element.row(SettingsRow, parent: sys);
    add element.label(IdleText, parent: aw);
    add element.button(IdleBtn, parent: aw, label: "Screen", what: "mains screen");
    add element.button(IdleBtn, parent: aw, label: "Sleep", what: "mains sleep");
    var ab: element_ref = add element.row(IdleRow, parent: sys);
    add element.label(IdleTextB, parent: ab);
    add element.button(IdleBtn, parent: ab, label: "Screen", what: "battery screen");
    add element.button(IdleBtn, parent: ab, label: "Sleep", what: "battery sleep");
    var al: element_ref = add element.row(IdleRow, parent: sys);
    add element.label(IdleLidText, parent: al);
    add element.button(IdleBtn, parent: al, label: "Next", what: "mains lid");
    add element.label(IdleLidTextB, parent: al);
    add element.button(IdleBtn, parent: al, label: "Next", what: "battery lid");
    add element.label(SettingsTitle, parent: sys, text: "About");
    add element.label(VersionText, parent: sys);
    add element.label(CpuText, parent: sys);
    add element.label(RamText, parent: sys);
    add element.label(DisplayText, parent: sys);
    var up: element_ref = add element.row(SettingsRow, parent: sys);
    add element.label(UptimeText, parent: up);
    add element.button(SafeModeBtn, parent: up);
    add element.label(SettingsTitle, parent: sys, text: "Updates");
    var upd: element_ref = add element.row(SettingsRow, parent: sys);
    add element.button(UpdateBtn, parent: upd);
    add element.button(UpdateCancelBtn, parent: upd);
    add element.label(UpdateText1, parent: sys);
    add element.label(UpdateText2, parent: sys);
    add element.label(UpdateText3, parent: sys);
    var tb: element_ref = add element.row(SettingsRow, parent: sys);
    add element.label(UpdateTestText, parent: tb);
    add element.button(UpdateTestBtn, parent: tb);
    add element.button(UpdateBackBtn, parent: tb);
    var br: element_ref = add element.row(SettingsRow, parent: sys);
    add element.label(BrowserText1, parent: br);
    add element.button(BrowserBtn, parent: br);
    add element.label(BrowserText2, parent: sys);
    var st: element_ref = add element.row(SettingsRow, parent: sys);
    add element.label(SettingsText, parent: st, font_weight: 700, text: "Storage");
    add element.button(InstallBtn, parent: st);
    settings_storage_ref = add element.column(ChoiceList, parent: sys);

    // Admin: the system's rules, the network, the accounts.
    var adm: element_ref = add element.column(PageAdmin, parent: settings_ref);
    var sys_head: element_ref = add element.row(AdminRow, parent: adm);
    add element.label(AdminTitle, parent: sys_head, size: (300, 24));
    add element.button(ElevateBtn, parent: sys_head);
    var sl: element_ref = add element.row(AdminRow, parent: adm);
    add element.label(SysLockText, parent: sl);
    add element.button(PolicyBtn, parent: sl, label: "-", setting: "LOCK_IDLE_TIMEOUT", delta: -60, lowest: 0);
    add element.button(PolicyBtn, parent: sl, label: "+", setting: "LOCK_IDLE_TIMEOUT", delta: 60, lowest: 0);
    var gr: element_ref = add element.row(AdminRow, parent: adm);
    add element.label(GuestText, parent: gr);
    add element.button(GuestBtn, parent: gr);
    var nr: element_ref = add element.row(AdminRow, parent: adm);
    add element.label(NetText, parent: nr);
    add element.button(NetDhcpBtn, parent: nr);
    var nr2: element_ref = add element.row(AdminRow, parent: adm);
    add element.label(DnsText, parent: nr2);
    add element.button(NetAddrBtn, parent: nr2);
    add element.button(NetDnsBtn, parent: nr2);
    var bo: element_ref = add element.row(AdminRow, parent: adm);
    add element.label(BackoffText, parent: bo);
    var bo2: element_ref = add element.row(AdminRow, parent: adm);
    add element.label(SettingsText, parent: bo2, text: "  tries");
    add element.button(PolicyBtn, parent: bo2, label: "-", setting: "LOGIN_BACKOFF_AFTER", delta: -1, lowest: 1);
    add element.button(PolicyBtn, parent: bo2, label: "+", setting: "LOGIN_BACKOFF_AFTER", delta: 1, lowest: 1);
    add element.label(SettingsText, parent: bo2, text: "  longest");
    add element.button(PolicyBtn, parent: bo2, label: "-", setting: "LOGIN_BACKOFF_MAX", delta: -30, lowest: 1);
    add element.button(PolicyBtn, parent: bo2, label: "+", setting: "LOGIN_BACKOFF_MAX", delta: 30, lowest: 1);
    var ln: element_ref = add element.row(AdminRow, parent: adm);
    add element.label(LengthsText, parent: ln);
    var ln2: element_ref = add element.row(AdminRow, parent: adm);
    add element.label(SettingsText, parent: ln2, text: "  PIN");
    add element.button(PolicyBtn, parent: ln2, label: "-", setting: "PIN_MIN_LENGTH", delta: -1, lowest: 4);
    add element.button(PolicyBtn, parent: ln2, label: "+", setting: "PIN_MIN_LENGTH", delta: 1, lowest: 4);
    add element.label(SettingsText, parent: ln2, text: "  password");
    add element.button(PolicyBtn, parent: ln2, label: "-", setting: "PASSWORD_MIN_LENGTH", delta: -1, lowest: 4);
    add element.button(PolicyBtn, parent: ln2, label: "+", setting: "PASSWORD_MIN_LENGTH", delta: 1, lowest: 4);
    var st: element_ref = add element.row(AdminRow, parent: adm);
    add element.label(StepsAdmText, parent: st);
    add element.button(StepsBtn, parent: st, setting: "MIN_STEPS_ADMIN");
    var st2: element_ref = add element.row(AdminRow, parent: adm);
    add element.label(StepsStdText, parent: st2);
    add element.button(StepsBtn, parent: st2, setting: "MIN_STEPS_STANDARD");
    var ah: element_ref = add element.row(AdminRow, parent: adm);
    add element.label(SettingsTitle, parent: ah, size: (300, 24), text: "Accounts");
    add element.button(NewAccountBtn, parent: ah);
    settings_list_ref = add element.column(AccountList, parent: adm);
}

// Display n's row: what it shows, then its buttons.
function settings_display_row(page, row_def, text_def, n) {
    var row: element_ref = add element.row(row_def, parent: page);
    add element.label(text_def, parent: row);
    add element.button(DispModeBtn, parent: row, label: "-", display: n, delta: -1);
    add element.button(DispModeBtn, parent: row, label: "+", display: n, delta: 1);
    add element.button(DispMainBtn, parent: row, display: n);
    add element.button(DispMoveBtn, parent: row, label: "<<", display: n, delta: -1);
    add element.button(DispMoveBtn, parent: row, label: ">>", display: n, delta: 1);
}
