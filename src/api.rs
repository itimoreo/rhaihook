//! What scripts call: the game's natives by name or hash (arguments laid
//! out in slots the way the handlers read them: an entity and a vector take
//! two each), the player and their vehicle, keys, display (text,
//! rectangles, notifications), money, saved data, the log. The engine is
//! Rhai's, its limits set so that a script stops with an error rather than
//! freezing the game.

use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use rhai::{Array, Dynamic, Engine, EvalAltResult, ImmutableString, Map};

use crate::natives::{self, CallError};
use crate::overlay::{self, Align, Item};

type RhaiResultOf<T> = Result<T, Box<EvalAltResult>>;

/// The most operations for one call of a script function: a few
/// milliseconds; past that it is stopped (an endless loop).
const MAX_OPERATIONS: u64 = 500_000;
/// The longest text returned by a native.
const MAX_TEXT: usize = 1024;
/// The most items drawn per frame, all scripts together.
const MAX_ITEMS: usize = 512;

/// A game entity: two slots (its handle and what goes with it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entity(pub [u64; 2]);

/// A vector: x, y, z.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vec3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Vec3 {
    /// Its two slots: x and y in the first, z in the second (a vector of four
    /// floats, the way the handlers read it).
    pub fn slots(self) -> [u64; 2] {
        let f = |v: f64| u64::from((v as f32).to_bits());
        [f(self.x) | (f(self.y) << 32), f(self.z)]
    }

    pub fn of_slots(s: [u64; 2]) -> Vec3 {
        let f = |v: u64| f64::from(f32::from_bits(v as u32));
        Vec3 { x: f(s[0]), y: f(s[0] >> 32), z: f(s[1]) }
    }
}

/// What a native's result is read as.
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
    /// The result's four words as they are (to explore a native).
    Raw,
}

/// What a native receives as a pointer (`pointer(x)`): an entity, or a
/// number in the first word. Natives that free a handle take its address
/// (`DELETE_PED`, `REMOVE_BLIP`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pointer(pub [u64; 2]);

/// A buffer the native fills (`out()`): 64 bytes aligned on 16 (a native
/// may write a vector there), read back by the script after the call.
/// Shared: the copy the script keeps and the one passed to the native are
/// the same buffer.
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
        let i = usize::try_from(index).ok().filter(|i| *i < 16).ok_or_else(|| format!("out: cell {index} outside the buffer (0 to 15)"))?;
        let b = self.bytes();
        Ok(u32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]))
    }
}

/// What lives until a native returns: the texts and places its arguments
/// point to.
#[derive(Default)]
pub struct Keep {
    pub texts: Vec<CString>,
    pub places: Vec<Box<[u64; 2]>>,
    pub outs: Vec<Out>,
}

/// The functions that call a native, and what each reads.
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
/// The scripts folder (`import` modules) and the data folder.
static SCRIPTS_DIR: OnceLock<PathBuf> = OnceLock::new();
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();
/// When the scripts first ran (`seconds()`).
static START: OnceLock<Instant> = OnceLock::new();
/// The script whose function is running.
static CURRENT: Mutex<String> = Mutex::new(String::new());
/// A script function is running, inside the tick: natives may be
/// called.
static CALLING: AtomicBool = AtomicBool::new(false);
/// The text each script shows: its name, the text, until when.
static TEXTS: Mutex<Vec<(String, String, Option<Instant>)>> = Mutex::new(Vec::new());
/// What the scripts draw this frame.
static FRAME: Mutex<Vec<Item>> = Mutex::new(Vec::new());

/// The scripts and data folders (before the first `engine()`).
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

/// The engine, with its functions registered.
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

