//! The players' scripts: `.rhai` files (the Rhai language) in
//! `RhaiHook\scripts`. Each may define `start()`, `tick()` and `stop()`;
//! `tick()` runs every frame inside a game script (`crate::tick`), `start()`
//! before the first tick and `stop()` when it is switched off. What a script
//! keeps from one call to the next, it keeps in `this`, a map of its own.
//!
//! A rewritten file is read again within a second (the old version stopped
//! first). A script with an error (syntax, at run time, too many operations)
//! is stopped and its error kept until its file changes.
//! `disabled-scripts.txt` (one name per line) lists the ones switched off.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use crate::api;

static SCRIPTS: Mutex<Vec<Script>> = Mutex::new(Vec::new());
static OFF_FILE: OnceLock<PathBuf> = OnceLock::new();
const WATCH_EVERY: Duration = Duration::from_secs(1);

struct Script {
    /// Its file name (`speedometer.rhai`).
    name: String,
    /// When its file was written, as of the last read.
    modified: Option<SystemTime>,
    ast: Option<rhai::AST>,
    /// Wanted (not in `disabled-scripts.txt`).
    wanted: bool,
    /// `start()` called, `stop()` not yet.
    running: bool,
    error: Option<String>,
    /// A new version read, put in place at the next tick.
    next: Option<Result<rhai::AST, String>>,
    /// Its file is gone: stopped and removed at the next tick.
    gone: bool,
    this: rhai::Dynamic,
}

/// Starts watching the scripts folder.
pub fn install(scripts: PathBuf, data: PathBuf, off_file: PathBuf) {
    let _ = std::fs::create_dir_all(&scripts);
    api::set_dirs(&scripts, &data);
    let _ = OFF_FILE.set(off_file);
    crate::log!("scripts: {}", scripts.display());
    let _ = std::thread::Builder::new().name("rhaihook-scripts".into()).spawn(move || {
        let off = load_off();
        loop {
            if std::panic::catch_unwind(|| look(&scripts, &off)).is_err() {
                crate::log!("scripts: panic while reading the folder (caught)");
            }
            std::thread::sleep(WATCH_EVERY);
        }
    });
}

fn load_off() -> Vec<String> {
    OFF_FILE
        .get()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .map(|t| t.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_owned).collect())
        .unwrap_or_default()
}

/// One look at the folder.
fn look(dir: &Path, off: &[String]) {
    let mut files: Vec<(String, Option<SystemTime>)> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("rhai")))
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .map(|e| (e.file_name().to_string_lossy().into_owned(), e.metadata().and_then(|m| m.modified()).ok()))
                .collect()
        })
        .unwrap_or_default();
    files.sort_by_key(|f| f.0.to_lowercase());
    // What to read, outside the lock (compiling takes time).
    let changed: Vec<(String, Option<SystemTime>)> = {
        let scripts = SCRIPTS.lock().unwrap_or_else(|e| e.into_inner());
        files
            .iter()
            .filter(|(name, at)| !scripts.iter().any(|s| !s.gone && s.name == *name && s.modified == *at && at.is_some()))
            .cloned()
            .collect()
    };
    let read: Vec<_> = changed
        .into_iter()
        .map(|(name, at)| {
            let r = compile(&dir.join(&name));
            (name, at, r)
        })
        .collect();
    let mut scripts = SCRIPTS.lock().unwrap_or_else(|e| e.into_inner());
    for s in scripts.iter_mut() {
        if !s.gone && !files.iter().any(|(name, _)| *name == s.name) {
            s.gone = true;
            crate::log!("[{}] file removed", s.name);
        }
    }
    for (name, at, result) in read {
        if let Err(e) = &result {
            crate::log!("[{name}] not loaded: {e}");
        }
        match scripts.iter_mut().find(|s| s.name == name && !s.gone) {
            Some(s) => {
                crate::log!("[{name}] reloaded");
                s.modified = at;
                s.next = Some(result);
            }
            None => {
                let wanted = !off.iter().any(|o| o.eq_ignore_ascii_case(&name) || o.eq_ignore_ascii_case(name.trim_end_matches(".rhai")));
                crate::log!("[{name}] found{}", if wanted { "" } else { " (switched off by disabled-scripts.txt)" });
                scripts.push(Script {
                    name,
                    modified: at,
                    ast: None,
                    wanted,
                    running: false,
                    error: None,
                    next: Some(result),
                    gone: false,
                    this: rhai::Map::new().into(),
                });
            }
        }
    }
    scripts.sort_by_key(|s| s.name.to_lowercase());
}

