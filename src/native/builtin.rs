// -----| built-in apps whose windows are defined by VSH |-----
//
// A built-in app (the Terminal, the File Manager, the Mesh Manager) can have
// a window made as a native app's is (native/ui.rs): its look and layout are
// a `ui.vsh` in /system/apps/<app>, and the user restyles it with
// /home/<user>/apps/<app id>.vsh. What differs from a native app is where
// its program is: here, a Rust object in the kernel (`Program`), with no
// process. The native ABI has no calls for what these apps do (terminal
// commands, folders, the bin, the mesh), and the state they work on is the
// kernel's already.
//
// The plain window each app had before stays, as the fallback: `open` gives
// an Err when the shipped scripts can't make a window (missing, broken, or
// without a view the app needs), and the app then opens the plain one. A
// mistake in the user's own override is said in a notification, and the
// window opens with the shipped look.
//
// A window is made of
// - elements from the scripts: toolbars, tabs, status lines. The program
//   writes their variables (`Win::set`), runs their `on_event` blocks for
//   lists they rebuild (`Win::trigger`), and hears what they `emit`;
// - views: `element.canvas`es the program paints itself (`Program::paint`),
//   straight on the screen's buffer, with Renderer or render2d.
//
// Options: `set APP_OPTIONS = { wrap: true }` in a script sets what the app
// itself does (each app lists its own); scripts read them all as OPTIONS.
// What the user changes in the window is kept with `Win::save_option`, in
// /home/<user>/apps/<app id>.options.vsh, loaded between the shipped script
// and the override: what the override names is always as it says.
//
// Everything here runs on the GUI task. `Program` methods are called with
// the program locked and no window, so they may use `Win` freely. They must
// not open or close things that need this same program: a terminal command
// that opens a terminal runs inside one's `event`.

use super::*;
use crate::gui::gui_toolkit::Rect;
use pc_keyboard::KeyCode;

/// What a built-in app's window is made from.
pub struct Def {
    /// Its id, as a native app's: names the user's override.
    pub id: &'static str,
    pub name: &'static str,
    /// The folder its scripts are in, and the scripts in it.
    pub folder: &'static str,
    pub scripts: &'static [&'static str],
    /// The canvases the program paints: without one of them, a script can't
    /// be used.
    pub views: &'static [&'static str],
    /// Whose last place the window opens at (gui::window_places), else at
    /// `at`, with content of `size`.
    pub place: &'static str,
    pub at: (i32, i32),
    pub size: (u32, u32),
    /// With less than this much content it can't show what it's for: it isn't
    /// opened in a tile smaller than that. (0, 0): it can be any size.
    pub min: (u32, u32),
    /// Tab, the arrows, Enter and Space are always the program's (a
    /// terminal's); otherwise they move between the window's elements while
    /// one has the keyboard, and Tab starts that.
    pub takes_tab: bool,
}

pub enum Event {
    /// A script's emit(name, value), and whether a click ran it.
    Emit(String, VValue, bool),
    /// A typed character, or a key that makes none.
    Char(char),
    Key(KeyCode),
    /// The left button on a view: pressed, moved while held (wherever that
    /// is), let go. Positions are in the view.
    Press { view: String, x: i32, y: i32 },
    Drag { view: String, x: i32, y: i32 },
    Release { view: String, x: i32, y: i32 },
    RightPress { view: String, x: i32, y: i32 },
    /// The pointer over a view, no button held; `view` "" once it left.
    Hover { view: String, x: i32, y: i32 },
    /// Wheel steps (as MOUSE_STATE's: down is more), with Ctrl held or not.
    Wheel { view: String, x: i32, y: i32, by: i32, ctrl: bool },
    /// A field's text: changed, or submitted (Enter).
    Field { name: String, text: String, submitted: bool },
    /// A view has a size, or another one.
    Resized { view: String, w: i32, h: i32 },
    /// The scripts were loaded again: variables are kept, lists made with
    /// `trigger` are gone.
    Reloaded,
}

