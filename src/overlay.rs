//! L'affichage : une fenêtre transparente au-dessus du jeu, que la souris
//! traverse, peinte avec Direct2D et DirectWrite (méthode de ViceHook).
//!
//! Elle ne couvre que ce qui est dessiné (le rectangle qui l'englobe), pas
//! tout l'écran : moins à envoyer au compositeur à chaque changement. Elle
//! n'est repeinte que quand ce qui est dessiné change, au plus 30 fois par
//! seconde, et cachée quand le jeu n'est pas devant ou que rien n'est à
//! montrer.
//!
//! Les positions sont en fractions de la zone du jeu (0 à 1), les tailles
//! de texte en pixels pour une image de 1080 de haut (mises à l'échelle).
//! Ne se voit pas en plein écran exclusif (le mode fenêtré sans bordure,
//! oui).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_TEXT_METRICS, DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::core::w;
use windows_numerics::Vector2;
use windows_sys::Win32::Foundation::{HWND, POINT, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, ClientToScreen, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HDC, HGDIOBJ, SelectObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, EnumWindows, GetClientRect, GetWindowThreadProcessId, IsIconic,
    IsWindow, IsWindowVisible, MSG, PM_REMOVE, PeekMessageW, RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE, ShowWindow,
    TranslateMessage, ULW_ALPHA, UpdateLayeredWindow, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

/// Combien de temps une notification reste, et ses fondus.
const TOAST_LIFE: Duration = Duration::from_millis(4500);
const TOAST_FADE: Duration = Duration::from_millis(400);
const MAX_TOASTS: usize = 5;
/// Après combien de temps sans tick ce que les scripts dessinent disparaît.
const STALE: Duration = Duration::from_millis(500);
const FRAME: Duration = Duration::from_millis(33);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// Un élément dessiné par un script pour une image.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Text { x: f32, y: f32, text: String, size: f32, color: u32, align: Align, shadow: bool },
    Rect { x: f32, y: f32, w: f32, h: f32, color: u32 },
}

struct Shared {
    items: Vec<Item>,
    panel: Vec<String>,
    published: Option<Instant>,
    toasts: Vec<(String, Instant)>,
    version: u64,
}

static SHARED: Mutex<Shared> =
    Mutex::new(Shared { items: Vec::new(), panel: Vec::new(), published: None, toasts: Vec::new(), version: 0 });

/// Ce que les scripts dessinent à cette image, et les lignes du panneau
/// en bas à droite (`show`). Ne repeint que si cela change.
pub fn publish(items: Vec<Item>, panel: Vec<String>) {
    let mut s = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    let was_stale = s.published.is_none_or(|t| t.elapsed() >= STALE);
    s.published = Some(Instant::now());
    if s.items != items || s.panel != panel || was_stale {
        s.items = items;
        s.panel = panel;
        s.version += 1;
    }
}

/// Une notification en bas à gauche, quelques secondes.
pub fn notify(text: String) {
    crate::log!("notification : {text}");
    let mut s = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    s.toasts.push((text, Instant::now()));
    let extra = s.toasts.len().saturating_sub(MAX_TOASTS);
    s.toasts.drain(..extra);
    s.version += 1;
}

/// Lance le thread de l'affichage.
pub fn install() {
    let _ = std::thread::Builder::new().name("rhaihook-affichage".into()).spawn(|| {
        let r = std::panic::catch_unwind(|| match Overlay::new() {
            Ok(mut o) => o.run(),
            Err(e) => crate::log!("affichage impossible ({e}) : rien ne sera dessiné"),
        });
        if r.is_err() {
            crate::log!("panique dans l'affichage : rien ne sera plus dessiné");
        }
    });
}

/// Une couleur RGBA en couleur Direct2D (alpha multiplié par `fade`).
fn rgba(c: u32, fade: f32) -> D2D1_COLOR_F {
    let f = |shift: u32| ((c >> shift) & 0xff) as f32 / 255.0;
    D2D1_COLOR_F { r: f(24), g: f(16), b: f(8), a: f(0) * fade }
}

