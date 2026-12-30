use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::RwLock;

use crate::{render::LcdParams, Rect};

static UI_FONT_OVERRIDE: RwLock<Option<&'static str>> = RwLock::new(None);
static MONO_FONT_OVERRIDE: RwLock<Option<&'static str>> = RwLock::new(None);

// Counts the changes to what a face stands for and to the scale: a window that saw another count
// measures anew.
static CHANGES: AtomicU32 = AtomicU32::new(0);
// The bits of the scale; 0 is none set.
static SCALE: AtomicU32 = AtomicU32::new(0);

/// Asks for everything in the windows at `scale` times its size (`win::set_text_scale`).
#[cfg(any(target_os = "windows", target_os = "linux"))]
pub(crate) fn set_scale(scale: f32) {
    let now = self::scale();
    let next = if scale.is_finite() { scale.clamp(0.5, 3.0) } else { now };
    if next != now {
        SCALE.store(next.to_bits(), Ordering::Relaxed);
        CHANGES.fetch_add(1, Ordering::Relaxed);
        crate::win::wake();
    }
}

#[cfg(any(target_os = "windows", target_os = "linux", target_arch = "wasm32"))]
pub(crate) fn scale() -> f32 {
    match SCALE.load(Ordering::Relaxed) {
        0 => 1.0,
        bits => f32::from_bits(bits),
    }
}

/// How many times the fonts or the scale changed.
#[cfg(any(target_os = "windows", target_os = "linux", target_arch = "wasm32"))]
pub(crate) fn changes() -> u32 {
    CHANGES.load(Ordering::Relaxed)
}

fn put(slot: &RwLock<Option<&'static str>>, family: &'static str) {
    if slot.write().unwrap().replace(family) == Some(family) {
        return;
    }
    CHANGES.fetch_add(1, Ordering::Relaxed);
    #[cfg(any(target_os = "windows", target_os = "linux", target_arch = "wasm32"))]
    crate::win::wake();
}

/// Overrides the font family resolved for `Face::Ui` across text engines. Open windows are laid
/// out and painted again with it.
pub fn set_ui_font(family: &'static str) {
    put(&UI_FONT_OVERRIDE, family);
}

/// Overrides the font family resolved for `Face::Mono` across text engines, as `set_ui_font`.
pub fn set_mono_font(family: &'static str) {
    put(&MONO_FONT_OVERRIDE, family);
}

pub fn ui_font() -> Option<&'static str> {
    *UI_FONT_OVERRIDE.read().unwrap()
}

pub fn mono_font() -> Option<&'static str> {
    *MONO_FONT_OVERRIDE.read().unwrap()
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Face {
    Ui,
    Mono,
    Emoji,
    Symbol,
    Named(&'static str),
}

impl From<&'static str> for Face {
    fn from(name: &'static str) -> Self {
        Face::Named(name)
    }
}

impl Face {
    /// `Face::Named` of a name only known as the app runs, a setting say. Each name is kept once,
    /// for good.
    pub fn named(name: &str) -> Face {
        static NAMES: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
        let mut names = NAMES.lock().unwrap_or_else(|held| held.into_inner());
        let known = names.iter().find(|known| **known == name).copied();
        Face::Named(known.unwrap_or_else(|| {
            let kept: &'static str = Box::leak(name.into());
            names.push(kept);
            kept
        }))
    }

    pub fn name(self) -> &'static str {
        match self {
            Face::Ui => ui_font().unwrap_or("Segoe UI"),
            Face::Mono => mono_font().unwrap_or("Consolas"),
            Face::Emoji => "Segoe UI Emoji",
            Face::Symbol => "Segoe UI Symbol",
            Face::Named(name) => name,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Style {
    pub face: Face,
    pub size: i32,
    pub weight: i32,
    pub italic: bool,
    pub strike: bool,
    /// CSS `letter-spacing` in px, added after every character (including the last, as Chromium does).
    pub letter_spacing: f32,
}

/// Identifies a rasterized glyph within one engine instance, including its face and size.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct GlyphKey(pub u128);

#[derive(Clone, Copy, Debug)]
pub enum GlyphOut {
    Glyph { key: GlyphKey, x: i32, y: i32 },
    Rect(Rect),
}

/// Coverage values in 0xAARRGGBB order. RGB holds subpixel coverage and A holds
/// grayscale coverage. For grayscale masks all four channels can be identical.
pub struct Mask {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

impl Mask {
    #[cfg(any(target_os = "windows", target_os = "linux", target_arch = "wasm32"))]
    pub(crate) fn valid(&self) -> bool {
        (self.width as usize).checked_mul(self.height as usize) == Some(self.pixels.len())
    }
}

pub type Factory = fn() -> std::io::Result<Box<dyn Engine>>;

/// Measures and positions text using the same metrics. The host creates one
/// engine per window and caches its masks using the returned glyph keys.
pub trait Engine {
    fn measure(&mut self, text: &str, style: Style) -> (i32, i32);
    /// Appends glyphs and decorations at positions relative to the text's top left.
    fn layout(&mut self, text: &str, style: Style, out: &mut Vec<GlyphOut>) -> std::io::Result<()>;
    fn rasterize(&mut self, key: GlyphKey) -> Option<Mask>;
    /// The families the faces stand for changed (`Face::name`), or the scale did: nothing made
    /// with them is kept. From now on text is shaped and drawn at `scale` times the size and
    /// letter spacing asked for, and measures and positions are those of the larger text.
    fn fonts_changed(&mut self, _scale: f32) {}
    /// Where the font's underline of `style` sits: its top below the top of the line box, and
    /// its thickness, in px. `None` lets the caller place it from the size.
    fn underline(&mut self, _style: Style) -> Option<(i32, i32)> {
        None
    }
    fn lcd_params(&self) -> LcdParams {
        LcdParams {
            gamma_ratios: [0.0; 4],
            contrast: 0.0,
            gray_contrast: 0.0,
            level: 1.0,
        }
    }
}
