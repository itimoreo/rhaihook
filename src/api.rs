//! Ce que les scripts appellent : les natives du jeu par leur nom ou leur
//! hash (les arguments rangés en cases comme les handlers les lisent : une
//! entité et un vecteur en prennent deux), le joueur et son véhicule, les
//! touches, l'affichage (texte, rectangles, notifications), l'argent, les
//! données gardées, le journal. Le moteur est celui de Rhai, ses limites
//! posées pour qu'un script s'arrête en erreur plutôt que de bloquer le jeu.

use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use rhai::{Array, Dynamic, Engine, EvalAltResult, ImmutableString, Map};

use crate::natives::{self, CallError};
use crate::overlay::{self, Align, Item};

type RhaiResultOf<T> = Result<T, Box<EvalAltResult>>;

/// Le plus d'opérations d'un appel de fonction d'un script : quelques
/// millisecondes ; au-delà il est arrêté (une boucle sans fin).
const MAX_OPERATIONS: u64 = 500_000;
/// Le plus long texte rendu par une native.
const MAX_TEXT: usize = 1024;
/// Le plus d'éléments dessinés par image, tous scripts confondus.
const MAX_ITEMS: usize = 512;

/// Une entité du jeu : deux cases (son handle et ce qui va avec).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entity(pub [u64; 2]);

/// Un vecteur : x, y, z.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vec3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Vec3 {
    /// Ses deux cases : x et y dans la première, z dans la seconde (un
    /// vecteur de quatre flottants, comme les handlers le lisent).
    pub fn slots(self) -> [u64; 2] {
        let f = |v: f64| u64::from((v as f32).to_bits());
        [f(self.x) | (f(self.y) << 32), f(self.z)]
    }

    pub fn of_slots(s: [u64; 2]) -> Vec3 {
        let f = |v: u64| f64::from(f32::from_bits(v as u32));
        Vec3 { x: f(s[0]), y: f(s[0] >> 32), z: f(s[1]) }
    }
}

/// Ce que le résultat d'une native est lu comme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ret {
    Unit,
    Int,
    Hash,
    Float,
    Bool,
    Entity,
    Vec3,
    Text,
    /// Les quatre mots du résultat tels quels (pour découvrir une native).
    Raw,
}

/// Ce qu'une native reçoit en pointeur (`pointer(x)`) : une entité, ou un
/// nombre dans le premier mot. Les natives qui libèrent un handle prennent
/// sa place (`DELETE_PED`, `REMOVE_BLIP`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pointer(pub [u64; 2]);

/// Un tampon que la native remplit (`out()`) : 64 octets alignés sur 16
/// (une native peut y écrire un vecteur), relus par le script après
/// l'appel. Partagé : la copie que garde le script et celle passée à la
/// native sont le même tampon.
#[derive(Clone, Debug)]
pub struct Out(pub std::sync::Arc<OutBuf>);

#[repr(C, align(16))]
#[derive(Debug, Default)]
pub struct OutBuf(pub [std::sync::atomic::AtomicU64; 8]);

impl Out {
    pub fn new() -> Out {
        Out(std::sync::Arc::new(OutBuf::default()))
    }

    pub fn address(&self) -> u64 {
        self.0.0.as_ptr() as u64
    }

    pub fn bytes(&self) -> [u8; 64] {
        let mut b = [0u8; 64];
        for (i, w) in self.0.0.iter().enumerate() {
            b[i * 8..i * 8 + 8].copy_from_slice(&w.load(Ordering::Acquire).to_le_bytes());
        }
        b
    }

    fn u32_at(&self, index: i64) -> RhaiResultOf<u32> {
        let i = usize::try_from(index).ok().filter(|i| *i < 16).ok_or_else(|| format!("out : case {index} hors du tampon (0 à 15)"))?;
        let b = self.bytes();
        Ok(u32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]))
    }
}

/// Ce qui vit jusqu'au retour d'une native : les textes et les places
/// que ses arguments pointent.
#[derive(Default)]
pub struct Keep {
    pub texts: Vec<CString>,
    pub places: Vec<Box<[u64; 2]>>,
    pub outs: Vec<Out>,
}

/// Les fonctions qui appellent une native, et ce que chacune lit.
const NATIVE_FNS: [(&str, Ret); 9] = [
    ("native", Ret::Unit),
    ("native_int", Ret::Int),
    ("native_hash", Ret::Hash),
    ("native_float", Ret::Float),
    ("native_bool", Ret::Bool),
    ("native_entity", Ret::Entity),
    ("native_vec3", Ret::Vec3),
    ("native_text", Ret::Text),
    ("native_raw", Ret::Raw),
];