/// The script at `path`, compiled (or its error).
fn compile(path: &Path) -> Result<rhai::AST, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("unreadable file: {e}"))?;
    let text = text.trim_start_matches('\u{feff}');
    api::engine().compile(text).map_err(|e| format!("syntax error: {e}"))
}

/// A tick of every script, inside a game script.
pub fn run() {
    api::new_tick();
    {
        let mut scripts = SCRIPTS.lock().unwrap_or_else(|e| e.into_inner());
        let engine = api::engine();
        for s in scripts.iter_mut() {
            api::set_current(&s.name);
            step(engine, s);
        }
        scripts.retain(|s| !s.gone);
        api::set_current("");
    }
    api::end_tick();
}

fn step(engine: &rhai::Engine, s: &mut Script) {
    // A new version, or the file gone: the old one stopped first.
    if s.next.is_some() || s.gone {
        if s.running {
            let _ = call(engine, s, "stop");
            s.running = false;
        }
        api::forget_text(&s.name);
        if let Some(next) = s.next.take() {
            match next {
                Ok(ast) => {
                    s.ast = Some(ast);
                    s.error = None;
                }
                Err(e) => {
                    s.ast = None;
                    s.error = Some(e);
                }
            }
            s.this = rhai::Map::new().into();
        }
    }
    if s.gone {
        return;
    }
    if !(s.wanted && s.error.is_none() && s.ast.is_some()) {
        if s.running {
            let _ = call(engine, s, "stop");
            s.running = false;
            api::forget_text(&s.name);
            crate::log!("[{}] stopped", s.name);
        }
        return;
    }
    if !s.running {
        s.this = rhai::Map::new().into();
        s.running = true;
        crate::log!("[{}] started", s.name);
        if let Err(e) = call(engine, s, "start") {
            fail(engine, s, "start", e);
            return;
        }
    }
    if let Err(e) = call(engine, s, "tick") {
        fail(engine, s, "tick", e);
    }
}

/// `s` stopped on an error in `what`, kept until its file changes.
fn fail(engine: &rhai::Engine, s: &mut Script, what: &str, error: String) {
    crate::log!("[{}] error in {what}(): {error}; script stopped", s.name);
    crate::overlay::notify(format!("{}: error in {what}(), see RhaiHook.log", s.name.trim_end_matches(".rhai")));
    s.error = Some(format!("{what}(): {error}"));
    if s.running {
        // A last chance to undo what it changed.
        let _ = call(engine, s, "stop");
        s.running = false;
    }
    api::forget_text(&s.name);
}