pub trait Program: Send {
    /// Before the scripts load: the variables they start with.
    fn opening(&mut self, _win: &Win) {}
    fn event(&mut self, win: &Win, ev: Event);
    /// Paint `view`, at `area` on the screen, which drawing is clipped to.
    fn paint(&mut self, win: &Win, view: &str, area: Rect, palette: &ColorPalette);
    /// Every turn of the GUI loop. True: paint again.
    fn tick(&mut self, _win: &Win, _ms: u64) -> bool {
        false
    }
    /// A key pressed with Ctrl held (`letter`: the one it types in the
    /// layout in use), before anything else has it. True if it's taken.
    fn shortcut(&mut self, _win: &Win, _key: KeyCode, _letter: Option<char>, _shift: bool) -> bool {
        false
    }
    /// The close button. False: the window stays (a question is asked).
    fn closing(&mut self, _win: &Win) -> bool {
        true
    }
    /// The window has gone (closed, or the user signed out).
    fn closed(&mut self) {}
}

/// A program's own window.
#[derive(Clone)]
pub struct Win {
    win: Arc<AppWindow>,
    asked: Arc<Mutex<Asked>>,
}

/// What a program asked for that is done between its calls.
#[derive(Default)]
struct Asked {
    close: bool,
    /// Give this field the keyboard ("": none), and how many more turns to
    /// try (it may not be laid out yet).
    focus: Option<(String, u32)>,
    /// Options to keep, and when the last one came.
    save: Vec<(String, VValue)>,
    saved_at: u64,
}

struct Instance {
    win: Win,
    program: Arc<Mutex<Box<dyn Program>>>,
}

static PROGRAMS: Mutex<Vec<Instance>> = Mutex::new(Vec::new());

/// Options are written once none has changed for this long.
const SAVE_AFTER_MS: u64 = 1000;

impl Win {
    pub fn id(&self) -> u32 {
        self.win.id()
    }

    /// Write a script variable (elements that read it follow). Kept across
    /// a reload.
    pub fn set(&self, name: &str, value: VValue) {
        debug_assert!(valid_name(name));
        let mut ui = self.win.ui.lock();
        if ui.app_vars.get(name) == Some(&value) {
            return;
        }
        ui.interp.set_global(name, value.clone());
        ui.app_vars.insert(String::from(name), value);
        drop(ui);
        self.redraw();
    }

    pub fn set_text(&self, name: &str, text: &str) {
        self.set(name, VValue::String(String::from(text)));
    }

    /// Run the scripts' `on_event name(...)` blocks.
    pub fn trigger(&self, name: &str, payload: &[(&str, VValue)]) {
        let payload: BTreeMap<String, VValue> = payload.iter().map(|(k, v)| (String::from(*k), v.clone())).collect();
        let errs = {
            let mut guard = self.win.ui.lock();
            let ui = &mut *guard;
            let mut host = AppHost {
                win: &self.win,
                shell: &mut ui.shell,
                app_theme: &mut ui.app_theme,
                theme_dirty: &mut ui.theme_dirty,
                look: &mut ui.look,
                options: &mut ui.options,
                actions: &mut ui.actions,
                now: now(),
                clicked: false,
            };
            ui.interp.trigger(name, None, &payload, &mut host)
        };
        for e in errs {
            self.win.error(e);
        }
        self.redraw();
    }

    /// An option (APP_OPTIONS), if a script or the user gave it.
    pub fn option(&self, name: &str) -> Option<VValue> {
        self.win.ui.lock().options.get(name).cloned()
    }

    pub fn option_bool(&self, name: &str, or: bool) -> bool {
        match self.option(name) {
            Some(VValue::Boolean(b)) => b,
            _ => or,
        }
    }

    pub fn option_int(&self, name: &str, or: i64) -> i64 {
        match self.option(name) {
            Some(VValue::Integer(n)) => n,
            _ => or,
        }
    }

    /// The user chose this in the window: in force now, and kept.
    /// (VValue::None forgets it.)
    pub fn save_option(&self, name: &str, value: VValue) {
        put_option(&mut self.win.ui.lock().options, name, &value);
        let mut a = self.asked.lock();
        a.save.retain(|(k, _)| k != name);
        a.save.push((String::from(name), value));
        a.saved_at = crate::arch::time::now_ms();
        drop(a);
        self.redraw();
    }

    /// Where a view is on the screen, if it's shown.
    pub fn view_rect(&self, view: &str) -> Option<Rect> {
        self.win.ui.lock().shell.canvas_rect(view).map(rect_of)
    }