static ENGINE: OnceLock<Engine> = OnceLock::new();
/// Le dossier des scripts (modules `import`) et celui des données.
static SCRIPTS_DIR: OnceLock<PathBuf> = OnceLock::new();
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();
/// Quand les scripts ont tourné la première fois (`seconds()`).
static START: OnceLock<Instant> = OnceLock::new();
/// Le script dont une fonction tourne.
static CURRENT: Mutex<String> = Mutex::new(String::new());
/// Une fonction d'un script tourne, dans le tick : les natives peuvent être
/// appelées.
static CALLING: AtomicBool = AtomicBool::new(false);
/// Le texte que chaque script montre : son nom, le texte, jusqu'à quand.
static TEXTS: Mutex<Vec<(String, String, Option<Instant>)>> = Mutex::new(Vec::new());
/// Ce que les scripts dessinent à cette image.
static FRAME: Mutex<Vec<Item>> = Mutex::new(Vec::new());

/// Les dossiers des scripts et des données (avant le premier `engine()`).
pub fn set_dirs(scripts: &Path, data: &Path) {
    let _ = SCRIPTS_DIR.set(scripts.to_path_buf());
    let _ = DATA_DIR.set(data.to_path_buf());
}

pub fn set_current(name: &str) {
    name.clone_into(&mut *CURRENT.lock().unwrap_or_else(|e| e.into_inner()));
}

fn current() -> String {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn calling(on: bool) {
    CALLING.store(on, Ordering::Release);
}

/// Le moteur, ses fonctions enregistrées.
pub fn engine() -> &'static Engine {
    ENGINE.get_or_init(build)
}

fn build() -> Engine {
    let mut e = Engine::new();
    e.set_max_operations(MAX_OPERATIONS)
        .set_max_call_levels(64)
        .set_max_expr_depths(128, 64)
        .set_max_string_size(16 * 1024)
        .set_max_array_size(4096)
        .set_max_map_size(4096)
        .disable_symbol("eval");
    if let Some(dir) = SCRIPTS_DIR.get() {
        e.set_module_resolver(rhai::module_resolvers::FileModuleResolver::new_with_path(dir));
    }
    e.on_print(|text| crate::log!("[{}] {text}", current()));
    e.on_debug(|text, _, at| crate::log!("[{}] {at} {text}", current()));
    types(&mut e);
    calls(&mut e);
    helpers(&mut e);
    drawing(&mut e);
    e
}

/// Un nombre, entier ou non.
fn number(v: &Dynamic) -> RhaiResultOf<f64> {
    if let Ok(i) = v.as_int() {
        Ok(i as f64)
    } else if let Ok(f) = v.as_float() {
        Ok(f)
    } else {
        Err(format!("un nombre est attendu, pas {}", v.type_name()).into())
    }
}