/// Ce qu'une image affiche, mis en place : des rectangles et des textes,
/// en pixels de la zone du jeu.
enum Prim {
    Fill { r: D2D_RECT_F, radius: f32, color: D2D1_COLOR_F },
    Text { at: Vector2, layout: IDWriteTextLayout, color: D2D1_COLOR_F },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Bounds {
    fn of(r: &D2D_RECT_F) -> Bounds {
        Bounds { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
    }

    fn union(self, o: Bounds) -> Bounds {
        Bounds { left: self.left.min(o.left), top: self.top.min(o.top), right: self.right.max(o.right), bottom: self.bottom.max(o.bottom) }
    }

    /// En pixels entiers, élargi de `pad` et rogné à `w` × `h` ; vide : rien.
    pub fn pixels(self, pad: f32, w: i32, h: i32) -> Option<RECT> {
        let r = RECT {
            left: ((self.left - pad).floor() as i32).max(0),
            top: ((self.top - pad).floor() as i32).max(0),
            right: ((self.right + pad).ceil() as i32).min(w),
            bottom: ((self.bottom + pad).ceil() as i32).min(h),
        };
        (r.right > r.left && r.bottom > r.top).then_some(r)
    }
}

/// La surface où l'on peint : un DIB 32 bits dans un DC mémoire.
struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    /// Les pixels (BGRA prémultiplié, de haut en bas).
    #[cfg_attr(not(test), allow(dead_code))]
    bits: *mut u8,
    w: i32,
    h: i32,
}

impl Surface {
    fn new(w: i32, h: i32) -> Option<Surface> {
        // SAFETY: des objets GDI créés ici, rendus par `Drop`.
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            if dc.is_null() {
                return None;
            }
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if bitmap.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bitmap);
            Some(Surface { dc, bitmap, old, bits: bits.cast(), w, h })
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: les objets de `new`.
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

/// Le peintre : Direct2D et DirectWrite, sans fenêtre (testable).
pub struct Painter {
    target: ID2D1DCRenderTarget,
    write: IDWriteFactory,
    formats: HashMap<u32, IDWriteTextFormat>,
    surface: Option<Surface>,
}

impl Painter {
    pub fn new() -> windows::core::Result<Painter> {
        // SAFETY: des créations COM, sur ce thread.
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let target = factory.CreateDCRenderTarget(&props)?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            Ok(Painter { target, write, formats: HashMap::new(), surface: None })
        }
    }

    fn layout(&mut self, text: &str, size: f32) -> windows::core::Result<(IDWriteTextLayout, DWRITE_TEXT_METRICS)> {
        let key = (size * 4.0).round() as u32;
        let format = match self.formats.get(&key) {
            Some(f) => f.clone(),
            None => {
                // SAFETY: une création DirectWrite.
                let f = unsafe {
                    let f = self.write.CreateTextFormat(
                        w!("Segoe UI"),
                        None,
                        DWRITE_FONT_WEIGHT_SEMI_BOLD,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        key as f32 / 4.0,
                        w!("fr-fr"),
                    )?;
                    f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                    f
                };
                if self.formats.len() > 64 {
                    self.formats.clear();
                }
                self.formats.insert(key, f.clone());
                f
            }
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: une mise en page DirectWrite.
        unsafe {
            let layout = self.write.CreateTextLayout(&wide, &format, 10_000.0, 10_000.0)?;
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m)?;
            Ok((layout, m))
        }
    }

