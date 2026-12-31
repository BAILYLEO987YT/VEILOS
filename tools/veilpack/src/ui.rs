//! `veilpack ui`: runs a window's scripts on this computer, with the
//! kernel's own interpreter, element runtime and renderer (src/vsh/vsh_lang.rs,
//! src/gui/ui_runtime.rs, src/gfx), and says what is wrong with them. What
//! the kernel would report as VEIL_UI_EVENT_ERROR shows here, with the line,
//! before anything is packaged. It can also draw the window into a PNG.
//!
//! The host below stands in for src/native/ui.rs's `AppHost`: the functions
//! a script may call and the names it may `set` are the same.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use crate::gfx::font::{Font, FontLibrary, GlyphCache};
use crate::gfx::render2d::{Cache, Canvas, Color32};
use crate::gui::ui_runtime::{self, DateTime, Eval, Shell};
use crate::vsh::vsh_lang::{CallArg, ElementDef, Handler, Host, Interp, Rgba, VValue};
use crate::{AppToml, Result};
use veil_abi::ability;

/// What VEILOS starts with (storage/FONTS, storage/THEMES).
const FONT_FILES: [&[u8]; 2] = [
    include_bytes!("../../../storage/FONTS/Poppins-Medium.ttf"),
    include_bytes!("../../../storage/FONTS/CascadiaMono.ttf"),
];
const THEMES: [(&str, &str, &str); 3] = [
    ("dark", "DARK", include_str!("../../../storage/THEMES/DARK.VSH")),
    ("light", "LIGHT", include_str!("../../../storage/THEMES/LIGHT.VSH")),
    ("high_contrast", "HIGH_CONTRAST", include_str!("../../../storage/THEMES/HIGH_CONTRAST.VSH")),
];

/// The kernel's limits (src/native/ui.rs).
const SCRIPT_MAX: usize = 1024 * 1024;

/// The colours a theme may set (src/vsh/vscript.rs `palette_slot`, and
/// `check_app_theme_key`'s own two); a test compares them with that file.
const THEME_COLORS: &[&str] = &[
    "background", "foreground", "text_primary", "foreground_dim", "text_secondary", "text_disabled",
    "surface_raised", "surface", "border", "accent", "accent_hover", "accent_press", "danger", "warning",
    "success", "titlebar", "titlebar_text", "selection", "cursor", "surface_sunken", "on_accent",
];

/// The palette's colours where a theme names none (`ColorPalette::veil`),
/// under the names `theme_object_from_palette` gives them.
const PALETTE: &[(&str, u32)] = &[
    ("background", 0x080816), ("foreground", 0xdcf0ff), ("foreground_dim", 0x8296b9), ("text_disabled", 0x46506e),
    ("accent", 0x5ad2dc), ("accent_hover", 0x78e6f0), ("accent_press", 0x3cafb9), ("on_accent", 0xffffff),
    ("danger", 0xdc325a), ("warning", 0xe1af32), ("success", 0x32d282), ("border", 0x32326e),
    ("surface_raised", 0x12122a), ("surface_sunken", 0x080816), ("titlebar", 0x0f0f32), ("titlebar_text", 0x8cdce6),
    ("selection", 0x1e5aa0),
];

fn color(v: u32) -> VValue {
    VValue::Color(Rgba { r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8, a: 255 })
}

fn check_theme_key(key: &str, v: &VValue) -> Result<()> {
    let int = |min: i64, max: i64| match v {
        VValue::Integer(i) if (min..=max).contains(i) => Ok(()),
        VValue::Integer(i) => Err(format!("APP_THEME[{key}] must be between {min} and {max}, got {i}")),
        other => Err(format!("APP_THEME[{key}] expects an int, got {}", other.type_name())),
    };
    if THEME_COLORS.contains(&key) {
        return match v {
            VValue::Color(_) => Ok(()),
            VValue::String(s) if s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit()) => Ok(()),
            other => Err(format!("THEME[{key}] expects a color, got {}", other.type_name())),
        };
    }
    match key {
        "border_radius" => int(0, 64),
        "font_size" => int(4, 128),
        "font_family" => match v {
            VValue::String(_) => Ok(()),
            other => Err(format!("APP_THEME[font_family] expects a string, got {}", other.type_name())),
        },
        "high_contrast" => Err("high_contrast is the system's setting, not an app's".into()),
        _ => Err(format!("'{key}' is not a theme key")),
    }
}

/// An element with handlers, as `add` made it.
struct Handlers {
    element: u32,
    kind: String,
    id: Option<String>,
    on: Vec<(String, Handler)>,
}

/// What the scripts did to the world outside them.
#[derive(Default)]
struct Did {
    emits: Vec<String>,
    prints: Vec<String>,
    actions: Vec<String>,
}