    /// Set a field's text (no Field event comes of it).
    pub fn set_field(&self, name: &str, text: &str) -> bool {
        let ok = self.win.ui.lock().shell.set_field(name, text);
        self.redraw();
        ok
    }

    /// Scroll the element whose `id` is `name` by pages of it and by pixels.
    pub fn scroll(&self, name: &str, pages: i32, px: i32) {
        self.win.ui.lock().shell.scroll_named(name, pages, px);
        self.redraw();
    }

    /// How wide its content is, at a text size of 100% (None: minimized).
    pub fn width(&self) -> Option<i32> {
        let wm = crate::gui::desktop::DESKTOP_WM.lock();
        let w = wm.windows.iter().find(|w| w.id == self.id())?;
        (w.state != crate::gui::desktop::WindowState::Minimized)
            .then(|| w.content_rect().w as i32 * 100 / ui_runtime::scale().max(1) as i32)
    }

    /// Give field `name` the keyboard; "" gives it back to the program.
    pub fn focus(&self, name: &str) {
        self.asked.lock().focus = Some((String::from(name), 30));
    }

    /// After a click on a button: the keys are the program's again, instead
    /// of Enter clicking the button once more. One reached with Tab keeps them.
    pub fn keys_after_click(&self) {
        self.win.ui.lock().shell.disengage_click();
    }

    /// A field has the keyboard.
    pub fn in_field(&self) -> bool {
        self.win.ui.lock().shell.field_has_keys()
    }

    /// The window's colours (its APP_THEME over the system's).
    pub fn palette(&self) -> ColorPalette {
        let own = self.win.ui.lock().palette;
        own.unwrap_or_else(|| crate::gui::gui_toolkit::ACTIVE_THEME.lock().palette)
    }

    /// A key of THEME, as the window's scripts see it.
    fn theme(&self, key: &str) -> Option<VValue> {
        match self.win.ui.lock().interp.get_global("THEME") {
            Some(VValue::Object(o)) => o.get(key).cloned(),
            _ => None,
        }
    }

    pub fn theme_text(&self, key: &str) -> Option<String> {
        match self.theme(key) {
            Some(VValue::String(s)) => Some(s),
            _ => None,
        }
    }

    pub fn theme_int(&self, key: &str) -> Option<i64> {
        match self.theme(key) {
            Some(VValue::Integer(n)) => Some(n),
            _ => None,
        }
    }

    pub fn redraw(&self) {
        DIRTY.store(true, Ordering::Release);
    }

    /// Close the window (without asking `closing`).
    pub fn close(&self) {
        self.asked.lock().close = true;
    }
}

fn rect_of(r: crate::gfx::render2d::IRect) -> Rect {
    Rect::new(r.x, r.y, r.w.max(0) as u32, r.h.max(0) as u32)
}

// =====================================================================
// -----| opening and loading |-----
// =====================================================================