fn types(e: &mut Engine) {
    e.register_type_with_name::<Entity>("Entity")
        .register_get("valid", |v: &mut Entity| v.0[0] != 0)
        .register_fn("to_string", |v: &mut Entity| format!("Entity({:#x}:{:#x})", v.0[0], v.0[1]))
        .register_fn("to_debug", |v: &mut Entity| format!("Entity({:#x}:{:#x})", v.0[0], v.0[1]))
        .register_fn("==", |a: Entity, b: Entity| a == b)
        .register_fn("!=", |a: Entity, b: Entity| a != b)
        .register_get("words", |v: &mut Entity| -> Array { vec![Dynamic::from(v.0[0] as i64), Dynamic::from(v.0[1] as i64)] })
        .register_fn("entity", |a: i64, b: i64| Entity([a as u64, b as u64]))
        .register_fn("entity", |a: i64| Entity([a as u64, 0]));
    e.register_type_with_name::<Out>("Out")
        .register_fn("out", Out::new)
        .register_fn("int", |o: &mut Out, i: i64| -> RhaiResultOf<i64> { Ok(i64::from(o.u32_at(i)? as i32)) })
        .register_fn("int", |o: &mut Out| -> RhaiResultOf<i64> { Ok(i64::from(o.u32_at(0)? as i32)) })
        .register_fn("float", |o: &mut Out, i: i64| -> RhaiResultOf<f64> { Ok(f64::from(f32::from_bits(o.u32_at(i)?))) })
        .register_fn("float", |o: &mut Out| -> RhaiResultOf<f64> { Ok(f64::from(f32::from_bits(o.u32_at(0)?))) })
        .register_fn("bool", |o: &mut Out| o.bytes()[0] != 0)
        .register_fn("word", |o: &mut Out, i: i64| -> RhaiResultOf<i64> {
            let lo = o.u32_at(i * 2)?;
            let hi = o.u32_at(i * 2 + 1)?;
            Ok((u64::from(lo) | (u64::from(hi) << 32)) as i64)
        })
        .register_fn("vec3", |o: &mut Out| -> RhaiResultOf<Vec3> {
            let f = |i| o.u32_at(i).map(|v| f64::from(f32::from_bits(v)));
            Ok(Vec3 { x: f(0)?, y: f(1)?, z: f(2)? })
        })
        .register_fn("entity", |o: &mut Out| -> RhaiResultOf<Entity> {
            let w = |i: i64| -> RhaiResultOf<u64> { Ok(u64::from(o.u32_at(i * 2)?) | (u64::from(o.u32_at(i * 2 + 1)?) << 32)) };
            Ok(Entity([w(0)?, w(1)?]))
        })
        .register_fn("to_string", |o: &mut Out| format!("out({:02x?})", &o.bytes()[..16]));
    e.register_type_with_name::<Pointer>("Pointer")
        .register_fn("pointer", |v: Entity| Pointer(v.0))
        .register_fn("pointer", |v: i64| Pointer([v as u64, 0]))
        .register_fn("to_string", |v: &mut Pointer| format!("pointer({:#x}:{:#x})", v.0[0], v.0[1]));
    e.register_type_with_name::<Vec3>("Vec3")
        .register_fn("vec3", |x: Dynamic, y: Dynamic, z: Dynamic| -> RhaiResultOf<Vec3> {
            Ok(Vec3 { x: number(&x)?, y: number(&y)?, z: number(&z)? })
        })
        .register_get_set("x", |v: &mut Vec3| v.x, |v: &mut Vec3, x: f64| v.x = x)
        .register_get_set("y", |v: &mut Vec3| v.y, |v: &mut Vec3, y: f64| v.y = y)
        .register_get_set("z", |v: &mut Vec3| v.z, |v: &mut Vec3, z: f64| v.z = z)
        .register_set("x", |v: &mut Vec3, x: i64| v.x = x as f64)
        .register_set("y", |v: &mut Vec3, y: i64| v.y = y as f64)
        .register_set("z", |v: &mut Vec3, z: i64| v.z = z as f64)
        .register_fn("+", |a: Vec3, b: Vec3| Vec3 { x: a.x + b.x, y: a.y + b.y, z: a.z + b.z })
        .register_fn("-", |a: Vec3, b: Vec3| Vec3 { x: a.x - b.x, y: a.y - b.y, z: a.z - b.z })
        .register_fn("*", |a: Vec3, k: f64| Vec3 { x: a.x * k, y: a.y * k, z: a.z * k })
        .register_fn("*", |a: Vec3, k: i64| Vec3 { x: a.x * k as f64, y: a.y * k as f64, z: a.z * k as f64 })
        .register_fn("length", |v: &mut Vec3| (v.x * v.x + v.y * v.y + v.z * v.z).sqrt())
        .register_fn("distance", |a: Vec3, b: Vec3| ((a.x - b.x).powi(2) + (a.y - b.y).powi(2) + (a.z - b.z).powi(2)).sqrt())
        .register_fn("to_string", |v: &mut Vec3| format!("({:.2}, {:.2}, {:.2})", v.x, v.y, v.z))
        .register_fn("to_debug", |v: &mut Vec3| format!("vec3({}, {}, {})", v.x, v.y, v.z));
}

fn calls(e: &mut Engine) {
    for (name, ret) in NATIVE_FNS {
        e.register_fn(name, move |native: ImmutableString| invoke(&native, &[], ret));
        e.register_fn(name, move |native: ImmutableString, args: Array| invoke(&native, &args, ret));
        e.register_fn(name, move |hash: i64| invoke(&format!("{:#x}", hash as u64), &[], ret));
        e.register_fn(name, move |hash: i64, args: Array| invoke(&format!("{:#x}", hash as u64), &args, ret));
    }
    e.register_fn("native_exists", |native: ImmutableString| -> RhaiResultOf<bool> {
        Ok(natives::exists(natives::resolve(&native)?))
    });
}

/// Le code d'une touche, par son nom ou son nombre.
fn key(which: &Dynamic) -> RhaiResultOf<u8> {
    if let Ok(code) = which.as_int() {
        return u8::try_from(code).ok().filter(|c| *c != 0).ok_or_else(|| format!("touche {code} inconnue").into());
    }
    let name = which.clone().into_string().map_err(|t| format!("une touche est un nom ou un nombre, pas {t}"))?;
    crate::input::vk(&name).ok_or_else(|| format!("touche « {name} » inconnue").into())
}