/// One window, as native/ui.rs keeps it.
struct Window<'a> {
    app: &'a App,
    interp: Interp,
    shell: Shell,
    system: BTreeMap<String, VValue>,
    app_theme: BTreeMap<String, VValue>,
    theme_dirty: bool,
    handlers: Vec<Handlers>,
    did: Did,
    warnings: BTreeSet<String>,
}

/// The app the scripts belong to.
struct App {
    /// Its folder, absolute.
    folder: PathBuf,
    name: String,
    /// The scripts, as named to the user and in full.
    scripts: Vec<(String, PathBuf)>,
    /// None without a veil.toml: nothing to hold the scripts to.
    abilities: Option<u64>,
}

struct AppHost<'w, 'a> {
    app: &'a App,
    shell: &'w mut Shell,
    app_theme: &'w mut BTreeMap<String, VValue>,
    theme_dirty: &'w mut bool,
    handlers: &'w mut Vec<Handlers>,
    did: &'w mut Did,
    warnings: &'w mut BTreeSet<String>,
}

fn one_string(args: &[CallArg], i: usize, what: &str) -> Result<String> {
    match args.get(i).map(|a| &a.value) {
        Some(VValue::String(s)) => Ok(s.clone()),
        Some(other) => Err(format!("{what}: expected a string, got {}", other.type_name())),
        None => Err(format!("{what}: missing")),
    }
}

fn show(v: &VValue) -> String {
    match v {
        VValue::String(s) => format!("{s:?}"),
        other => other.to_display(),
    }
}

/// `path` without `.` and `..` (nothing is looked up on the disk).
fn tidy(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

fn read_script(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path).map_err(|e| format!("can't read {}: {e}", path.display()))?;
    if bytes.len() > SCRIPT_MAX {
        return Err(format!("{} is bigger than {SCRIPT_MAX} bytes", path.display()));
    }
    String::from_utf8(bytes).map_err(|_| format!("{} isn't UTF-8 text", path.display()))
}

fn window_shape(app: &App, value: &VValue) -> Result<()> {
    let radius = |v: &VValue| match v {
        VValue::Integer(i) if (0..=64).contains(i) => Ok(()),
        VValue::Float(f) if (0.0..=64.0).contains(f) => Ok(()),
        VValue::Integer(_) | VValue::Float(_) => Err(format!("a radius is 0 to 64, not {}", v.to_display())),
        other => Err(format!("a radius is a number, not {}", other.type_name())),
    };
    let obj = match value {
        VValue::None => return Ok(()),
        VValue::String(s) if s == "rect" => return Ok(()),
        VValue::Object(o) => o,
        other => return Err(format!("WINDOW_SHAPE expects an object ({{radius}}, {{radii}} or {{mask}}), got {}", other.type_name())),
    };
    if obj.len() > 1 {
        return Err("WINDOW_SHAPE takes one of radius, radii or mask".into());
    }
    match obj.iter().next() {
        None => Ok(()),
        Some((k, v)) if k == "radius" => radius(v),
        Some((k, VValue::Array(l))) if k == "radii" && l.len() == 4 => l.iter().try_for_each(radius),
        Some((k, _)) if k == "radii" => Err("radii is a list of 4: [top left, top right, bottom right, bottom left]".into()),
        Some((k, VValue::String(p))) if k == "mask" => {
            let full = tidy(&app.folder.join(p));
            if full.is_file() { Ok(()) } else { Err(format!("can't read {}", full.display())) }
        }
        Some((k, v)) if k == "mask" => Err(format!("mask is a PNG file's name, not {}", v.type_name())),
        Some((k, _)) => Err(format!("WINDOW_SHAPE has no key {k} (radius, radii or mask)")),
    }
}

impl Host for AppHost<'_, '_> {
    fn set_system(&mut self, name: &str, value: &VValue) -> Result<()> {
        match name {
            "APP_THEME" => {
                let VValue::Object(obj) = value else {
                    return Err(format!("APP_THEME expects an object, got {}", value.type_name()));
                };
                for (k, v) in obj {
                    check_theme_key(k, v)?;
                }
                self.app_theme.extend(obj.clone());
                *self.theme_dirty = true;
                Ok(())
            }
            "WINDOW_SHAPE" => window_shape(self.app, value),
            "WINDOW_FRAME" => match value {
                VValue::String(s) if ["system", "none", "script"].contains(&s.as_str()) => Ok(()),
                other => Err(format!("WINDOW_FRAME is \"system\", \"none\" or \"script\", not {}", other.to_display())),
            },
            _ => Err(format!("an app's script can only set APP_THEME, WINDOW_SHAPE and WINDOW_FRAME, not {name}")),
        }
    }