/// A number, whole or not.
fn number(v: &Dynamic) -> RhaiResultOf<f64> {
    if let Ok(i) = v.as_int() {
        Ok(i as f64)
    } else if let Ok(f) = v.as_float() {
        Ok(f)
    } else {
        Err(format!("a number is expected, not {}", v.type_name()).into())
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

/// A key's code, from its name or number.
fn key(which: &Dynamic) -> RhaiResultOf<u8> {
    if let Ok(code) = which.as_int() {
        return u8::try_from(code).ok().filter(|c| *c != 0).ok_or_else(|| format!("unknown key {code}").into());
    }
    let name = which.clone().into_string().map_err(|t| format!("a key is a name or a number, not {t}"))?;
    crate::input::vk(&name).ok_or_else(|| format!("unknown key \"{name}\"").into())
}

/// The start of a scripts tick.
pub fn new_tick() {
    let _ = START.get_or_init(Instant::now);
    FRAME.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// Tests: what the scripts drew since the last tick.
#[cfg(test)]
pub fn take_frame() -> Vec<Item> {
    std::mem::take(&mut *FRAME.lock().unwrap_or_else(|e| e.into_inner()))
}

/// The end of a tick: what was drawn goes to the display.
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
            other => return Err(format!("block_input: unknown \"{other}\" (keyboard, pad or all)").into()),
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

/// The image, if it is the known build (money depends on it).
fn money_base() -> Option<usize> {
    crate::game::known_base()
}

// ---------------------------------------------------------------------------
// Display
// ---------------------------------------------------------------------------

/// A color: `"#RRGGBB"`, `"#RRGGBBAA"`, `[r, g, b]`, `[r, g, b, a]`
/// (0-255) or an integer `0xRRGGBBAA`; as RGBA.
fn color(v: &Dynamic) -> RhaiResultOf<u32> {
    if let Ok(i) = v.as_int() {
        return Ok(i as u32);
    }
    if let Some(s) = v.clone().try_cast::<ImmutableString>() {
        return parse_hex_color(&s).ok_or_else(|| format!("unreadable color \"{s}\" (#RRGGBB or #RRGGBBAA)").into());
    }
    if let Some(a) = v.clone().try_cast::<Array>() {
        let parts: Vec<u32> = a.iter().map(|p| number(p).map(|n| n.clamp(0.0, 255.0) as u32)).collect::<Result<_, _>>()?;
        return match parts.as_slice() {
            [r, g, b] => Ok(r << 24 | g << 16 | b << 8 | 0xff),
            [r, g, b, a] => Ok(r << 24 | g << 16 | b << 8 | a),
            _ => Err("a color as an array has 3 or 4 numbers".into()),
        };
    }
    Err(format!("a color is expected, not {}", v.type_name()).into())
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
        return Err(format!("more than {MAX_ITEMS} items drawn this frame").into());
    }
    f.push(item);
    Ok(())
}

/// A text to draw, its options read from `opts`.
fn text_item(text: String, x: f64, y: f64, opts: &Map) -> RhaiResultOf<Item> {
    let mut item = Item::Text { x: x as f32, y: y as f32, text, size: 22.0, color: 0xffff_ffff, align: Align::Left, shadow: true };
    let Item::Text { size, color: c, align, shadow, .. } = &mut item else { unreachable!() };
    for (k, v) in opts {
        match k.as_str() {
            "size" | "taille" => *size = number(v)?.clamp(6.0, 200.0) as f32,
            "color" | "couleur" => *c = color(v)?,
            "shadow" | "ombre" => *shadow = v.as_bool().map_err(|t| format!("shadow: true or false, not {t}"))?,
            "align" | "alignement" => {
                let a = v.clone().into_string().map_err(|t| format!("align: a text, not {t}"))?;
                *align = match a.to_ascii_lowercase().as_str() {
                    "left" | "gauche" => Align::Left,
                    "center" | "centre" => Align::Center,
                    "right" | "droite" => Align::Right,
                    other => return Err(format!("unknown align \"{other}\" (left, center, right)").into()),
                };
            }
            other => return Err(format!("unknown text option \"{other}\" (size, color, shadow, align)").into()),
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
// Other
// ---------------------------------------------------------------------------

/// The state of the scripts' random numbers (xorshift), 0 before the first.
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

/// `random()`: a number from 0 to 1 (1 excluded).
pub fn random_unit() -> f64 {
    (next_random() >> 11) as f64 / (1u64 << 53) as f64
}

/// `random(a, b)`: a whole number from `a` to `b`, inclusive.
pub fn random_in(a: i64, b: i64) -> i64 {
    let (low, high) = if a <= b { (a, b) } else { (b, a) };
    let span = high.wrapping_sub(low) as u64;
    if span == u64::MAX {
        return next_random() as i64;
    }
    low.wrapping_add((next_random() % (span + 1)) as i64)
}

/// A script's data file: `<data>\<name>.json`.
fn data_file(dir: &Path, script: &str) -> PathBuf {
    let stem = Path::new(script).file_stem().map_or_else(|| script.to_owned(), |s| s.to_string_lossy().into_owned());
    dir.join(format!("{stem}.json"))
}

/// `save_data(map)`: written as JSON (through a file next to it, renamed:
/// a crash while writing leaves the previous one whole).
pub fn save_data(dir: &Path, script: &str, data: &Map) -> bool {
    let file = data_file(dir, script);
    let text = rhai::format_map_as_json(data);
    let new = file.with_extension("json.new");
    let wrote = std::fs::create_dir_all(dir).is_ok() && std::fs::write(&new, text).is_ok() && std::fs::rename(&new, &file).is_ok();
    if !wrote {
        crate::log!("[{script}] data not saved ({})", file.display());
    }
    wrote
}

/// `load_data()`: what [`save_data`] kept, an empty map otherwise.
pub fn load_data(dir: &Path, script: &str) -> Map {
    let file = data_file(dir, script);
    let Ok(text) = std::fs::read_to_string(&file) else { return Map::new() };
    engine().parse_json(text.trim_start_matches('\u{feff}'), true).unwrap_or_else(|e| {
        crate::log!("[{script}] unreadable data ({}): {e}", file.display());
        Map::new()
    })
}

/// The player's vehicle (or the last one, with `last`), otherwise `()`.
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

/// The game's hash of a name: Jenkins one-at-a-time, lowercased.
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

/// Removes the text `script` shows.
pub fn forget_text(script: &str) {
    TEXTS.lock().unwrap_or_else(|e| e.into_inner()).retain(|t| t.0 != script);
}

/// The lines the scripts show (those whose time is up are removed).
pub fn texts() -> Vec<String> {
    let now = Instant::now();
    let mut texts = TEXTS.lock().unwrap_or_else(|e| e.into_inner());
    texts.retain(|t| t.2.is_none_or(|until| until > now));
    texts.iter().flat_map(|t| t.1.lines().map(str::to_owned).collect::<Vec<_>>()).filter(|l| !l.is_empty()).collect()
}

/// An argument as slots: an integer in one, a decimal as f32 in one, a
/// boolean as 0 or 1, an entity or a vector in two, a text as a pointer
/// (kept in `keep` for the call). Otherwise the type refused.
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

/// Tests: a fake game. Every native call is recorded (name, slots) and
/// returns `[0x10, 0x20, 0, 0]` (a valid entity, true, non-zero numbers).
#[cfg(test)]
pub static MOCK: Mutex<Option<Vec<(String, Vec<u64>)>>> = Mutex::new(None);
/// Tests: one test at a time uses the fake game.
#[cfg(test)]
pub static MOCK_GATE: Mutex<()> = Mutex::new(());

/// Calls the native `name` with `args`, its result read as `ret`.
fn invoke(name: &str, args: &[Dynamic], ret: Ret) -> RhaiResultOf<Dynamic> {
    #[cfg(test)]
    if MOCK.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
        let _ = natives::resolve(name)?;
        let mut slots = Vec::new();
        let mut keep = Keep::default();
        for (i, a) in args.iter().enumerate() {
            push_arg(&mut slots, &mut keep, a).map_err(|t| format!("{name}: argument {} of type {t} not accepted", i + 1))?;
        }
        if let Some(calls) = MOCK.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            calls.push((name.to_owned(), slots));
        }
        return Ok(read_ret([0x10, 0x20, 0, 0], ret));
    }
    if !CALLING.load(Ordering::Acquire) || !crate::tick::in_tick() {
        return Err("game functions can only be called in start(), tick() or stop()".into());
    }
    let hash = natives::resolve(name)?;
    let mut slots = Vec::with_capacity(args.len() + 2);
    let mut keep = Keep::default();
    for (i, a) in args.iter().enumerate() {
        push_arg(&mut slots, &mut keep, a).map_err(|t| format!("{name}: argument {} of type {t} not accepted", i + 1))?;
    }
    // SAFETY: inside the tick (checked above): a game script is running;
    // the arguments as the script gives them, the texts alive until it
    // returns.
    let r = unsafe { natives::call(hash, &slots) }.map_err(|e| match e {
        CallError::Missing => format!("{name}: no such function in this game"),
        CallError::Ambiguous => format!("{name}: id carried by two game functions, never called"),
        CallError::TooMany => format!("{name}: too many arguments"),
        CallError::Fault(code) => format!("{name}: the game faulted ({code:#010x}), call cancelled"),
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

/// Where the game (1.0.2.1) reads its blip styles, found in its code: at
/// image+0x2a575e8, `movzx edx, word [rip+n]` (how many) then
/// `mov rcx, [rip+n]` (the sorted table).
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

/// `blip_styles()`: the hashes of every blip style (the game's sorted
/// table: 40 bytes per entry, the hash first). Empty if the table is not
/// where this build keeps it.
fn blip_styles() -> Array {
    let base = crate::image::base();
    if base == 0 {
        return Array::new();
    }
    let Some((count_at, table_at)) = blip_style_table(base) else {
        crate::log!("blip_styles: table not found (another build?)");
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
        // What a native would write: an f32, then a vector.
        let at = slots[0] as *mut u8;
        // SAFETY: `o`'s 64-byte buffer, alive (kept by `keep`).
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
        // Known game values: "adder" and "a_c_cat_01".
        assert_eq!(joaat("adder"), 0xb779_a091);
        assert_eq!(joaat("ADDER"), 0xb779_a091);
    }

    #[test]
    fn natives_are_refused_outside_a_tick() {
        let _gate = MOCK_GATE.lock().unwrap_or_else(|e| e.into_inner());
        let e = run(r#"native_int("PLAYER_PED_ID")"#).unwrap_err();
        assert!(e.contains("start(), tick() or stop()"), "{e}");
    }

    #[test]
    fn colors_and_text_options_are_read() {
        assert_eq!(parse_hex_color("#ff8000"), Some(0xff80_00ff));
        assert_eq!(parse_hex_color("#ff800080"), Some(0xff80_0080));
        assert_eq!(parse_hex_color("ff8000"), None);
        let _ = run(r#"draw_text("hello", 0.5, 0.1, #{ size: 30, color: [255, 0, 0], align: "center" })"#).unwrap();
        let _ = run(r##"draw_rect(0.1, 0.1, 0.2, 0.05, "#00000080")"##).unwrap();
        let e = run(r#"draw_text("x", 0, 0, #{ font: 1 })"#).unwrap_err();
        assert!(e.contains("unknown"), "{e}");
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
        m.insert("money".into(), Dynamic::from(1500i64));
        assert!(save_data(&dir, "bank.rhai", &m));
        let back = load_data(&dir, "bank.rhai");
        assert_eq!(back.get("money").and_then(|v| v.as_int().ok()), Some(1500));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