/// Le début d'un tick des scripts.
pub fn new_tick() {
    let _ = START.get_or_init(Instant::now);
    FRAME.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// Tests : ce que les scripts ont dessiné depuis le dernier tick.
#[cfg(test)]
pub fn take_frame() -> Vec<Item> {
    std::mem::take(&mut *FRAME.lock().unwrap_or_else(|e| e.into_inner()))
}

/// La fin d'un tick : ce qui est dessiné part à l'affichage.
pub fn end_tick() {
    let items = std::mem::take(&mut *FRAME.lock().unwrap_or_else(|e| e.into_inner()));
    overlay::publish(items, texts());
}

fn helpers(e: &mut Engine) {
    e.register_fn("player", || -> RhaiResultOf<Entity> {
        let r = invoke("PLAYER_PED_ID", &[], Ret::Entity)?;
        Ok(r.try_cast::<Entity>().unwrap_or(Entity([0, 0])))
    })
    .register_fn("vehicle", || -> RhaiResultOf<Dynamic> { vehicle(false) })
    .register_fn("last_vehicle", || -> RhaiResultOf<Dynamic> { vehicle(true) })
    .register_fn("in_vehicle", || -> RhaiResultOf<bool> { Ok(!vehicle(false)?.is_unit()) })
    .register_fn("joaat", |text: ImmutableString| i64::from(joaat(&text)))
    .register_fn("seconds", || START.get().map_or(0.0, |s| s.elapsed().as_secs_f64()))
    .register_fn("frame", || i64::from(crate::tick::ticks()))
    .register_fn("key_down", |which: Dynamic| -> RhaiResultOf<bool> { Ok(crate::input::down(key(&which)?)) })
    .register_fn("key_pressed", |which: Dynamic| -> RhaiResultOf<bool> { Ok(crate::input::pressed(key(&which)?)) })
    .register_fn("block_input", || crate::input::block(crate::input::BLOCK_KEYBOARD | crate::input::BLOCK_PAD))
    .register_fn("block_input", |what: ImmutableString| -> RhaiResultOf<()> {
        let w = match what.trim().to_ascii_lowercase().as_str() {
            "clavier" | "keyboard" => crate::input::BLOCK_KEYBOARD,
            "manette" | "pad" => crate::input::BLOCK_PAD,
            "tout" | "all" => crate::input::BLOCK_KEYBOARD | crate::input::BLOCK_PAD,
            other => return Err(format!("block_input : « {other} » inconnu (clavier, manette ou tout)").into()),
        };
        crate::input::block(w);
        Ok(())
    })
    .register_fn("show", |text: Dynamic| put_text(text.to_string(), None))
    .register_fn("show", |text: Dynamic, seconds: Dynamic| -> RhaiResultOf<()> {
        let s = number(&seconds)?.clamp(0.0, 3600.0);
        put_text(text.to_string(), Some(Instant::now() + Duration::from_secs_f64(s)));
        Ok(())
    })
    .register_fn("hide", || forget_text(&current()))
    .register_fn("notify", |text: Dynamic| overlay::notify(text.to_string()))
    .register_fn("log", |text: Dynamic| crate::log!("[{}] {text}", current()))
    .register_fn("blip_styles", blip_styles)
    .register_fn("weathers", || -> Array { crate::game::weathers().into_iter().map(|h| Dynamic::from(i64::from(h))).collect() })
    .register_fn("weather_now", || crate::game::weather_now().map_or(-1, i64::from))
    .register_fn("heal", crate::game::heal)
    .register_fn("health", || -> Dynamic {
        crate::game::health().map_or(Dynamic::UNIT, |(now, max)| Dynamic::from(vec![Dynamic::from(f64::from(now)), Dynamic::from(f64::from(max))]))
    })
    .register_fn("random", random_unit)
    .register_fn("random", random_in)
    .register_fn("money", || money_base().and_then(crate::money::cash).unwrap_or(-1))
    .register_fn("give_money", |amount: i64| {
        money_base().is_some_and(|b| crate::money::give(b, amount.clamp(-i64::from(i32::MAX), i64::from(i32::MAX)) as i32))
    })
    .register_fn("save_data", |data: Map| DATA_DIR.get().is_some_and(|dir| save_data(dir, &current(), &data)))
    .register_fn("load_data", || -> Map { DATA_DIR.get().map(|dir| load_data(dir, &current())).unwrap_or_default() });
}

/// L'image, si c'est la build connue (l'argent en dépend).
fn money_base() -> Option<usize> {
    crate::game::known_base()
}

// ---------------------------------------------------------------------------
// L'affichage
// ---------------------------------------------------------------------------

/// Une couleur : `"#RRGGBB"`, `"#RRGGBBAA"`, `[r, g, b]`, `[r, g, b, a]`
/// (0-255) ou un entier `0xRRGGBBAA` ; en RGBA.
fn color(v: &Dynamic) -> RhaiResultOf<u32> {
    if let Ok(i) = v.as_int() {
        return Ok(i as u32);
    }
    if let Some(s) = v.clone().try_cast::<ImmutableString>() {
        return parse_hex_color(&s).ok_or_else(|| format!("couleur « {s} » illisible (#RRGGBB ou #RRGGBBAA)").into());
    }
    if let Some(a) = v.clone().try_cast::<Array>() {
        let parts: Vec<u32> = a.iter().map(|p| number(p).map(|n| n.clamp(0.0, 255.0) as u32)).collect::<Result<_, _>>()?;
        return match parts.as_slice() {
            [r, g, b] => Ok(r << 24 | g << 16 | b << 8 | 0xff),
            [r, g, b, a] => Ok(r << 24 | g << 16 | b << 8 | a),
            _ => Err("une couleur en tableau a 3 ou 4 nombres".into()),
        };
    }
    Err(format!("une couleur est attendue, pas {}", v.type_name()).into())
}

pub fn parse_hex_color(s: &str) -> Option<u32> {
    let h = s.trim().strip_prefix('#')?;
    let v = u32::from_str_radix(h, 16).ok()?;
    match h.len() {
        6 => Some(v << 8 | 0xff),
        8 => Some(v),
        _ => None,
    }
}

fn push_item(item: Item) -> RhaiResultOf<()> {
    let mut f = FRAME.lock().unwrap_or_else(|e| e.into_inner());
    if f.len() >= MAX_ITEMS {
        return Err(format!("plus de {MAX_ITEMS} éléments dessinés à cette image").into());
    }
    f.push(item);
    Ok(())
}

/// Un texte à dessiner, ses options lues dans `opts`.
fn text_item(text: String, x: f64, y: f64, opts: &Map) -> RhaiResultOf<Item> {
    let mut item = Item::Text { x: x as f32, y: y as f32, text, size: 22.0, color: 0xffff_ffff, align: Align::Left, shadow: true };
    let Item::Text { size, color: c, align, shadow, .. } = &mut item else { unreachable!() };
    for (k, v) in opts {
        match k.as_str() {
            "size" | "taille" => *size = number(v)?.clamp(6.0, 200.0) as f32,
            "color" | "couleur" => *c = color(v)?,
            "shadow" | "ombre" => *shadow = v.as_bool().map_err(|t| format!("ombre : vrai ou faux, pas {t}"))?,
            "align" | "alignement" => {
                let a = v.clone().into_string().map_err(|t| format!("alignement : un texte, pas {t}"))?;
                *align = match a.to_ascii_lowercase().as_str() {
                    "left" | "gauche" => Align::Left,
                    "center" | "centre" => Align::Center,
                    "right" | "droite" => Align::Right,
                    other => return Err(format!("alignement « {other} » inconnu (gauche, centre, droite)").into()),
                };
            }
            other => return Err(format!("option de texte « {other} » inconnue (taille, couleur, ombre, alignement)").into()),
        }
    }
    Ok(item)
}

fn drawing(e: &mut Engine) {
    e.register_fn("draw_text", |text: Dynamic, x: Dynamic, y: Dynamic| -> RhaiResultOf<()> {
        push_item(text_item(text.to_string(), number(&x)?, number(&y)?, &Map::new())?)
    })
    .register_fn("draw_text", |text: Dynamic, x: Dynamic, y: Dynamic, opts: Map| -> RhaiResultOf<()> {
        push_item(text_item(text.to_string(), number(&x)?, number(&y)?, &opts)?)
    })
    .register_fn("draw_rect", |x: Dynamic, y: Dynamic, w: Dynamic, h: Dynamic, c: Dynamic| -> RhaiResultOf<()> {
        let (x, y, w, h) = (number(&x)? as f32, number(&y)? as f32, number(&w)? as f32, number(&h)? as f32);
        push_item(Item::Rect { x, y, w, h, color: color(&c)? })
    });
}

// ---------------------------------------------------------------------------
// Divers
// ---------------------------------------------------------------------------

/// L'état des nombres au hasard des scripts (xorshift), 0 avant le premier.
static RANDOM: AtomicU64 = AtomicU64::new(0);

fn next_random() -> u64 {
    let mut x = RANDOM.load(Ordering::Relaxed);
    if x == 0 {
        x = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0x9e37_79b9_7f4a_7c15, |d| d.as_nanos() as u64)
            | 1;
    }
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    RANDOM.store(x, Ordering::Relaxed);
    x.wrapping_mul(0x2545_f491_4f6c_dd1d)
}