    fn call(&mut self, name: &str, args: &[CallArg]) -> Option<Result<VValue>> {
        let mut run = || -> Result<VValue> {
            match name {
                "time" => ui_runtime::time_call(args, &now()),
                "print" => {
                    self.did.prints.push(args.iter().map(|a| a.value.to_display()).collect::<Vec<_>>().join(" "));
                    Ok(VValue::None)
                }
                "emit" => {
                    if args.is_empty() || args.len() > 2 {
                        return Err("emit(name, value) takes 1 or 2 arguments".into());
                    }
                    let ev = one_string(args, 0, "emit's name")?;
                    if ev.is_empty() || ev.len() > veil_abi::ui::NAME_MAX {
                        return Err(format!("emit's name must be 1 to {} bytes", veil_abi::ui::NAME_MAX));
                    }
                    let value = args.get(1).map(|a| &a.value);
                    if let Some(v @ (VValue::Object(_) | VValue::Array(_) | VValue::Color(_) | VValue::Ref(_))) = value {
                        self.warnings.insert(format!(
                            "emit(\"{ev}\", ...) sends a {}: the program gets it as text ({}). Send an int, float, bool or string",
                            v.type_name(),
                            v.to_display()
                        ));
                    }
                    self.did.emits.push(match value {
                        Some(v) => format!("emit(\"{ev}\", {}): {}", show(v), v.type_name()),
                        None => format!("emit(\"{ev}\")"),
                    });
                    Ok(VValue::None)
                }
                "window_close" | "window_minimize" | "window_maximize" => {
                    if !args.is_empty() {
                        return Err(format!("{name}() takes no arguments"));
                    }
                    self.did.actions.push(format!("{name}()"));
                    Ok(VValue::None)
                }
                "destroy" => match args {
                    [CallArg { value: VValue::Ref(id), .. }] => self.shell.destroy(*id).map(|()| VValue::None),
                    [a] => Err(format!("destroy(element): expected an element_ref, got {}", a.value.type_name())),
                    _ => Err("destroy() takes exactly 1 argument".into()),
                },
                _ => {
                    // notify
                    if args.len() != 2 {
                        return Err("notify(title, text) takes 2 arguments".into());
                    }
                    let (title, text) = (one_string(args, 0, "notify's title")?, one_string(args, 1, "notify's text")?);
                    if self.app.abilities.is_some_and(|a| a & ability::UI_NOTIFY == 0) {
                        return Err("notify needs the ui.notify ability".into());
                    }
                    self.did.actions.push(format!("notify({title:?}, {text:?})"));
                    Ok(VValue::None)
                }
            }
        };
        match name {
            "time" | "print" | "emit" | "window_close" | "window_minimize" | "window_maximize" | "destroy" | "notify" => Some(run()),
            _ => None,
        }
    }

    fn add_element(&mut self, kind: &str, def: &ElementDef, named: &[CallArg], snapshot: &[(String, Result<VValue>)]) -> Result<VValue> {
        let element = self.shell.add(kind, def, named, snapshot)?;
        let id = named.iter().find(|a| a.name.as_deref() == Some("id")).map(|a| a.value.to_display());
        let on: Vec<(String, Handler)> = snapshot
            .iter()
            .filter_map(|(k, v)| match v {
                Ok(VValue::Handler(h)) => Some((k.clone(), h.clone())),
                _ => None,
            })
            .collect();
        if id.is_none() && (kind == "canvas" || kind == "field") {
            self.warnings.insert(format!("a {kind} was added without an `id`: the program can't draw into it or hear from it (add element.{kind}(Def, parent: p, id: \"name\"))"));
        }
        self.handlers.push(Handlers { element, kind: kind.into(), id, on });
        Ok(VValue::Ref(element))
    }

    fn snapshot_key(&self, key: &str) -> bool {
        ui_runtime::is_snapshot_key(key)
    }

    fn element_prop(&mut self, id: u32, key: &str) -> Result<VValue> {
        self.shell.prop(id, key)
    }

    fn is_element_kind(&self, kind: &str) -> bool {
        ui_runtime::APP_KINDS.contains(&kind)
    }

    fn read_file(&mut self, path: &str) -> Result<String> {
        if let Some(name) = path.to_ascii_lowercase().strip_prefix("/themes/") {
            let theme = THEMES.iter().find(|(file, _, _)| format!("{file}.vsh") == name);
            return theme.map(|t| t.2.to_string()).ok_or(format!("can't read {path} (VEILOS has /THEMES/DARK.VSH, LIGHT.VSH and HIGH_CONTRAST.VSH)"));
        }
        let full = tidy(&self.app.folder.join(path.trim_start_matches("./")));
        if path.starts_with('/') || !full.starts_with(&self.app.folder) {
            return Err(format!("{path} is outside the app's folder (an app's script imports from its folder or /THEMES)"));
        }
        read_script(&full)
    }
}

/// The time shown in previews: fixed, so that a preview is the same each time.
fn now() -> DateTime {
    DateTime { year: 2027, month: 1, day: 1, hour: 9, minute: 41, second: 0 }
}

/// Collects a theme file's `var`.
struct ThemeHost;
impl Host for ThemeHost {
    fn set_system(&mut self, _: &str, _: &VValue) -> Result<()> {
        Ok(())
    }
    fn call(&mut self, _: &str, _: &[CallArg]) -> Option<Result<VValue>> {
        None
    }
}