    /// Met en place une scène dans une zone de `w` × `h` pixels.
    fn scene(&mut self, items: &[Item], panel: &[String], toasts: &[(String, f32)], w: f32, h: f32) -> Vec<Prim> {
        let k = h / 1080.0;
        let mut prims = Vec::new();
        for item in items {
            match item {
                Item::Rect { x, y, w: rw, h: rh, color } => prims.push(Prim::Fill {
                    r: D2D_RECT_F { left: x * w, top: y * h, right: (x + rw) * w, bottom: (y + rh) * h },
                    radius: 0.0,
                    color: rgba(*color, 1.0),
                }),
                Item::Text { x, y, text, size, color, align, shadow } => {
                    let Ok((layout, m)) = self.layout(text, size * k) else { continue };
                    let left = match align {
                        Align::Left => x * w,
                        Align::Center => x * w - m.width / 2.0,
                        Align::Right => x * w - m.width,
                    };
                    let at = Vector2 { X: left - m.left, Y: y * h };
                    if *shadow {
                        let off = (2.0 * k).max(1.0);
                        let a = ((color & 0xff) as f32 / 255.0) * 0.75;
                        let shadow = D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a };
                        prims.push(Prim::Text { at: Vector2 { X: at.X + off, Y: at.Y + off }, layout: layout.clone(), color: shadow });
                    }
                    prims.push(Prim::Text { at, layout, color: rgba(*color, 1.0) });
                }
            }
        }
        // Le panneau de `show` en bas à droite.
        if !panel.is_empty() {
            let size = 20.0 * k;
            let pad = 12.0 * k;
            let gap = 4.0 * k;
            let lines: Vec<_> = panel.iter().filter_map(|l| self.layout(l, size).ok()).collect();
            let width = lines.iter().map(|(_, m)| m.width).fold(0.0, f32::max);
            let height: f32 = lines.iter().map(|(_, m)| m.height).sum::<f32>() + gap * lines.len().saturating_sub(1) as f32;
            let right = w - 24.0 * k;
            let bottom = h - 120.0 * k;
            let r = D2D_RECT_F { left: right - width - 2.0 * pad, top: bottom - height - 2.0 * pad, right, bottom };
            prims.push(Prim::Fill { r, radius: 6.0 * k, color: rgba(0x0000_00b0, 1.0) });
            let mut y = r.top + pad;
            for (layout, m) in lines {
                prims.push(Prim::Text { at: Vector2 { X: r.left + pad, Y: y }, layout, color: rgba(0xffff_ffff, 1.0) });
                y += m.height + gap;
            }
        }
        // Les notifications en bas à gauche, la plus récente en bas.
        let mut bottom = h - 120.0 * k;
        for (text, fade) in toasts.iter().rev() {
            let Ok((layout, m)) = self.layout(text, 19.0 * k) else { continue };
            let pad = 12.0 * k;
            let bar = 4.0 * k;
            let left = 24.0 * k;
            let r = D2D_RECT_F { left, top: bottom - m.height - 2.0 * pad, right: left + bar + m.width + 2.0 * pad, bottom };
            prims.push(Prim::Fill { r, radius: 6.0 * k, color: rgba(0x1014_18d8, *fade) });
            let accent = D2D_RECT_F { left: r.left, top: r.top, right: r.left + bar, bottom: r.bottom };
            prims.push(Prim::Fill { r: accent, radius: 0.0, color: rgba(0xe8_4a8f_ff, *fade) });
            prims.push(Prim::Text { at: Vector2 { X: r.left + bar + pad - m.left, Y: r.top + pad }, layout, color: rgba(0xffff_ffff, *fade) });
            bottom = r.top - 8.0 * k;
        }
        prims
    }

    fn bounds(prims: &[Prim]) -> Option<Bounds> {
        prims
            .iter()
            .map(|p| match p {
                Prim::Fill { r, .. } => Bounds::of(r),
                Prim::Text { at, layout, .. } => {
                    let mut m = DWRITE_TEXT_METRICS::default();
                    // SAFETY: une question à une mise en page.
                    let _ = unsafe { layout.GetMetrics(&mut m) };
                    Bounds { left: at.X + m.left, top: at.Y + m.top, right: at.X + m.left + m.width + 3.0, bottom: at.Y + m.top + m.height + 3.0 }
                }
            })
            .reduce(Bounds::union)
    }

    /// Peint `prims` dans le rectangle `area` de la zone du jeu ; le DC
    /// mémoire où c'est peint.
    fn paint(&mut self, prims: &[Prim], area: RECT) -> windows::core::Result<HDC> {
        let (w, h) = (area.right - area.left, area.bottom - area.top);
        let fits = self.surface.as_ref().is_some_and(|s| s.w >= w && s.h >= h && s.w <= w * 2 + 64 && s.h <= h * 2 + 64);
        if !fits {
            self.surface = None;
            self.surface = Surface::new(w.max(1), h.max(1));
        }
        let Some(surface) = self.surface.as_ref() else { return Err(windows::core::Error::empty()) };
        let (ox, oy) = (area.left as f32, area.top as f32);
        let bind = windows::Win32::Foundation::RECT { left: 0, top: 0, right: w, bottom: h };
        // SAFETY: le DC de notre surface ; un dessin Direct2D entre Begin et End.
        unsafe {
            self.target.BindDC(windows::Win32::Graphics::Gdi::HDC(surface.dc), &bind)?;
            self.target.BeginDraw();
            self.target.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
            for p in prims {
                match p {
                    Prim::Fill { r, radius, color } => {
                        let brush = self.target.CreateSolidColorBrush(color, None)?;
                        let r = D2D_RECT_F { left: r.left - ox, top: r.top - oy, right: r.right - ox, bottom: r.bottom - oy };
                        if *radius > 0.0 {
                            self.target.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: *radius, radiusY: *radius }, &brush);
                        } else {
                            self.target.FillRectangle(&r, &brush);
                        }
                    }
                    Prim::Text { at, layout, color } => {
                        let brush = self.target.CreateSolidColorBrush(color, None)?;
                        self.target.DrawTextLayout(Vector2 { X: at.X - ox, Y: at.Y - oy }, layout, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
                    }
                }
            }
            self.target.EndDraw(None, None)?;
        }
        Ok(surface.dc)
    }
}