/// `random()` : un nombre de 0 à 1 (1 exclu).
pub fn random_unit() -> f64 {
    (next_random() >> 11) as f64 / (1u64 << 53) as f64
}

/// `random(a, b)` : un entier de `a` à `b`, inclus.
pub fn random_in(a: i64, b: i64) -> i64 {
    let (low, high) = if a <= b { (a, b) } else { (b, a) };
    let span = high.wrapping_sub(low) as u64;
    if span == u64::MAX {
        return next_random() as i64;
    }
    low.wrapping_add((next_random() % (span + 1)) as i64)
}

/// Le fichier des données d'un script : `<données>\<nom>.json`.
fn data_file(dir: &Path, script: &str) -> PathBuf {
    let stem = Path::new(script).file_stem().map_or_else(|| script.to_owned(), |s| s.to_string_lossy().into_owned());
    dir.join(format!("{stem}.json"))
}

/// `save_data(map)` : écrit en JSON (par un fichier à côté, renommé : un
/// plantage pendant l'écriture laisse le dernier entier).
pub fn save_data(dir: &Path, script: &str, data: &Map) -> bool {
    let file = data_file(dir, script);
    let text = rhai::format_map_as_json(data);
    let new = file.with_extension("json.new");
    let wrote = std::fs::create_dir_all(dir).is_ok() && std::fs::write(&new, text).is_ok() && std::fs::rename(&new, &file).is_ok();
    if !wrote {
        crate::log!("[{script}] données non gardées ({})", file.display());
    }
    wrote
}