/// THEME as an app window has it (native/ui.rs `system_theme`).
fn system_theme(name: &str) -> Result<BTreeMap<String, VValue>> {
    let (_, var, text) = THEMES.iter().find(|t| t.0 == name).ok_or(format!("--theme is dark, light or high_contrast, not {name}"))?;
    let mut theme: BTreeMap<String, VValue> = PALETTE.iter().map(|(k, c)| (k.to_string(), color(*c))).collect();
    theme.insert("border_radius".into(), VValue::Integer(4));
    theme.insert("font_family".into(), VValue::String("default".into()));
    theme.insert("font_size".into(), VValue::Integer(14));
    let mut interp = Interp::new();
    let errors = interp.load(var, text, &mut ThemeHost);
    if let Some(e) = errors.first() {
        return Err(format!("the {name} theme: {e}"));
    }
    if let Some(VValue::Object(o)) = interp.get_global(var) {
        theme.extend(o.clone());
    }
    Ok(theme)
}

impl<'a> Window<'a> {
    /// Load the scripts and fire `start` (native/ui.rs `load_scripts`), then
    /// evaluate and lay out. Gives back what went wrong.
    fn open(app: &'a App, system: &BTreeMap<String, VValue>, set: &[(String, VValue)], size: (i32, i32), fonts: &FontLibrary) -> (Window<'a>, Vec<String>) {
        let mut w = Window {
            app,
            interp: Interp::new(),
            shell: Shell::for_window(),
            system: system.clone(),
            app_theme: BTreeMap::new(),
            theme_dirty: false,
            handlers: Vec::new(),
            did: Did::default(),
            warnings: BTreeSet::new(),
        };
        let mut errors = Vec::new();
        w.interp.set_global("WINDOW_TITLE", VValue::String(app.name.clone()));
        w.interp.set_global("WINDOW_MAXIMIZED", VValue::Boolean(false));
        w.apply_theme();
        for (name, path) in &app.scripts {
            match read_script(path) {
                Ok(text) => {
                    let (interp, mut host) = w.split();
                    errors.extend(interp.load(name, &text, &mut host).into_iter().map(|e| with_source(name, &text, &e)));
                }
                Err(e) => errors.push(e),
            }
        }
        for (k, v) in set {
            match w.interp.get_global(k) {
                None => errors.push(format!("--set {k}: the scripts have no variable of that name")),
                Some(old) if kind_of(old) != kind_of(v) && !(kind_of(old) == "float" && kind_of(v) == "int") => {
                    errors.push(format!("--set {k}: the variable is {}, not {}", kind_of(old), kind_of(v)))
                }
                _ => {}
            }
            w.interp.set_global(k, v.clone());
        }
        w.apply_theme();
        let (interp, mut host) = w.split();
        let failed = interp.trigger("start", None, &BTreeMap::new(), &mut host);
        errors.extend(failed.into_iter().map(|e| w.locate(&e)));
        w.settle(size, fonts, &mut errors);
        if w.shell.is_empty() && errors.is_empty() {
            errors.push("the window's scripts added no elements (does one have `on_event start`?)".into());
        }
        (w, errors)
    }

    fn split(&mut self) -> (&mut Interp, AppHost<'_, 'a>) {
        let host = AppHost {
            app: self.app,
            shell: &mut self.shell,
            app_theme: &mut self.app_theme,
            theme_dirty: &mut self.theme_dirty,
            handlers: &mut self.handlers,
            did: &mut self.did,
            warnings: &mut self.warnings,
        };
        (&mut self.interp, host)
    }

    fn apply_theme(&mut self) {
        let mut theme = self.system.clone();
        theme.extend(self.app_theme.clone());
        self.interp.set_global("THEME", VValue::Object(theme));
        self.theme_dirty = false;
    }

    /// A run-time error with the line it names, where only one script could
    /// have it.
    fn locate(&self, error: &str) -> String {
        match &self.app.scripts[..] {
            [(name, path)] => with_source(name, &read_script(path).unwrap_or_default(), error),
            _ => error.to_string(),
        }
    }

    /// Live properties and layout until nothing changes (a few frames).
    fn settle(&mut self, size: (i32, i32), fonts: &FontLibrary, errors: &mut Vec<String>) {
        for _ in 0..4 {
            if self.theme_dirty {
                self.apply_theme();
            }
            let scopes = self.shell.scopes();
            self.shell.refresh(&mut Eval::new(&mut self.interp, scopes, now()), 0);
            self.shell.layout((0, 0, size.0, size.1), Some(fonts));
        }
        let new = self.shell.take_errors();
        errors.extend(new.into_iter().map(|e| self.locate(&e)));
    }

    fn run(&mut self, element: u32, handler: &Handler) -> Result<()> {
        let (interp, mut host) = self.split();
        interp.run_handler(handler, vec![VValue::Ref(element)], &mut host).map_err(|e| self.locate(&e))
    }
}