/// La fenêtre du jeu : la plus grande fenêtre visible du processus.
fn game_window(not: HWND) -> HWND {
    struct Find {
        pid: u32,
        not: HWND,
        best: HWND,
        area: i64,
    }
    unsafe extern "system" fn each(hwnd: HWND, data: isize) -> i32 {
        // SAFETY: le `Find` passé à `EnumWindows`.
        let f = unsafe { &mut *(data as *mut Find) };
        let mut pid = 0;
        // SAFETY: des questions sur une fenêtre.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != f.pid || hwnd == f.not || IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
                return 1;
            }
            let mut r = std::mem::zeroed::<RECT>();
            GetClientRect(hwnd, &mut r);
            let area = i64::from(r.right - r.left) * i64::from(r.bottom - r.top);
            if area > f.area {
                f.area = area;
                f.best = hwnd;
            }
        }
        1
    }
    let mut f = Find {
        // SAFETY: une simple question.
        pid: unsafe { windows_sys::Win32::System::Threading::GetCurrentProcessId() },
        not,
        best: std::ptr::null_mut(),
        area: 0,
    };
    // SAFETY: `each` ne garde rien de `f` après le retour.
    unsafe { EnumWindows(Some(each), &mut f as *mut Find as isize) };
    f.best
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: usize, l: isize) -> isize {
    // SAFETY: le traitement par défaut.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

struct Overlay {
    hwnd: HWND,
    painter: Painter,
    game: HWND,
    game_checked: Option<Instant>,
    shown: bool,
    /// Ce qui a été peint : la version, le rectangle du jeu, l'étape des fondus.
    painted: Option<(u64, RECT, u32)>,
}

impl Overlay {
    fn new() -> Result<Overlay, String> {
        let painter = Painter::new().map_err(|e| format!("Direct2D : {e}"))?;
        let class: Vec<u16> = "RhaiHookOverlay\0".encode_utf16().collect();
        // SAFETY: une classe et une fenêtre à nous, sur ce thread.
        let hwnd = unsafe {
            let instance = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null());
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: class.as_ptr(),
                ..std::mem::zeroed()
            };
            RegisterClassExW(&wc);
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                class.as_ptr(),
                class.as_ptr(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            return Err("fenêtre non créée".into());
        }
        crate::log!("affichage prêt");
        Ok(Overlay { hwnd, painter, game: std::ptr::null_mut(), game_checked: None, shown: false, painted: None })
    }

    fn run(&mut self) {
        loop {
            // SAFETY: la file de messages de ce thread.
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            self.frame();
            std::thread::sleep(FRAME);
        }
    }

    fn hide(&mut self) {
        if self.shown {
            // SAFETY: notre fenêtre.
            unsafe { ShowWindow(self.hwnd, SW_HIDE) };
            self.shown = false;
        }
        self.painted = None;
    }

    /// La zone du jeu en coordonnées de l'écran.
    fn game_area(&mut self) -> Option<RECT> {
        // SAFETY: des questions sur des fenêtres.
        unsafe {
            if self.game.is_null() || IsWindow(self.game) == 0 || self.game_checked.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
                self.game = game_window(self.hwnd);
                self.game_checked = Some(Instant::now());
            }
            if self.game.is_null() {
                return None;
            }
            let mut r = std::mem::zeroed::<RECT>();
            GetClientRect(self.game, &mut r);
            let mut p = POINT { x: 0, y: 0 };
            ClientToScreen(self.game, &mut p);
            (r.right > 0 && r.bottom > 0).then_some(RECT { left: p.x, top: p.y, right: p.x + r.right, bottom: p.y + r.bottom })
        }
    }

    fn frame(&mut self) {
        if !crate::input::focused() {
            return self.hide();
        }
        let Some(game) = self.game_area() else { return self.hide() };
        let now = Instant::now();
        let (version, items, panel, toasts) = {
            let mut s = SHARED.lock().unwrap_or_else(|e| e.into_inner());
            s.toasts.retain(|t| now.duration_since(t.1) < TOAST_LIFE);
            let fresh = s.published.is_some_and(|t| t.elapsed() < STALE);
            let toasts: Vec<(String, f32)> = s
                .toasts
                .iter()
                .map(|(t, at)| {
                    let age = now.duration_since(*at);
                    let fade_in = (age.as_secs_f32() / TOAST_FADE.as_secs_f32()).min(1.0);
                    let fade_out = ((TOAST_LIFE - age).as_secs_f32() / TOAST_FADE.as_secs_f32()).min(1.0);
                    // Par paliers : peu de repeints pendant un fondu.
                    (t.clone(), (fade_in.min(fade_out) * 8.0).ceil() / 8.0)
                })
                .collect();
            if fresh { (s.version, s.items.clone(), s.panel.clone(), toasts) } else { (s.version, Vec::new(), Vec::new(), toasts) }
        };
        let steps: u32 = toasts.iter().map(|t| (t.1 * 8.0) as u32).sum::<u32>() + toasts.len() as u32 * 16;
        let fresh_key = if items.is_empty() && panel.is_empty() { u64::MAX } else { version };
        let key = (fresh_key ^ (toasts.len() as u64) << 48, game, steps);
        if self.painted.as_ref().is_some_and(|p| p.0 == key.0 && rect_eq(&p.1, &key.1) && p.2 == key.2) {
            return;
        }
        let (w, h) = ((game.right - game.left) as f32, (game.bottom - game.top) as f32);
        let prims = self.painter.scene(&items, &panel, &toasts, w, h);
        let Some(area) = Painter::bounds(&prims).and_then(|b| b.pixels(4.0, w as i32, h as i32)) else { return self.hide() };
        let dc = match self.painter.paint(&prims, area) {
            Ok(dc) => dc,
            Err(e) => {
                crate::log!("affichage : peinture ratée ({e})");
                return self.hide();
            }
        };
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        let at = POINT { x: game.left + area.left, y: game.top + area.top };
        let size = SIZE { cx: area.right - area.left, cy: area.bottom - area.top };
        let from = POINT { x: 0, y: 0 };
        // SAFETY: notre fenêtre et notre DC mémoire.
        unsafe {
            UpdateLayeredWindow(self.hwnd, std::ptr::null_mut(), &at, &size, dc, &from, 0, &blend, ULW_ALPHA);
            if !self.shown {
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.shown = true;
            }
        }
        self.painted = Some(key);
    }
}