/// `load_data()` : ce que [`save_data`] a gardé, une table vide sinon.
pub fn load_data(dir: &Path, script: &str) -> Map {
    let file = data_file(dir, script);
    let Ok(text) = std::fs::read_to_string(&file) else { return Map::new() };
    engine().parse_json(text.trim_start_matches('\u{feff}'), true).unwrap_or_else(|e| {
        crate::log!("[{script}] données illisibles ({}) : {e}", file.display());
        Map::new()
    })
}

/// Le véhicule du joueur (ou le dernier, avec `last`), sinon `()`.
fn vehicle(last: bool) -> RhaiResultOf<Dynamic> {
    let ped = invoke("PLAYER_PED_ID", &[], Ret::Entity)?.try_cast::<Entity>().unwrap_or(Entity([0, 0]));
    if ped.0[0] == 0 {
        return Ok(Dynamic::UNIT);
    }
    let v = invoke("GET_VEHICLE_PED_IS_IN", &[Dynamic::from(ped), Dynamic::from(last)], Ret::Entity)?;
    Ok(match v.clone().try_cast::<Entity>() {
        Some(e) if e.0[0] != 0 => v,
        _ => Dynamic::UNIT,
    })
}

/// Le hash du jeu d'un nom : one-at-a-time de Jenkins, en minuscules.
pub fn joaat(name: &str) -> u32 {
    let mut h: u32 = 0;
    for b in name.bytes() {
        h = h.wrapping_add(u32::from(b.to_ascii_lowercase()));
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

fn put_text(text: String, until: Option<Instant>) {
    let script = current();
    let mut texts = TEXTS.lock().unwrap_or_else(|e| e.into_inner());
    match texts.iter_mut().find(|t| t.0 == script) {
        Some(t) => {
            t.1 = text;
            t.2 = until;
        }
        None => texts.push((script, text, until)),
    }
}

/// Le texte que `script` montre, retiré.
pub fn forget_text(script: &str) {
    TEXTS.lock().unwrap_or_else(|e| e.into_inner()).retain(|t| t.0 != script);
}

/// Les lignes que les scripts montrent (celles dont le temps est passé, retirées).
pub fn texts() -> Vec<String> {
    let now = Instant::now();
    let mut texts = TEXTS.lock().unwrap_or_else(|e| e.into_inner());
    texts.retain(|t| t.2.is_none_or(|until| until > now));
    texts.iter().flat_map(|t| t.1.lines().map(str::to_owned).collect::<Vec<_>>()).filter(|l| !l.is_empty()).collect()
}

/// Un argument en cases : un entier dans une, un décimal en f32 dans une,
/// un booléen en 0 ou 1, une entité ou un vecteur dans deux, un texte en
/// pointeur (gardé dans `keep` pour l'appel). Le type refusé, sinon.
pub fn push_arg(slots: &mut Vec<u64>, keep: &mut Keep, arg: &Dynamic) -> Result<(), String> {
    if let Ok(i) = arg.as_int() {
        slots.push(i as u64);
    } else if let Ok(f) = arg.as_float() {
        slots.push(u64::from((f as f32).to_bits()));
    } else if let Ok(b) = arg.as_bool() {
        slots.push(u64::from(b));
    } else if let Some(e) = arg.clone().try_cast::<Entity>() {
        slots.extend(e.0);
    } else if let Some(v) = arg.clone().try_cast::<Vec3>() {
        slots.extend(v.slots());
    } else if arg.is_string() {
        let text = arg.clone().into_string().unwrap_or_default();
        let c = CString::new(text.replace('\0', "")).unwrap_or_default();
        slots.push(c.as_ptr() as u64);
        keep.texts.push(c);
    } else if let Some(o) = arg.clone().try_cast::<Out>() {
        slots.push(o.address());
        keep.outs.push(o);
    } else if let Some(p) = arg.clone().try_cast::<Pointer>() {
        let place = Box::new(p.0);
        slots.push(place.as_ptr() as u64);
        keep.places.push(place);
    } else if arg.is_unit() {
        slots.push(0);
    } else {
        return Err(arg.type_name().to_owned());
    }
    Ok(())
}

/// Tests : un faux jeu. Chaque appel de native est noté (nom, cases) et
/// rend `[0x10, 0x20, 0, 0]` (une entité valide, vrai, des nombres non nuls).
#[cfg(test)]
pub static MOCK: Mutex<Option<Vec<(String, Vec<u64>)>>> = Mutex::new(None);
/// Tests : un seul test à la fois touche au faux jeu.
#[cfg(test)]
pub static MOCK_GATE: Mutex<()> = Mutex::new(());

/// Appelle la native `name` avec `args`, son résultat lu comme `ret`.
fn invoke(name: &str, args: &[Dynamic], ret: Ret) -> RhaiResultOf<Dynamic> {
    #[cfg(test)]
    if MOCK.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
        let _ = natives::resolve(name)?;
        let mut slots = Vec::new();
        let mut keep = Keep::default();
        for (i, a) in args.iter().enumerate() {
            push_arg(&mut slots, &mut keep, a).map_err(|t| format!("{name} : argument {} de type {t} non accepté", i + 1))?;
        }
        if let Some(calls) = MOCK.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            calls.push((name.to_owned(), slots));
        }
        return Ok(read_ret([0x10, 0x20, 0, 0], ret));
    }
    if !CALLING.load(Ordering::Acquire) || !crate::tick::in_tick() {
        return Err("les fonctions du jeu ne s'appellent que dans start(), tick() ou stop()".into());
    }
    let hash = natives::resolve(name)?;
    let mut slots = Vec::with_capacity(args.len() + 2);
    let mut keep = Keep::default();
    for (i, a) in args.iter().enumerate() {
        push_arg(&mut slots, &mut keep, a).map_err(|t| format!("{name} : argument {} de type {t} non accepté", i + 1))?;
    }
    // SAFETY: dans le tick (vérifié ci-dessus) : un script du jeu tourne ;
    // les arguments tels que le script les donne, les textes vivants
    // jusqu'au retour.
    let r = unsafe { natives::call(hash, &slots) }.map_err(|e| match e {
        CallError::Missing => format!("{name} : fonction absente de ce jeu"),
        CallError::Ambiguous => format!("{name} : id porté par deux fonctions du jeu, jamais appelé"),
        CallError::TooMany => format!("{name} : trop d'arguments"),
        CallError::Fault(code) => format!("{name} : le jeu a fait une faute ({code:#010x}), appel annulé"),
    })?;
    drop(keep);
    Ok(read_ret(r, ret))
}

