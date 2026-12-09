//! Les scripts des joueurs : des fichiers `.rhai` (le langage Rhai) dans
//! `RhaiHook\scripts`. Chacun peut définir `start()`, `tick()` et `stop()` ;
//! `tick()` tourne à chaque image dans un script du jeu (`crate::tick`),
//! `start()` avant le premier tick et `stop()` quand il est coupé. Ce qu'un
//! script garde d'un appel à l'autre, il le garde dans `this`, une table à
//! lui.
//!
//! Un fichier réécrit est relu dans la seconde (l'ancienne version arrêtée
//! d'abord). Un script en erreur (de syntaxe, à l'exécution, trop
//! d'opérations) est arrêté et son erreur gardée jusqu'à ce que son fichier
//! change. `scripts-coupes.txt` (un nom par ligne) garde ceux qui sont coupés.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use crate::api;

static SCRIPTS: Mutex<Vec<Script>> = Mutex::new(Vec::new());
static OFF_FILE: OnceLock<PathBuf> = OnceLock::new();
const WATCH_EVERY: Duration = Duration::from_secs(1);

struct Script {
    /// Le nom de son fichier (`compteur-vitesse.rhai`).
    name: String,
    /// Quand son fichier a été écrit, à la dernière lecture.
    modified: Option<SystemTime>,
    ast: Option<rhai::AST>,
    /// Voulu (pas dans `scripts-coupes.txt`).
    wanted: bool,
    /// `start()` appelé, `stop()` pas encore.
    running: bool,
    error: Option<String>,
    /// Une nouvelle version lue, mise en place au prochain tick.
    next: Option<Result<rhai::AST, String>>,
    /// Son fichier a disparu : arrêté et retiré au prochain tick.
    gone: bool,
    this: rhai::Dynamic,
}