/// Open a window for `program`. An Err says why the shipped scripts can't
/// make one: open the plain window instead. DESKTOP_WM and the shell's
/// GLOBAL_ENGINE must not be held.
pub fn open(def: &'static Def, mut program: Box<dyn Program>) -> Result<u32, String> {
    crate::gfx::render2d_kernel::ensure_fonts();
    let abilities = ability::UI_SCRIPT | ability::UI_USER_SCRIPT | ability::UI_NOTIFY | ability::SEC_INPUT;
    let app = App {
        id: String::from(def.id),
        name: String::from(def.name),
        version: String::new(),
        exe: String::new(),
        folder: String::from(def.folder),
        base: abilities,
        security_grants: 0,
        performance_grants: 0,
        mode: App::mode_for(abilities, 0, 0, false),
        console: false,
        ui_scripts: def.scripts.iter().map(|s| String::from(*s)).collect(),
        placement: 0,
        cell: None,
        endpoints: Arc::new(crate::native::net::Endpoints::default()),
    };
    let win = Win {
        win: Arc::new(AppWindow {
            window_id: AtomicU32::new(0),
            pid: 0,
            app,
            title: String::from(def.name),
            ui: Mutex::new(AppUi::new()),
            queue: Mutex::new(Queue { q: VecDeque::new(), lost: false }),
            pending: AtomicU32::new(0),
            closed: AtomicBool::new(false),
            canvas_px: AtomicUsize::new(0),
            warned_input: AtomicBool::new(false),
            builtin: Some(def),
        }),
        asked: Arc::new(Mutex::new(Asked::default())),
    };
    program.opening(&win);
    if let Some(e) = load_checked(&win.win) {
        crate::serial_println!("[APPUI] {}: the plain window instead: {}", def.id, e);
        return Err(e);
    }
    let (palette, look) = {
        let mut ui = win.win.ui.lock();
        ui.palette_dirty = false;
        ui.look.dirty = false;
        (ui.palette, ui.look.clone())
    };
    let (w, h) = look.window_size(def.size.0, def.size.1);
    let min = if def.min == (0, 0) { def.min } else { look.window_size(def.min.0, def.min.1) };
    let id = {
        let mut wm = crate::gui::desktop::DESKTOP_WM.lock();
        let id = wm.open_cascaded_least(def.place, def.name, (def.at.0, def.at.1, w, h), min, 0);
        if let Some(dw) = wm.window_mut(id) {
            dw.palette = palette;
            look.apply(dw);
        }
        id
    };
    win.win.window_id.store(id, Ordering::Release);
    let actions = take_actions(&win.win);
    run_actions(&win.win, actions);
    WINDOWS.lock().push(win.win.clone());
    PROGRAMS.lock().push(Instance { win, program: Arc::new(Mutex::new(program)) });
    DIRTY.store(true, Ordering::Release);
    Ok(id)
}

/// Load a built-in app's scripts, the user's too; if theirs have a mistake,
/// say so and leave them out: their own script first (what they chose in the
/// app, its options file, still counts), then the options too. What's wrong
/// with the shipped ones, if they can't be used either.
pub(super) fn load_checked(win: &AppWindow) -> Option<String> {
    OPTIONS_GEN.fetch_add(1, Ordering::AcqRel);
    let mut scripts = gather_scripts(win, true);
    let first = first_wrong(win, load_scripts(win, scripts.clone()))?;
    let mut wrong = Some(first.clone());
    // (Shipped, then the options, then their script: ui.rs.)
    while wrong.is_some() && scripts.len() > win.app.ui_scripts.len() {
        if let Some((path, _)) = scripts.pop() {
            crate::serial_println!("[APPUI] {}: without {}: {}", win.app.id, path, wrong.unwrap_or_default());
        }
        wrong = first_wrong(win, load_scripts(win, scripts.clone()));
        if wrong.is_none() {
            // The file's name is enough: a notification is narrow.
            let e = match user_apps_folder() {
                Some(f) => first.replace(&format!("{}/", f), ""),
                None => first.clone(),
            };
            crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, &win.app.name, &format!("Your changes aren't used: {}", e));
        }
    }
    wrong
}

fn first_wrong(win: &AppWindow, errs: Vec<String>) -> Option<String> {
    if let Some(e) = errs.into_iter().next() {
        return Some(e);
    }
    let views = win.builtin.map_or(&[][..], |d| d.views);
    let ui = win.ui.lock();
    views.iter().find(|v| ui.shell.canvas_size(v).is_none()).map(|v| format!("no canvas has the id \"{}\"", v))
}

/// Is `window_id` a built-in app's window made here?
pub fn owns(window_id: u32) -> bool {
    find(window_id).is_some_and(|w| w.builtin.is_some())
}

/// The windows open with id `app`, the one in front first.
pub fn windows_of(app: &str) -> Vec<u32> {
    let ids: Vec<u32> = PROGRAMS.lock().iter().filter(|i| i.win.win.app.id == app).map(|i| i.win.id()).collect();
    let wm = crate::gui::desktop::DESKTOP_WM.lock();
    let mut out: Vec<(i32, u32)> = wm.windows.iter().filter(|w| ids.contains(&w.id)).map(|w| (w.z_order, w.id)).collect();
    out.sort_by(|a, b| b.cmp(a));
    out.into_iter().map(|w| w.1).collect()
}