fn kind_of(v: &VValue) -> &'static str {
    v.type_name()
}

/// What someone who knows other languages writes, and VSH doesn't have.
fn vsh_hint(line: &str) -> Option<&'static str> {
    let word = |w: &str| line.split(|c: char| !c.is_alphanumeric() && c != '_').any(|t| t == w);
    if word("while") || word("range") {
        return Some("VSH has no `while` and no `range`: loop with `for x in list { }`; anything longer belongs in the program");
    }
    if ["+=", "-=", "*=", "++", "--"].iter().any(|op| line.contains(op)) {
        return Some("VSH has no += or ++: write `x = x + 1;`");
    }
    if word("let") || word("const") || word("def") || word("fn") {
        return Some("variables are `var name: int = 0;`, functions `function name(a, b) { }`");
    }
    if line.contains("=>") || line.contains("&&") || line.contains("||") {
        return Some("VSH writes `and`, `or`, `not`; a handler is a block: `on_click: { emit(\"name\"); }`");
    }
    None
}

/// The first line of `text` with the thing in quotes the error names.
fn named_line(text: &str, error: &str) -> Option<usize> {
    let quoted: Vec<&str> = error.split('\'').skip(1).step_by(2).collect();
    let has = |line: &str, w: &str| line.split("//").next().unwrap_or("").split(|c: char| !c.is_alphanumeric() && c != '_').any(|t| t == w);
    // The last thing named is the most particular ("'text': undefined variable 'statu'").
    quoted.iter().rev().filter(|w| !w.is_empty()).find_map(|w| text.lines().position(|l| has(l, w)).map(|i| i + 1))
}

/// `script: error`, with the line the error names below it.
fn with_source(script: &str, text: &str, error: &str) -> String {
    let line = error.find("line ").and_then(|at| {
        let digits: String = error[at + 5..].chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<usize>().ok()
    });
    match line.or_else(|| named_line(text, error)).and_then(|n| Some((n, text.lines().nth(n.checked_sub(1)?)?))) {
        Some((n, src)) => {
            let hint = if error.contains("PARSE") || error.contains("LEX") { vsh_hint(src) } else { None };
            let hint = hint.map_or(String::new(), |h| format!("\n    hint: {h}"));
            format!("{script}: {error}\n    {n:>4} | {}{hint}", src.trim_end())
        }
        None => format!("{script}: {error}"),
    }
}

/// The fonts VEILOS has, its default one chosen as the kernel chooses it.
fn fonts() -> Result<FontLibrary> {
    let mut lib = FontLibrary::new();
    for bytes in FONT_FILES {
        lib.add(Font::parse(bytes.to_vec()).map_err(|e| e.describe().to_string())?);
    }
    lib.set_default_family("Poppins Medium");
    if lib.pick("Poppins Medium", 400, false).is_none() {
        return Err("no default font".into());
    }
    let family = lib.faces()[0].family.clone();
    lib.set_default_family(&family);
    Ok(lib)
}

/// What a check found. `errors` stop a build; `clicks` are what went wrong
/// in handlers run with the variables' first values.
pub struct Report {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub clicks: Vec<String>,
}

/// Every handler, each in a fresh window (one may destroy another's element).
fn try_handlers(app: &App, system: &BTreeMap<String, VValue>, set: &[(String, VValue)], size: (i32, i32), fonts: &FontLibrary) -> (Vec<String>, Vec<String>) {
    let (mut lines, mut errors) = (Vec::new(), Vec::new());
    let count = Window::open(app, system, set, size, fonts).0.handlers.len();
    let mut seen = BTreeSet::new();
    for i in 0..count {
        for j in 0.. {
            let (mut w, _) = Window::open(app, system, set, size, fonts);
            let Some((element, who, event, handler)) = w.handlers.get(i).and_then(|h| {
                let (event, handler) = h.on.get(j)?;
                let who = h.id.as_ref().map_or(format!("a {}", h.kind), |id| format!("{} \"{id}\"", h.kind));
                Some((h.element, who, event.clone(), handler.clone()))
            }) else {
                break;
            };
            w.did = Did::default();
            let mut failed = Vec::new();
            if let Err(e) = w.run(element, &handler) {
                failed.push(e);
            }
            w.settle(size, fonts, &mut failed);
            for e in failed {
                if seen.insert(e.clone()) {
                    errors.push(format!("{who}, {event}: {e}"));
                }
            }
            let did: Vec<String> = w.did.emits.iter().chain(&w.did.actions).cloned().collect();
            if !did.is_empty() {
                lines.push(format!("{who}, {event}: {}", did.join(", ")));
            }
        }
    }
    (lines, errors)
}