/// Lance la surveillance du dossier des scripts.
pub fn install(scripts: PathBuf, data: PathBuf, off_file: PathBuf) {
    let _ = std::fs::create_dir_all(&scripts);
    api::set_dirs(&scripts, &data);
    let _ = OFF_FILE.set(off_file);
    crate::log!("scripts : {}", scripts.display());
    let _ = std::thread::Builder::new().name("rhaihook-scripts".into()).spawn(move || {
        let off = load_off();
        loop {
            if std::panic::catch_unwind(|| look(&scripts, &off)).is_err() {
                crate::log!("scripts : panique pendant la lecture du dossier (rattrapée)");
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

/// Un regard sur le dossier.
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
    // Ce qu'il faut lire, hors du verrou (une compilation prend du temps).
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
            crate::log!("[{}] fichier retiré", s.name);
        }
    }
    for (name, at, result) in read {
        if let Err(e) = &result {
            crate::log!("[{name}] non lu : {e}");
        }
        match scripts.iter_mut().find(|s| s.name == name && !s.gone) {
            Some(s) => {
                crate::log!("[{name}] relu");
                s.modified = at;
                s.next = Some(result);
            }
            None => {
                let wanted = !off.iter().any(|o| o.eq_ignore_ascii_case(&name) || o.eq_ignore_ascii_case(name.trim_end_matches(".rhai")));
                crate::log!("[{name}] trouvé{}", if wanted { "" } else { " (coupé par scripts-coupes.txt)" });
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

/// Le script de `path`, compilé (son erreur en français sinon).
fn compile(path: &Path) -> Result<rhai::AST, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("fichier illisible : {e}"))?;
    let text = text.trim_start_matches('\u{feff}');
    api::engine().compile(text).map_err(|e| format!("erreur de syntaxe : {e}"))
}

/// Un tick de tous les scripts, dans un script du jeu.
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
    // Une nouvelle version, ou le fichier parti : l'ancienne arrêtée d'abord.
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
            crate::log!("[{}] arrêté", s.name);
        }
        return;
    }
    if !s.running {
        s.this = rhai::Map::new().into();
        s.running = true;
        crate::log!("[{}] démarré", s.name);
        if let Err(e) = call(engine, s, "start") {
            fail(engine, s, "start", e);
            return;
        }
    }
    if let Err(e) = call(engine, s, "tick") {
        fail(engine, s, "tick", e);
    }
}

/// `s` arrêté sur une erreur dans `what`, gardée jusqu'à ce que son fichier
/// change.
fn fail(engine: &rhai::Engine, s: &mut Script, what: &str, error: String) {
    crate::log!("[{}] erreur dans {what}() : {error} ; script arrêté", s.name);
    crate::overlay::notify(format!("{} : erreur dans {what}(), voir RhaiHook.log", s.name.trim_end_matches(".rhai")));
    s.error = Some(format!("{what}() : {error}"));
    if s.running {
        // Une dernière chance de rendre ce qu'il a changé.
        let _ = call(engine, s, "stop");
        s.running = false;
    }
    api::forget_text(&s.name);
}

/// Appelle la fonction `name` (sans argument) de `s` si elle existe, avec
/// son `this`.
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
            name: "essai.rhai".into(),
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
        // Une boucle sans fin est arrêtée elle aussi.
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
        // Chaque menu qui ne lit rien du jeu en se dessinant.
        for menu in ["racine", "joueur", "vehicule", "teleport", "argent"] {
            let pile: rhai::Array = vec!["racine".into(), menu.into()];
            s.this.write_lock::<rhai::Map>().unwrap().insert("pile".into(), pile.into());
            call(api::engine(), &mut s, "dessiner").unwrap_or_else(|e| panic!("{menu}: {e}"));
        }
        // Une entrée choisie plus bas que l'écran fait défiler.
        s.this.write_lock::<rhai::Map>().unwrap().insert("choix".into(), {
            let mut m = rhai::Map::new();
            m.insert("joueur".into(), rhai::Dynamic::from(8i64));
            m.into()
        });
        let pile: rhai::Array = vec!["racine".into(), "joueur".into()];
        s.this.write_lock::<rhai::Map>().unwrap().insert("pile".into(), pile.into());
        call(api::engine(), &mut s, "dessiner").unwrap();
    }

    /// Le trainer contre un faux jeu : chaque action, réglage et option
    /// tourne sans erreur, et les natives reçoivent leurs cases comme le
    /// trainer de larp les rangeait.
    #[test]
    fn the_trainer_runs_every_entry_against_a_fake_game() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts");
        let mut s = script(&std::fs::read_to_string(dir.join("trainer.rhai")).unwrap());
        s.ast = s.next.take().unwrap().ok();
        let _gate = api::MOCK_GATE.lock().unwrap_or_else(|e| e.into_inner());
        *api::MOCK.lock().unwrap() = Some(Vec::new());
        let e = api::engine();
        call(e, &mut s, "start").unwrap();
        // Toutes les options, puis un tick (et le dessin du menu Monde).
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
            "soigner", "armure", "recherche", "reparer", "redresser", "boost", "point", "garder", "revenir",
            "argent_1000", "tout_couper",
        ];
        let src = format!(
            "fn essai() {{ {} this.regler(\"heure\", 1); this.regler(\"heure\", -1); this.regler(\"meteo\", 1);              this.teleport_suite(); this.valeur(\"heure\"); this.pile = [\"racine\", \"monde\"]; this.dessiner(); }}",
            ids.iter().map(|i| format!("this.agir(\"{i}\");")).collect::<String>()
        );
        let extra = e.compile(&src).unwrap();
        s.ast = Some(s.ast.take().unwrap().merge(&extra));
        call(e, &mut s, "essai").unwrap();
        call(e, &mut s, "stop").unwrap();
        let calls = api::MOCK.lock().unwrap().take().unwrap();
        let find = |n: &str| calls.iter().find(|c| c.0 == n).unwrap_or_else(|| panic!("{n} jamais appelée")).1.clone();
        let f = |x: f32| u64::from(x.to_bits());
        // Le fork : [e0, e1, x|y, z|0, 0, 0, 0, 0.0].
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
        // Après stop() : tout défait.
        let last = |n: &str| calls.iter().rev().find(|c| c.0 == n).unwrap().1.clone();
        assert_eq!(last("SET_ENTITY_INVINCIBLE")[2], 0);
        assert_eq!(last("SET_ENTITY_VISIBLE"), vec![0x10, 0x20, 1]);
        assert_eq!(last("SET_TIME_SCALE"), vec![f(1.0)]);
        assert_eq!(last("PAUSE_CLOCK"), vec![0]);
        assert_eq!(last("MODIFY_VEHICLE_TOP_SPEED")[2], f(0.0));
    }

    /// Le menu du trainer peint en PNG (`RHAIHOOK_PNG` : un dossier) :
    /// `cargo test apercu -- --ignored`.
    #[test]
    #[ignore = "demande RHAIHOOK_PNG"]
    fn apercu_du_trainer() {
        let Ok(out) = std::env::var("RHAIHOOK_PNG") else { return };
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts");
        let mut s = script(&std::fs::read_to_string(dir.join("trainer.rhai")).unwrap());
        s.ast = s.next.take().unwrap().ok();
        let _gate = api::MOCK_GATE.lock().unwrap_or_else(|e| e.into_inner());
        *api::MOCK.lock().unwrap() = Some(Vec::new());
        let e = api::engine();
        call(e, &mut s, "start").unwrap();
        for (menu, choix, on) in [("racine", 1i64, &[][..]), ("joueur", 3, &["invincible", "munitions", "police"][..])] {
            {
                let mut this = s.this.write_lock::<rhai::Map>().unwrap();
                let pile: rhai::Array = vec!["racine".into(), menu.into()];
                this.insert("pile".into(), pile.into());
                let mut c = rhai::Map::new();
                c.insert(menu.into(), choix.into());
                this.insert("choix".into(), c.into());
                let opt = this.get_mut("opt").unwrap();
                let mut m = opt.write_lock::<rhai::Map>().unwrap();
                for k in on {
                    m.insert((*k).into(), true.into());
                }
            }
            let _ = api::take_frame();
            call(e, &mut s, "dessiner").unwrap();
            let items = api::take_frame();
            crate::overlay::tests::render_png(&items, &[("Invincible : activé".into(), 1.0)], &Path::new(&out).join(format!("trainer-{menu}.png")));
        }
        *api::MOCK.lock().unwrap() = None;
    }
}