/// The keys held with the key or press a program is being told of, which
/// may be let go by then; HELD_NOW outside of that.
static EVENT_HELD: AtomicU8 = AtomicU8::new(HELD_NOW);
const HELD_NOW: u8 = 0xFF;

/// Ctrl, Shift and Alt, as they were when what is being handled was
/// pressed. For code that a built-in app's window and a plain one share.
pub fn held() -> (bool, bool, bool) {
    let h = match EVENT_HELD.load(Ordering::Relaxed) {
        HELD_NOW => super::keys_held(),
        h => h,
    };
    (h & 1 != 0, h & 2 != 0, h & 4 != 0)
}

/// The `Win` of window `id`.
pub fn win(id: u32) -> Option<Win> {
    PROGRAMS.lock().iter().find(|i| i.win.id() == id).map(|i| i.win.clone())
}

fn instance(id: u32) -> Option<(Win, Arc<Mutex<Box<dyn Program>>>)> {
    PROGRAMS.lock().iter().find(|i| i.win.id() == id).map(|i| (i.win.clone(), i.program.clone()))
}

// =====================================================================
// -----| each turn of the GUI loop |-----
// =====================================================================

/// Give each program its events, and do what it asked for (ui::pump).
pub(super) fn run(ms: u64) {
    let all: Vec<(Win, Arc<Mutex<Box<dyn Program>>>)> = PROGRAMS.lock().iter().map(|i| (i.win.clone(), i.program.clone())).collect();
    for (win, program) in all {
        let id = win.id();
        // Signing out closes every window.
        let there = crate::gui::desktop::DESKTOP_WM.lock().windows.iter().any(|w| w.id == id);
        let mut close = !there;
        // Another text size: its elements are made again at it.
        if there && win.win.ui.lock().scale != ui_runtime::scale() {
            reload_window(&win.win);
        }
        while let Some((ev, _)) = if close { None } else { win.win.pop() } {
            let held = match &ev {
                Ev::Key(_, _, held) => *held,
                Ev::Pointer(_, PointerAction::Press, ..) => super::PRESS_HELD.load(Ordering::Relaxed),
                _ => HELD_NOW,
            };
            let ev = match ev {
                Ev::Close => {
                    close = program.lock().closing(&win);
                    continue;
                }
                Ev::Emit(n, v, clicked) => Event::Emit(n, v, clicked),
                Ev::Key(Some(c), ..) => Event::Char(c),
                Ev::Key(None, name, _) => match key_named(name) {
                    Some(k) => Event::Key(k),
                    None => continue,
                },
                Ev::Pointer(view, PointerAction::Press, x, y) => Event::Press { view, x, y },
                Ev::Pointer(view, PointerAction::Drag, x, y) => Event::Drag { view, x, y },
                Ev::Pointer(view, PointerAction::Release, x, y) => Event::Release { view, x, y },
                Ev::RightPress(view, x, y) => Event::RightPress { view, x, y },
                Ev::Hover(view, x, y) => Event::Hover { view, x, y },
                Ev::Wheel(view, by, ctrl, x, y) => Event::Wheel { view, x, y, by, ctrl },
                Ev::Field(name, change, text) => Event::Field { name, text: String::from(text.as_str()), submitted: change == FieldChange::Submitted },
                Ev::Canvas(view, w, h) => Event::Resized { view, w, h },
                Ev::Reloaded => Event::Reloaded,
                // Logged by AppWindow::error; no process, so no mode of its own.
                Ev::Error(_) | Ev::Mode(_) => continue,
            };
            EVENT_HELD.store(held, Ordering::Relaxed);
            program.lock().event(&win, ev);
            EVENT_HELD.store(HELD_NOW, Ordering::Relaxed);
        }
        if !close && program.lock().tick(&win, ms) {
            win.redraw();
        }
        let (focus, save) = {
            let mut a = win.asked.lock();
            close |= a.close;
            let due = !a.save.is_empty() && (close || ms.wrapping_sub(a.saved_at) >= SAVE_AFTER_MS);
            (a.focus.take(), if due { core::mem::take(&mut a.save) } else { Vec::new() })
        };
        // (Not after a sign-out: the next user's home isn't theirs.)
        if !save.is_empty() && there {
            write_options(&win, save);
        }
        if close {
            PROGRAMS.lock().retain(|i| i.win.id() != id);
            program.lock().closed();
            close_window(&win.win);
            continue;
        }
        let mut ui = win.win.ui.lock();
        if let Some((name, tries)) = focus {
            if name.is_empty() {
                ui.shell.disengage();
            } else if !ui.shell.focus_field(&name) && tries > 0 {
                win.asked.lock().focus.get_or_insert((name, tries - 1));
            }
        }
        // `set APP_OPTIONS` in a handler, and saved ones.
        let differs = !matches!(ui.interp.get_global("OPTIONS"), Some(VValue::Object(o)) if *o == ui.options);
        if differs {
            let all = VValue::Object(ui.options.clone());
            ui.interp.set_global("OPTIONS", all);
        }
    }
}