/// Calls `s`'s function `name` (no arguments) if it exists, with its
/// `this`.
fn call(engine: &rhai::Engine, s: &mut Script, name: &str) -> Result<(), String> {
    let Script { ast: Some(ast), this, .. } = s else { return Ok(()) };
    if !ast.iter_functions().any(|f| f.name == name && f.params.is_empty()) {
        return Ok(());
    }
    let mut scope = rhai::Scope::new();
    let options = rhai::CallFnOptions::new().eval_ast(false).rewind_scope(true).bind_this_ptr(this);
    api::calling(true);
    let result = engine.call_fn_with_options::<rhai::Dynamic>(options, &mut scope, ast, name, ());
    api::calling(false);
    result.map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script(text: &str) -> Script {
        Script {
            name: "test.rhai".into(),
            modified: None,
            ast: None,
            wanted: true,
            running: false,
            error: None,
            next: Some(api::engine().compile(text).map_err(|e| e.to_string())),
            gone: false,
            this: rhai::Map::new().into(),
        }
    }

    #[test]
    fn a_script_keeps_its_this_between_ticks() {
        let mut s = script("fn start() { this.n = 0; } fn tick() { this.n += 1; }");
        let e = api::engine();
        for _ in 0..3 {
            step(e, &mut s);
        }
        assert!(s.running);
        let n = s.this.clone().cast::<rhai::Map>().get("n").and_then(|v| v.as_int().ok());
        assert_eq!(n, Some(3));
    }

    #[test]
    fn a_script_in_error_is_stopped_and_its_error_kept() {
        let mut s = script("fn tick() { let x = 1 / 0; }");
        step(api::engine(), &mut s);
        assert!(!s.running);
        assert!(s.error.as_deref().is_some_and(|e| e.starts_with("tick()")), "{:?}", s.error);
        // An endless loop is stopped too.
        let mut s = script("fn tick() { loop { } }");
        step(api::engine(), &mut s);
        assert!(s.error.is_some());
    }

    #[test]
    fn a_new_version_stops_the_old_one_first() {
        let mut s = script("fn tick() { this.v = 1; } fn stop() { save_data(#{ stopped: true }); }");
        step(api::engine(), &mut s);
        s.next = Some(api::engine().compile("fn tick() { this.v = 2; }").map_err(|e| e.to_string()));
        step(api::engine(), &mut s);
        let v = s.this.clone().cast::<rhai::Map>().get("v").and_then(|v| v.as_int().ok());
        assert_eq!(v, Some(2));
    }

    #[test]
    fn the_example_scripts_compile_and_the_trainer_draws() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts");
        let mut n = 0;
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            if e.path().extension().is_some_and(|x| x == "rhai") {
                compile(&e.path()).unwrap_or_else(|err| panic!("{}: {err}", e.path().display()));
                n += 1;
            }
        }
        assert!(n >= 2);
        let mut s = script(&std::fs::read_to_string(dir.join("trainer.rhai")).unwrap());
        s.ast = s.next.take().unwrap().ok();
        call(api::engine(), &mut s, "start").unwrap();
        // Every menu that reads nothing from the game while drawn.
        for menu in ["main", "player", "vehicle", "teleport", "money"] {
            let stack: rhai::Array = vec!["main".into(), menu.into()];
            s.this.write_lock::<rhai::Map>().unwrap().insert("stack".into(), stack.into());
            call(api::engine(), &mut s, "draw_menu").unwrap_or_else(|e| panic!("{menu}: {e}"));
        }
        // An entry chosen below the screen scrolls the list.
        s.this.write_lock::<rhai::Map>().unwrap().insert("selected".into(), {
            let mut m = rhai::Map::new();
            m.insert("player".into(), rhai::Dynamic::from(8i64));
            m.into()
        });
        let stack: rhai::Array = vec!["main".into(), "player".into()];
        s.this.write_lock::<rhai::Map>().unwrap().insert("stack".into(), stack.into());
        call(api::engine(), &mut s, "draw_menu").unwrap();
    }

    /// The trainer against a fake game: every action, setting and option
    /// runs without error, and the natives get their slots the way larp's
    /// trainer laid them out.
    #[test]
    fn the_trainer_runs_every_entry_against_a_fake_game() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts");
        let mut s = script(&std::fs::read_to_string(dir.join("trainer.rhai")).unwrap());
        s.ast = s.next.take().unwrap().ok();
        let _gate = api::MOCK_GATE.lock().unwrap_or_else(|e| e.into_inner());
        *api::MOCK.lock().unwrap() = Some(Vec::new());
        let e = api::engine();
        call(e, &mut s, "start").unwrap();
        // Every option, then a tick (and drawing the World menu).
        {
            let mut this = s.this.write_lock::<rhai::Map>().unwrap();
            let opt = this.get_mut("opt").unwrap();
            let mut m = opt.write_lock::<rhai::Map>().unwrap();
            for v in m.values_mut() {
                *v = true.into();
            }
        }
        call(e, &mut s, "tick").unwrap();
        let ids = [
            "heal", "armour", "clear_wanted", "repair", "flip", "boost", "waypoint", "save_position", "go_back",
            "money_1000", "all_off",
        ];
        let src = format!(
            "fn trial() {{ {} this.adjust(\"hour\", 1); this.adjust(\"hour\", -1); this.adjust(\"weather\", 1);              this.teleport_step(); this.value(\"hour\"); this.stack = [\"main\", \"world\"]; this.draw_menu(); }}",
            ids.iter().map(|i| format!("this.do_action(\"{i}\");")).collect::<String>()
        );
        let extra = e.compile(&src).unwrap();
        s.ast = Some(s.ast.take().unwrap().merge(&extra));
        call(e, &mut s, "trial").unwrap();
        call(e, &mut s, "stop").unwrap();
        let calls = api::MOCK.lock().unwrap().take().unwrap();
        let find = |n: &str| calls.iter().find(|c| c.0 == n).unwrap_or_else(|| panic!("{n} never called")).1.clone();
        let f = |x: f32| u64::from(x.to_bits());
        // The fork: [e0, e1, x|y, z|0, 0, 0, 0, 0.0].
        assert_eq!(find("SET_ENTITY_COORDS_NO_OFFSET").len(), 8);
        assert_eq!(find("_RESTORE_PED_STAMINA"), vec![0x10, 0x20, f(100.0)]);
        assert_eq!(find("SET_PED_ARMOUR"), vec![0x10, 0x20, 100]);
        assert_eq!(find("SET_VEHICLE_ON_GROUND_PROPERLY"), vec![0x10, 0x20, 0, 0, 0]);
        assert_eq!(find("SET_VEHICLE_FORWARD_SPEED").len(), 4);
        assert_eq!(find("MODIFY_VEHICLE_TOP_SPEED"), vec![0x10, 0x20, f(100.0)]);
        assert_eq!(find("SET_TIME_SCALE"), vec![f(0.4)]);
        assert_eq!(find("PAUSE_CLOCK"), vec![1]);
        assert_eq!(find("ADD_TO_CLOCK_TIME"), vec![1, 0, 0]);
        let ground = find("GET_GROUND_Z_AND_NORMAL_FOR_3D_COORD");
        assert_eq!((ground.len(), ground[1] as u32), (4, 1000.0f32.to_bits()));
        assert!(ground[2] % 16 == 0 && ground[3] % 16 == 0);
        assert_eq!(find("GET_PLAYER_WANTED_LEVEL"), vec![0x10, 0x20]);
        // After stop(): everything undone.
        let last = |n: &str| calls.iter().rev().find(|c| c.0 == n).unwrap().1.clone();
        assert_eq!(last("SET_ENTITY_INVINCIBLE")[2], 0);
        assert_eq!(last("SET_ENTITY_VISIBLE"), vec![0x10, 0x20, 1]);
        assert_eq!(last("SET_TIME_SCALE"), vec![f(1.0)]);
        assert_eq!(last("PAUSE_CLOCK"), vec![0]);
        assert_eq!(last("MODIFY_VEHICLE_TOP_SPEED")[2], f(0.0));
    }

    /// The trainer's menu painted as PNG (`RHAIHOOK_PNG`: a folder):
    /// `cargo test trainer_preview -- --ignored`.
    #[test]
    #[ignore = "needs RHAIHOOK_PNG"]
    fn trainer_preview() {
        let Ok(out) = std::env::var("RHAIHOOK_PNG") else { return };
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts");
        let mut s = script(&std::fs::read_to_string(dir.join("trainer.rhai")).unwrap());
        s.ast = s.next.take().unwrap().ok();
        let _gate = api::MOCK_GATE.lock().unwrap_or_else(|e| e.into_inner());
        *api::MOCK.lock().unwrap() = Some(Vec::new());
        let e = api::engine();
        call(e, &mut s, "start").unwrap();
        for (menu, selected, on) in [("main", 1i64, &[][..]), ("player", 3, &["god_mode", "ammo", "no_police"][..])] {
            {
                let mut this = s.this.write_lock::<rhai::Map>().unwrap();
                let stack: rhai::Array = vec!["main".into(), menu.into()];
                this.insert("stack".into(), stack.into());
                let mut c = rhai::Map::new();
                c.insert(menu.into(), selected.into());
                this.insert("selected".into(), c.into());
                let opt = this.get_mut("opt").unwrap();
                let mut m = opt.write_lock::<rhai::Map>().unwrap();
                for k in on {
                    m.insert((*k).into(), true.into());
                }
            }
            let _ = api::take_frame();
            call(e, &mut s, "draw_menu").unwrap();
            let items = api::take_frame();
            crate::overlay::tests::render_png(&items, &[("Invincible: on".into(), 1.0)], &Path::new(&out).join(format!("trainer-{menu}.png")));
        }
        *api::MOCK.lock().unwrap() = None;
    }
}