/// For `veilpack build`: is anything wrong with the scripts of the app in
/// `folder`?
pub(crate) fn check_app(folder: &Path, app: &AppToml) -> Result<Report> {
    let app = app_of(folder, app);
    let (fonts, system) = (fonts()?, system_theme("dark")?);
    let size = (480, 360);
    let (w, errors) = Window::open(&app, &system, &[], size, &fonts);
    let warnings = w.warnings.into_iter().collect();
    let clicks = if errors.is_empty() { try_handlers(&app, &system, &[], size, &fonts).1 } else { Vec::new() };
    Ok(Report { errors, warnings, clicks })
}

fn app_of(folder: &Path, app: &AppToml) -> App {
    let full = absolute(folder);
    App {
        name: app.name.clone(),
        scripts: app.ui.iter().map(|u| (u.clone(), tidy(&full.join(u)))).collect(),
        abilities: Some(app.abilities | app.security_grants | app.performance_grants),
        folder: full,
    }
}

fn absolute(p: &Path) -> PathBuf {
    tidy(&std::env::current_dir().unwrap_or_default().join(p))
}

fn parse_value(text: &str) -> VValue {
    if let Ok(i) = text.parse::<i64>() {
        return VValue::Integer(i);
    }
    match text {
        "true" => return VValue::Boolean(true),
        "false" => return VValue::Boolean(false),
        _ => {}
    }
    match text.parse::<f64>() {
        Ok(f) if f.is_finite() => VValue::Float(f),
        _ => VValue::String(text.replace("\\n", "\n")),
    }
}

const USAGE: &str = "\
usage: veilpack ui [FOLDER | FILE.vsh...] [options]
  FOLDER             an app's folder (its veil.toml names the scripts); default: this one
  --png OUT.png      draw the window into a picture
  --size WxH         its content's size (default 480x360)
  --theme NAME       dark (default), light or high_contrast
  --set NAME=VALUE   give a variable a value, as the program would (more than one allowed)
  --click ID         click the element with this `id` before the picture (in order)";

/// `veilpack ui ...`.
pub fn command(args: &[String]) -> Result<()> {
    let (mut paths, mut png, mut size, mut theme) = (Vec::new(), None, (480, 360), "dark".to_string());
    let (mut set, mut clicks) = (Vec::new(), Vec::new());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{a} needs a value\n{USAGE}"));
        match a.as_str() {
            "--png" => png = Some(value()?),
            "--theme" => theme = value()?,
            "--click" => clicks.push(value()?),
            "--size" => {
                let v = value()?;
                size = v
                    .split_once('x')
                    .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
                    .filter(|(w, h)| (1..=4096).contains(w) && (1..=4096).contains(h))
                    .ok_or(format!("--size is WIDTHxHEIGHT in pixels, 1 to 4096 each, like 480x360, not {v}"))?;
            }
            "--set" => {
                let v = value()?;
                let (k, x) = v.split_once('=').ok_or(format!("--set is NAME=VALUE, not {v}"))?;
                set.push((k.to_string(), parse_value(x)));
            }
            _ if a.starts_with('-') => return Err(format!("unknown option {a}\n{USAGE}")),
            _ => paths.push(a.clone()),
        }
    }
    let app = if paths.iter().any(|p| p.to_ascii_lowercase().ends_with(".vsh")) {
        let folder = absolute(Path::new(&paths[0])).parent().map(Path::to_path_buf).unwrap_or_default();
        App {
            name: "Preview".into(),
            scripts: paths.iter().map(|p| (p.clone(), absolute(Path::new(p)))).collect(),
            abilities: None,
            folder,
        }
    } else {
        let ([] | [_]) = paths[..] else { return Err(USAGE.into()) };
        let folder = PathBuf::from(paths.first().map_or(".", String::as_str));
        let toml = AppToml::read(&folder)?;
        if toml.ui.is_empty() {
            return Err(format!("{}: `ui` names no scripts, so the app has no window", folder.join("veil.toml").display()));
        }
        app_of(&folder, &toml)
    };
    let fonts = fonts()?;
    let system = system_theme(&theme)?;
    let (mut w, mut errors) = Window::open(&app, &system, &set, size, &fonts);

    if errors.is_empty() {
        let vars: Vec<String> = declared(&app)
            .into_iter()
            .filter_map(|n| match w.interp.get_global(&n)? {
                VValue::ElementDef(_) | VValue::Ref(_) | VValue::Handler(_) | VValue::Object(_) | VValue::Array(_) | VValue::Color(_) => None,
                v => Some(format!("{n}: {} = {}", v.type_name(), show(v))),
            })
            .collect();
        if !vars.is_empty() {
            println!("Variables the program can set:\n  {}", vars.join("\n  "));
        }
        let (lines, failed) = try_handlers(&app, &system, &set, size, &fonts);
        if !lines.is_empty() {
            println!("What clicks and other handlers do:\n  {}", lines.join("\n  "));
        }
        errors.extend(failed);
    }
    for id in &clicks {
        let found = w.handlers.iter().find(|h| h.id.as_deref() == Some(id));
        let handler = found.and_then(|h| h.on.iter().find(|(e, _)| e == "on_click").map(|(_, hd)| (h.element, hd.clone())));
        match handler {
            Some((element, hd)) => {
                if let Err(e) = w.run(element, &hd) {
                    errors.push(e);
                }
                w.settle(size, &fonts, &mut errors);
            }
            None => {
                let ids: Vec<&str> = w.handlers.iter().filter(|h| h.on.iter().any(|(e, _)| e == "on_click")).filter_map(|h| h.id.as_deref()).collect();
                errors.push(format!("--click {id}: no element with that id takes a click (those that do: {})", ids.join(", ")));
            }
        }
    }
    for p in &w.did.prints {
        println!("print: {p}");
    }
    for warning in w.warnings.iter().cloned().chain(outside(&w, size)) {
        eprintln!("warning: {warning}");
    }
    if let Some(out) = png {
        std::fs::write(&out, picture(&mut w, size, &fonts)).map_err(|e| format!("{out}: {e}"))?;
        println!("{out}: the window's content, {}x{}", size.0, size.1);
    }
    let mut seen = BTreeSet::new();
    errors.retain(|e| seen.insert(e.clone()));
    if errors.is_empty() {
        println!("The scripts have no errors.");
        Ok(())
    } else {
        Err(format!("{} problem(s) in the scripts:\n{}", errors.len(), errors.join("\n")))
    }
}