fn rect_eq(a: &RECT, b: &RECT) -> bool {
    (a.left, a.top, a.right, a.bottom) == (b.left, b.top, b.right, b.bottom)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn bounds_are_padded_and_clipped() {
        let b = Bounds { left: -5.0, top: 10.2, right: 50.5, bottom: 2000.0 };
        let r = b.pixels(4.0, 1920, 1080).unwrap();
        assert_eq!((r.left, r.top, r.right, r.bottom), (0, 6, 55, 1080));
        assert!(Bounds { left: 10.0, top: 10.0, right: 10.0, bottom: 10.0 }.pixels(0.0, 100, 100).is_none());
    }

    #[test]
    fn a_scene_is_painted_with_direct2d() {
        let mut p = Painter::new().expect("Direct2D");
        let items = vec![
            Item::Rect { x: 0.1, y: 0.1, w: 0.2, h: 0.1, color: 0xff00_00ff },
            Item::Text { x: 0.5, y: 0.5, text: "Vice City".into(), size: 30.0, color: 0xffff_ffff, align: Align::Center, shadow: true },
        ];
        let prims = p.scene(&items, &["vitesse : 120 km/h".into()], &[("bonjour".into(), 1.0)], 1920.0, 1080.0);
        assert_eq!(prims.len(), 1 + 2 + 2 + 3);
        let area = Painter::bounds(&prims).unwrap().pixels(4.0, 1920, 1080).unwrap();
        // Le rectangle rouge (192,108)-(576,216) est dedans.
        assert!(area.left <= 192 && area.top <= 108);
        let dc = p.paint(&prims, area).expect("peinture");
        assert!(!dc.is_null());
        // Le pixel au milieu du rectangle rouge, lu dans le DIB : rouge opaque.
        let s = p.surface.as_ref().unwrap();
        // SAFETY: le DC de notre surface.
        let px = unsafe { windows_sys::Win32::Graphics::Gdi::GetPixel(s.dc, 384 - area.left, 162 - area.top) };
        assert_eq!(px & 0xff_ffff, 0x0000ff, "COLORREF {px:#x}");
    }

    /// Un PNG sans compression (blocs « stockés »), RGBA.
    fn png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
        fn crc(data: &[u8]) -> u32 {
            let mut c = 0xffff_ffffu32;
            for &b in data {
                c ^= u32::from(b);
                for _ in 0..8 {
                    c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
                }
            }
            !c
        }
        fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
            out.extend((data.len() as u32).to_be_bytes());
            let mut body = kind.to_vec();
            body.extend_from_slice(data);
            out.extend_from_slice(&body);
            out.extend(crc(&body).to_be_bytes());
        }
        let mut raw = Vec::new();
        for y in 0..h as usize {
            raw.push(0);
            raw.extend_from_slice(&rgba[y * w as usize * 4..(y + 1) * w as usize * 4]);
        }
        let mut z = vec![0x78, 0x01];
        for (i, block) in raw.chunks(65535).enumerate() {
            let last = (i + 1) * 65535 >= raw.len();
            z.push(u8::from(last));
            z.extend((block.len() as u16).to_le_bytes());
            z.extend((!(block.len() as u16)).to_le_bytes());
            z.extend_from_slice(block);
        }
        let (mut a, mut b) = (1u32, 0u32);
        for &x in &raw {
            a = (a + u32::from(x)) % 65521;
            b = (b + a) % 65521;
        }
        z.extend(((b << 16) | a).to_be_bytes());
        let mut out = vec![0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        let mut ihdr = Vec::new();
        ihdr.extend(w.to_be_bytes());
        ihdr.extend(h.to_be_bytes());
        ihdr.extend([8, 6, 0, 0, 0]);
        chunk(&mut out, b"IHDR", &ihdr);
        chunk(&mut out, b"IDAT", &z);
        chunk(&mut out, b"IEND", &[]);
        out
    }

    /// Peint `items` sur un fond de coucher de soleil (pour voir la
    /// transparence) et l'écrit en PNG à `path`.
    pub(crate) fn render_png(items: &[Item], toasts: &[(String, f32)], path: &std::path::Path) {
        let (w, h) = (1280i32, 720i32);
        let mut p = Painter::new().expect("Direct2D");
        let prims = p.scene(items, &[], toasts, w as f32, h as f32);
        let area = RECT { left: 0, top: 0, right: w, bottom: h };
        p.paint(&prims, area).expect("peinture");
        let s = p.surface.as_ref().unwrap();
        // SAFETY: les pixels de notre surface, `s.w * s.h` BGRA.
        let px = unsafe { std::slice::from_raw_parts(s.bits, (s.w * s.h * 4) as usize) };
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let t = y as f32 / h as f32;
                let bg = [0.95 - 0.5 * t, 0.45 - 0.25 * t + 0.1 * (x as f32 / w as f32), 0.35 + 0.3 * t];
                let i = ((y * s.w + x) * 4) as usize;
                let a = f32::from(px[i + 3]) / 255.0;
                for (c, src) in [2usize, 1, 0].into_iter().enumerate() {
                    let v = f32::from(px[i + src]) / 255.0 + bg[c] * (1.0 - a);
                    rgba.push((v.clamp(0.0, 1.0) * 255.0) as u8);
                }
                rgba.push(255);
            }
        }
        std::fs::write(path, png(w as u32, h as u32, &rgba)).unwrap();
    }
}