/// The keys ui::raw_key names.
fn key_named(name: &str) -> Option<KeyCode> {
    use KeyCode as K;
    Some(match name {
        "left" => K::ArrowLeft,
        "right" => K::ArrowRight,
        "up" => K::ArrowUp,
        "down" => K::ArrowDown,
        "home" => K::Home,
        "end" => K::End,
        "page_up" => K::PageUp,
        "page_down" => K::PageDown,
        "insert" => K::Insert,
        "delete" => K::Delete,
        "f1" => K::F1,
        "f2" => K::F2,
        "f3" => K::F3,
        "f4" => K::F4,
        "f5" => K::F5,
        "f6" => K::F6,
        "f7" => K::F7,
        "f8" => K::F8,
        "f9" => K::F9,
        "f10" => K::F10,
        "f11" => K::F11,
        "f12" => K::F12,
        _ => return None,
    })
}

/// Paint one of the window's views, clipped to it.
pub(super) fn paint_view(win: &AppWindow, view: &str, area: crate::gfx::render2d::IRect) {
    use crate::gui::ui::{clip_set, CLIP_X, CLIP_X2, CLIP_Y, CLIP_Y2};
    let Some((win, program)) = instance(win.id()) else { return };
    // Busy only if this runs inside one of its own calls: then not now.
    let Some(mut program) = program.try_lock() else { return };
    let old = (CLIP_X.load(Ordering::Relaxed), CLIP_Y.load(Ordering::Relaxed), CLIP_X2.load(Ordering::Relaxed), CLIP_Y2.load(Ordering::Relaxed));
    let (x, y) = (old.0.max(area.x), old.1.max(area.y));
    let (x2, y2) = (old.2.min(area.x + area.w), old.3.min(area.y + area.h));
    if x >= x2 || y >= y2 {
        return;
    }
    clip_set(x, y, (x2 - x) as u32, (y2 - y) as u32);
    let palette = win.palette();
    program.paint(&win, view, rect_of(area), &palette);
    clip_set(old.0, old.1, (old.2 - old.0).max(0) as u32, (old.3 - old.1).max(0) as u32);
}

/// The pointer at (x, y) over a built-in app's window, no button held: its
/// program hears where in which view, once per move.
pub(super) fn hover(win: &AppWindow, x: i32, y: i32) {
    static LAST: Mutex<(u32, i32, i32, bool)> = Mutex::new((0, 0, 0, false));
    let at = win.ui.lock().shell.canvas_at(x, y);
    {
        let mut last = LAST.lock();
        let new = (win.id(), x, y, at.is_some());
        // Off every view: said once.
        if *last == new || (at.is_none() && !(last.0 == new.0 && last.3)) {
            return;
        }
        *last = new;
    }
    let (view, vx, vy) = at.unwrap_or_default();
    // Moves it hasn't read yet become this one.
    {
        let mut q = win.queue.lock();
        if let Some(e @ Ev::Hover(..)) = q.q.back_mut() {
            *e = Ev::Hover(view, vx, vy);
            return;
        }
    }
    win.push(Ev::Hover(view, vx, vy));
}

/// A key went down with Ctrl held (main.rs): the built-in app in front may
/// take it.
pub fn shortcut(key: KeyCode, shift: bool) -> bool {
    let Some(id) = crate::gui::desktop::DESKTOP_WM.lock().focused_id else { return false };
    let Some((win, program)) = instance(id) else { return false };
    let letter = crate::sys::keyboard_layout::letter(key);
    let took = program.lock().shortcut(&win, key, letter, shift);
    took
}