/// The names the app's own scripts declare with `var` at the top level.
fn declared(app: &App) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (_, path) in &app.scripts {
        for line in read_script(path).unwrap_or_default().lines() {
            let Some(rest) = line.strip_prefix("var ") else { continue };
            let name: String = rest.trim_start().chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            if !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

/// Elements that show but are wholly outside the window.
fn outside(w: &Window, size: (i32, i32)) -> Vec<String> {
    let int = |id, key| match w.shell.prop(id, key) {
        Ok(VValue::Integer(n)) => n as i32,
        _ => 0,
    };
    let scrolled = |id| {
        let mut up = w.shell.elem(id).and_then(|e| e.parent);
        while let Some(e) = up.and_then(|p| w.shell.elem(p)) {
            if e.snap.scroll {
                return true;
            }
            up = e.parent;
        }
        false
    };
    let mut found = Vec::new();
    for id in w.shell.desktop_order().iter().chain(w.shell.overlay_order()) {
        let (x, y, wide, high) = (int(*id, "x"), int(*id, "y"), int(*id, "width"), int(*id, "height"));
        if wide > 0 && high > 0 && (x >= size.0 || y >= size.1 || x + wide <= 0 || y + high <= 0) && !scrolled(*id) {
            let what = w.handlers.iter().find(|h| h.element == *id).map_or(String::from("an element"), |h| match &h.id {
                Some(name) => format!("{} \"{name}\"", h.kind),
                None => format!("a {}", h.kind),
            });
            found.push(format!(
                "{what} is outside the {}x{} window, at x {x}, y {y}: check `position` and `anchor`, and that its parent's flow has an `axis` (or try --size)",
                size.0, size.1
            ));
        }
    }
    found
}

/// The window's content as a PNG.
fn picture(w: &mut Window, size: (i32, i32), fonts: &FontLibrary) -> Vec<u8> {
    let theme_color = |k: &str, or: Color32| match w.interp.get_global("THEME") {
        Some(VValue::Object(o)) => match o.get(k) {
            Some(VValue::Color(c)) => Color32::rgb(c.r, c.g, c.b),
            _ => or,
        },
        _ => or,
    };
    let (back, front) = (theme_color("background", Color32::rgb(8, 8, 22)), theme_color("foreground", Color32::WHITE));
    w.shell.focus_ring = (front, back);
    let fill = (back.r as u32) << 16 | (back.g as u32) << 8 | back.b as u32;
    let mut px = vec![fill; size.0 as usize * size.1 as usize];
    if let Some(mut c) = Canvas::new_opaque(&mut px, size.0, size.1) {
        w.shell.paint_window(0, false, &mut c, &mut Cache::new(), Some(fonts), &mut GlyphCache::new(), 1);
    }
    for p in &mut px {
        *p &= 0x00FF_FFFF;
    }
    crate::gfx::png_write::encode_rgb(&px, size.0 as usize, size.1 as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local!(static N: std::cell::RefCell<u32> = const { std::cell::RefCell::new(0) });

    fn check(script: &str) -> Report {
        let n = N.with(|n| n.replace_with(|n| *n + 1));
        let dir = std::env::temp_dir().join(format!("veilpack-ui-{}-{:?}-{n}", std::process::id(), std::thread::current().id()).replace(['(', ')'], ""));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ui.vsh"), script).unwrap();
        let app = AppToml { name: "T".into(), ui: vec!["ui.vsh".into()], ..Default::default() };
        let r = check_app(&dir, &app).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        r
    }

    #[test]
    fn the_theme_keys_are_the_kernels() {
        let src = include_str!("../../../src/vsh/vscript.rs");
        let body = src.split("fn palette_slot").nth(1).unwrap().split("_ => None").next().unwrap();
        let mut keys: BTreeSet<&str> = body.split('"').skip(1).step_by(2).collect();
        let check = src.split("pub fn check_app_theme_key").nth(1).unwrap().split("return theme_color").next().unwrap();
        keys.extend(check.split('"').skip(1).step_by(2));
        assert_eq!(keys, THEME_COLORS.iter().copied().collect());
    }

    #[test]
    fn a_theme_has_every_key_an_app_may_use() {
        for (name, _, _) in THEMES {
            let t = system_theme(name).unwrap();
            for (k, _) in PALETTE {
                assert!(t.contains_key(*k), "{name}: {k}");
            }
        }
    }

    #[test]
    fn a_good_script_passes() {
        let r = check("var B: element.button = { label: \"x\", size: (50, 20), on_click: { emit(\"go\", 1); } };\non_event start { add element.button(B, id: \"b\"); }");
        assert!(r.errors.is_empty() && r.clicks.is_empty() && r.warnings.is_empty(), "{:?} {:?}", r.errors, r.clicks);
    }

    #[test]
    fn errors_name_the_line_and_show_it() {
        let r = check("var a: int = 1;\nvar b = while;\n");
        assert!(r.errors[0].contains("line 2") && r.errors[0].contains("2 | var b = while;"), "{:?}", r.errors);
        // A property the runtime doesn't know, an unknown name in a live one.
        let r = check("var L: element.label = { text: \"{nope}\", colour: #ffffff };\non_event start { add element.label(L); }");
        assert!(r.errors.iter().any(|e| e.contains("1 | var L")), "{:?}", r.errors);
        let r = check("function f() {\n    while (true) { }\n}");
        assert!(r.errors[0].contains("hint: VSH has no `while`"), "{:?}", r.errors);
    }

    #[test]
    fn a_handler_that_fails_is_found_without_a_click() {
        let r = check("var B: element.button = { label: \"x\", size: (50, 20), on_click: { missing(1); } };\non_event start { add element.button(B, id: \"b\"); }");
        assert!(r.errors.is_empty());
        assert!(r.clicks[0].contains("button \"b\", on_click"), "{:?}", r.clicks);
    }

    #[test]
    fn an_empty_window_and_a_shell_only_setting_are_errors() {
        assert!(check("var a: int = 1;").errors[0].contains("added no elements"));
        assert!(check("set THEME = {};").errors[0].contains("can only set APP_THEME"));
    }

    /// Every ```vsh block in the documentation is a script that runs, clicks
    /// and all.
    #[test]
    fn the_documentation_runs() {
        let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/docs");
        let mut scripts = 0;
        for doc in ["ui.md", "games.md"] {
            let text = std::fs::read_to_string(docs.join(doc)).unwrap().replace("\r\n", "\n");
            for block in text.split("\n```vsh\n").skip(1) {
                let code = block.split("\n```").next().unwrap();
                let r = check(code);
                assert!(r.errors.is_empty() && r.clicks.is_empty(), "{doc}: {:?} {:?} in\n{code}", r.errors, r.clicks);
                scripts += 1;
            }
        }
        assert!(scripts > 8, "{scripts}");
    }

    /// A column whose `flow` gives no axis is still a column.
    #[test]
    fn a_column_stays_a_column() {
        let r = check(
            "var C: element.column = { flow: { gap: 4 } };
             var A: element.panel = { size: (10, 10) };
             var B: element.button = { size: (10, 10), on_click: { if self[x] != 0 or self[y] != 14 { beside(self); } } };
             on_event start {
                 var c: element_ref = add element.column(C, position: (0, 0));
                 add element.panel(A, parent: c);
                 add element.button(B, parent: c);
             }",
        );
        assert!(r.errors.is_empty() && r.clicks.is_empty(), "{:?} {:?}", r.errors, r.clicks);
    }

    #[test]
    fn an_element_outside_the_window_is_reported() {
        let find = |script: &str| {
            let file = std::env::temp_dir().join(format!("veilpack-outside-{}-{}.vsh", std::process::id(), script.len()));
            std::fs::write(&file, script).unwrap();
            let app = App { folder: std::env::temp_dir(), name: "T".into(), scripts: vec![("ui.vsh".into(), file.clone())], abilities: None };
            let (w, errors) = Window::open(&app, &system_theme("dark").unwrap(), &[], (480, 360), &fonts().unwrap());
            std::fs::remove_file(&file).unwrap();
            assert!(errors.is_empty(), "{errors:?}");
            outside(&w, (480, 360))
        };
        let label = |place: &str| format!("var L: element.label = {{ text: \"hello\" }};\non_event start {{ add element.label(L, {place}); }}");
        assert!(find(&label("position: (\"50%\", \"60%\"), anchor: \"center\""))[0].contains("a label is outside"));
        assert!(find(&label("position: (0, 0), anchor: \"center\"")).is_empty());
    }
}