fn read_ret(r: [u64; 4], ret: Ret) -> Dynamic {
    match ret {
        Ret::Unit => Dynamic::UNIT,
        Ret::Int => Dynamic::from(i64::from(r[0] as u32 as i32)),
        Ret::Hash => Dynamic::from(i64::from(r[0] as u32)),
        Ret::Float => Dynamic::from(f64::from(f32::from_bits(r[0] as u32))),
        Ret::Bool => Dynamic::from(r[0] & 0xff != 0),
        Ret::Entity => Dynamic::from(Entity([r[0], r[1]])),
        Ret::Vec3 => Dynamic::from(Vec3::of_slots([r[0], r[1]])),
        Ret::Text => Dynamic::from(crate::memory::read_text(r[0], MAX_TEXT)),
        Ret::Raw => Dynamic::from(r.iter().map(|&w| Dynamic::from(w as i64)).collect::<Array>()),
    }
}

/// Où le jeu (1.0.2.1) lit les styles de ses blips, retrouvé dans son
/// code : à image+0x2a575e8, `movzx edx, word [rip+n]` (combien) puis
/// `mov rcx, [rip+n]` (la table triée).
fn blip_style_table(base: usize) -> Option<(u64, u64)> {
    const AT: u64 = 0x02a5_75e8;
    let at = base as u64 + AT;
    let code = crate::memory::peek::<14>(at)?;
    if code[..3] != [0x0f, 0xb7, 0x15] || code[7..10] != [0x48, 0x8b, 0x0d] {
        return None;
    }
    let rel = |i: usize| i64::from(i32::from_le_bytes(code[i..i + 4].try_into().unwrap_or_default()));
    let count = (at as i64 + 7 + rel(3)) as u64;
    let table = (at as i64 + 14 + rel(10)) as u64;
    Some((count, table))
}