// =====================================================================
// -----| options |-----
// =====================================================================

/// Bumped when options are written or scripts loaded again.
static OPTIONS_GEN: AtomicU64 = AtomicU64::new(1);
/// What user_options read last: the user's folder and OPTIONS_GEN then, and
/// each app's.
static OPTIONS_READ: Mutex<(String, u64, BTreeMap<String, BTreeMap<String, VValue>>)> = Mutex::new((String::new(), 0, BTreeMap::new()));

fn put_option(all: &mut BTreeMap<String, VValue>, name: &str, value: &VValue) {
    match value {
        VValue::None => {
            all.remove(name);
        }
        v => {
            all.insert(String::from(name), v.clone());
        }
    }
}

/// `set APP_OPTIONS = {...}`: each adds to the last.
pub(super) fn take_options(all: &mut BTreeMap<String, VValue>, value: &VValue) -> Result<(), String> {
    let VValue::Object(o) = value else {
        return Err(format!("APP_OPTIONS expects an object, got {}", value.type_name()));
    };
    for (k, v) in o {
        // Written back as a script (`literal`): only what that can say.
        literal(v).ok_or_else(|| format!("APP_OPTIONS[{}] can't be {}", k, v.type_name()))?;
        put_option(all, k, v);
    }
    Ok(())
}

pub(super) fn options_file(folder: &str, id: &str) -> String {
    format!("{}/{}.options.vsh", folder, id)
}

/// `v` as VSH writes it.
fn literal(v: &VValue) -> Option<String> {
    Some(match v {
        VValue::None => String::from("none"),
        VValue::Integer(_) | VValue::Boolean(_) | VValue::Color(_) => v.to_display(),
        VValue::Float(f) if f.is_finite() => v.to_display(),
        VValue::String(s) => {
            let mut out = String::from("\"");
            for c in s.chars() {
                match c {
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    '"' | '\\' | '{' | '}' => {
                        out.push('\\');
                        out.push(c);
                    }
                    c => out.push(c),
                }
            }
            out.push('"');
            out
        }
        VValue::Array(a) => format!("[{}]", a.iter().map(literal).collect::<Option<Vec<_>>>()?.join(", ")),
        VValue::Object(o) => {
            let mut parts = Vec::new();
            for (k, v) in o {
                if !valid_name(k) {
                    return None;
                }
                parts.push(format!("{}: {}", k, literal(v)?));
            }
            format!("{{ {} }}", parts.join(", "))
        }
        _ => return None,
    })
}

/// Runs a script for its APP_OPTIONS alone.
struct OptionsHost(BTreeMap<String, VValue>);

impl Host for OptionsHost {
    fn set_system(&mut self, name: &str, value: &VValue) -> Result<(), String> {
        if name == "APP_OPTIONS" { take_options(&mut self.0, value) } else { Ok(()) }
    }
    fn call(&mut self, _: &str, _: &[CallArg]) -> Option<Result<VValue, String>> {
        None
    }
    fn add_element(&mut self, _: &str, _: &ElementDef, _: &[CallArg], _: &[(String, Result<VValue, String>)]) -> Result<VValue, String> {
        Err(String::from("no window"))
    }
    fn snapshot_key(&self, key: &str) -> bool {
        ui_runtime::is_snapshot_key(key)
    }
    fn element_prop(&mut self, _: u32, _: &str) -> Result<VValue, String> {
        Err(String::from("no window"))
    }
    fn is_element_kind(&self, kind: &str) -> bool {
        ui_runtime::APP_KINDS.contains(&kind)
    }
    fn read_file(&mut self, path: &str) -> Result<String, String> {
        Err(format!("{}: not imported here", path))
    }
}

/// The APP_OPTIONS the scripts at `paths` set (a missing one sets none).
fn read_options(paths: &[String]) -> BTreeMap<String, VValue> {
    let mut host = OptionsHost(BTreeMap::new());
    let mut interp = Interp::new();
    interp.set_global("THEME", VValue::Object(crate::vsh::vscript::theme_object_from_palette()));
    interp.set_global("OPTIONS", VValue::Object(BTreeMap::new()));
    for p in paths {
        if crate::fs::vfs::VFS.stat(p).is_some() {
            if let Ok(text) = read_script(p) {
                interp.load(p, &text, &mut host);
            }
        }
    }
    host.0
}