/// `blip_styles()` : les hashes de tous les styles d'un blip (la table
/// triée du jeu : 40 octets par entrée, le hash d'abord). Vide si la table
/// n'est pas là où cette build la garde.
fn blip_styles() -> Array {
    let base = crate::image::base();
    if base == 0 {
        return Array::new();
    }
    let Some((count_at, table_at)) = blip_style_table(base) else {
        crate::log!("blip_styles : table introuvable (autre build ?)");
        return Array::new();
    };
    let count = crate::memory::peek::<2>(count_at).map_or(0, u16::from_le_bytes) as usize;
    let table = crate::memory::peek_u64(table_at).unwrap_or(0);
    if table == 0 || count == 0 {
        return Array::new();
    }
    let mut entries = vec![0u8; count * 0x28];
    if !crate::memory::read(table, &mut entries) {
        return Array::new();
    }
    entries.chunks_exact(0x28).map(|e| Dynamic::from(i64::from(u32::from_le_bytes([e[0], e[1], e[2], e[3]])))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(script: &str) -> Result<Dynamic, String> {
        engine().eval::<Dynamic>(script).map_err(|e| e.to_string())
    }

    #[test]
    fn vectors_take_two_slots_as_the_handlers_read_them() {
        let v = Vec3 { x: 1.0, y: -2.5, z: 30.0 };
        let s = v.slots();
        assert_eq!(s[0] as u32, 1.0f32.to_bits());
        assert_eq!((s[0] >> 32) as u32, (-2.5f32).to_bits());
        assert_eq!(Vec3::of_slots(s), v);
    }

    #[test]
    fn arguments_become_slots() {
        let mut slots = Vec::new();
        let mut keep = Keep::default();
        for a in [Dynamic::from(7i64), Dynamic::from(1.5f64), Dynamic::from(true), Dynamic::from(Entity([3, 4])), Dynamic::UNIT] {
            push_arg(&mut slots, &mut keep, &a).unwrap();
        }
        assert_eq!(slots, vec![7, u64::from(1.5f32.to_bits()), 1, 3, 4, 0]);
        push_arg(&mut slots, &mut keep, &Dynamic::from("abc")).unwrap();
        assert_eq!(crate::memory::read_text(*slots.last().unwrap(), 16), "abc");
        assert!(push_arg(&mut slots, &mut keep, &Dynamic::from(Map::new())).is_err());
    }

    #[test]
    fn an_out_buffer_is_passed_by_address_and_read_back() {
        let o = Out::new();
        assert_eq!(o.address() % 16, 0);
        let mut slots = Vec::new();
        let mut keep = Keep::default();
        push_arg(&mut slots, &mut keep, &Dynamic::from(o.clone())).unwrap();
        // Ce qu'une native écrirait : un f32 puis un vecteur.
        let at = slots[0] as *mut u8;
        // SAFETY: le tampon de 64 octets de `o`, vivant (gardé par `keep`).
        unsafe {
            std::ptr::copy_nonoverlapping(12.5f32.to_le_bytes().as_ptr(), at, 4);
            std::ptr::copy_nonoverlapping((-3i32).to_le_bytes().as_ptr(), at.add(4), 4);
        }
        let o2 = o.clone();
        assert_eq!(f32::from_bits(o2.u32_at(0).unwrap()), 12.5);
        assert_eq!(o2.u32_at(1).unwrap() as i32, -3);
        assert!(o2.u32_at(16).is_err());
        let v = run("let o = out(); o.float(3)").unwrap();
        assert_eq!(v.as_float().unwrap(), 0.0);
    }

    #[test]
    fn joaat_is_the_games_hash() {
        // Valeurs connues de GTA : "adder" et "a_c_cat_01".
        assert_eq!(joaat("adder"), 0xb779_a091);
        assert_eq!(joaat("ADDER"), 0xb779_a091);
    }

    #[test]
    fn natives_are_refused_outside_a_tick() {
        let _gate = MOCK_GATE.lock().unwrap_or_else(|e| e.into_inner());
        let e = run(r#"native_int("PLAYER_PED_ID")"#).unwrap_err();
        assert!(e.contains("start(), tick() ou stop()"), "{e}");
    }

    #[test]
    fn colors_and_text_options_are_read() {
        assert_eq!(parse_hex_color("#ff8000"), Some(0xff80_00ff));
        assert_eq!(parse_hex_color("#ff800080"), Some(0xff80_0080));
        assert_eq!(parse_hex_color("ff8000"), None);
        let _ = run(r#"draw_text("salut", 0.5, 0.1, #{ taille: 30, couleur: [255, 0, 0], alignement: "centre" })"#).unwrap();
        let _ = run(r##"draw_rect(0.1, 0.1, 0.2, 0.05, "#00000080")"##).unwrap();
        let e = run(r#"draw_text("x", 0, 0, #{ police: 1 })"#).unwrap_err();
        assert!(e.contains("inconnue"), "{e}");
    }

    #[test]
    fn random_numbers_stay_in_range() {
        for _ in 0..1000 {
            let r = random_in(3, 5);
            assert!((3..=5).contains(&r));
            let u = random_unit();
            assert!((0.0..1.0).contains(&u));
        }
    }

    #[test]
    fn data_is_kept_and_read_back() {
        let dir = std::env::temp_dir().join(format!("rhaihook-test-{}", std::process::id()));
        let mut m = Map::new();
        m.insert("argent".into(), Dynamic::from(1500i64));
        assert!(save_data(&dir, "banque.rhai", &m));
        let back = load_data(&dir, "banque.rhai");
        assert_eq!(back.get("argent").and_then(|v| v.as_int().ok()), Some(1500));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