/// A number that changes when any app's options may have: they were saved,
/// scripts were loaded again, or someone else is signed in.
pub fn options_gen() -> u64 {
    let folder = user_apps_folder().unwrap_or_default();
    let mut read = OPTIONS_READ.lock();
    if read.0 != folder {
        *read = (folder, 0, BTreeMap::new());
        OPTIONS_GEN.fetch_add(1, Ordering::AcqRel);
    }
    OPTIONS_GEN.load(Ordering::Acquire)
}

/// The options the user gave the app with this id (saved in its window, and
/// in their override), with no window of it open. Kept until options_gen()
/// changes; the first call after that reads two files.
pub fn user_options(id: &str) -> BTreeMap<String, VValue> {
    let now_gen = options_gen();
    let Some(folder) = user_apps_folder() else { return BTreeMap::new() };
    {
        let mut read = OPTIONS_READ.lock();
        if read.1 != now_gen {
            read.1 = now_gen;
            read.2.clear();
        }
        if let Some(o) = read.2.get(id) {
            return o.clone();
        }
    }
    let found = read_options(&[options_file(&folder, id), format!("{}/{}.vsh", folder, id)]);
    let mut read = OPTIONS_READ.lock();
    if read.0 == folder && read.1 == now_gen {
        read.2.insert(String::from(id), found.clone());
    }
    found
}

/// Add `new` to the options saved for the app with this id. False (said so)
/// if they can't be written.
fn write_options_file(folder: &str, id: &str, app_name: &str, new: &[(String, VValue)]) -> bool {
    let path = options_file(folder, id);
    let mut all = read_options(core::slice::from_ref(&path));
    for (k, v) in new {
        put_option(&mut all, k, v);
    }
    let mut text = String::from("// What was chosen in the window. Written by VEILOS: put your own changes in\n// ");
    text.push_str(&format!("{}.vsh, which is loaded after this and wins.\nset APP_OPTIONS = {{\n", id));
    for (k, v) in &all {
        if let Some(v) = literal(v) {
            text.push_str(&format!("    {}: {},\n", k, v));
        }
    }
    text.push_str("};\n");
    let vfs = &crate::fs::vfs::VFS;
    if vfs.stat(folder).is_none() {
        let _ = vfs.create_dir(folder);
    }
    let ok = vfs.write_file(&path, text.as_bytes()).is_ok();
    if !ok {
        crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, app_name, "Your choice couldn't be saved: your home folder can't be written");
    }
    OPTIONS_GEN.fetch_add(1, Ordering::AcqRel);
    ok
}

/// Add `new` to the app's saved options, and to its other windows'.
fn write_options(win: &Win, new: Vec<(String, VValue)>) {
    let Some(folder) = user_apps_folder() else { return };
    let id = &win.win.app.id;
    write_options_file(&folder, id, &win.win.app.name, &new);
    let others: Vec<Win> = PROGRAMS.lock().iter().filter(|i| i.win.win.app.id == *id && i.win.id() != win.id()).map(|i| i.win.clone()).collect();
    for o in others {
        let mut ui = o.win.ui.lock();
        for (k, v) in &new {
            put_option(&mut ui.options, k, v);
        }
    }
}

/// Keep one option for the app with this id, with or without a window of it
/// open (`Win::save_option` where the program is at hand). True if it's now
/// in force: false if it couldn't be kept (said why), or the user's own
/// script says otherwise.
pub fn save_user_option(id: &str, app_name: &str, name: &str, value: VValue) -> bool {
    let Some(folder) = user_apps_folder() else { return false };
    if !write_options_file(&folder, id, app_name, &[(String::from(name), value.clone())]) {
        return false;
    }
    let now = user_options(id).remove(name).unwrap_or(VValue::None);
    let open: Vec<Win> = PROGRAMS.lock().iter().filter(|i| i.win.win.app.id == id).map(|i| i.win.clone()).collect();
    for w in open {
        put_option(&mut w.win.ui.lock().options, name, &now);
        w.redraw();
    }
    now == value
}
