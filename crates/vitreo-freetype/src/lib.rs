//! FreeType + Fontconfig text engine plugin for vitreo on Linux.
#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void, CStr, CString};
use std::io;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use vitreo_core::dl::{open, sym, RTLD_LAZY};
use vitreo_core::text::{Engine, Face, GlyphKey, GlyphOut, Mask, Style};
use vitreo_core::Rect;

const FT_LOAD_DEFAULT: i32 = 0;
const FT_LOAD_TARGET_LCD: i32 = 3 << 16;
const FT_RENDER_MODE_NORMAL: c_uint = 0;
const FT_RENDER_MODE_LCD: c_uint = 3;
const FT_PIXEL_MODE_GRAY: u8 = 2;
const FT_PIXEL_MODE_LCD: u8 = 5;
const FT_KERNING_DEFAULT: c_uint = 0;

const FC_MATCH_PATTERN: c_int = 0;
const FC_RESULT_MATCH: c_int = 0;

#[repr(C)]
struct FtGeneric {
    data: *mut c_void,
    finalizer: *mut c_void,
}

#[repr(C)]
struct FtBBox {
    x_min: c_long,
    y_min: c_long,
    x_max: c_long,
    y_max: c_long,
}

#[repr(C)]
#[derive(Default)]
struct FtVector {
    x: c_long,
    y: c_long,
}

#[repr(C)]
struct FtSizeMetrics {
    x_ppem: u16,
    y_ppem: u16,
    x_scale: c_long,
    y_scale: c_long,
    ascender: c_long,
    descender: c_long,
    height: c_long,
    max_advance: c_long,
}

#[repr(C)]
struct FtSizeRec {
    face: *mut FtFaceRec,
    generic: FtGeneric,
    metrics: FtSizeMetrics,
    internal: *mut c_void,
}

#[repr(C)]
struct FtGlyphMetrics {
    width: c_long,
    height: c_long,
    hori_bearing_x: c_long,
    hori_bearing_y: c_long,
    hori_advance: c_long,
    vert_bearing_x: c_long,
    vert_bearing_y: c_long,
    vert_advance: c_long,
}

#[repr(C)]
struct FtBitmap {
    rows: c_uint,
    width: c_uint,
    pitch: c_int,
    buffer: *const u8,
    num_grays: u16,
    pixel_mode: u8,
    palette_mode: u8,
    palette: *mut c_void,
}

#[repr(C)]
struct FtGlyphSlotRec {
    library: *mut c_void,
    face: *mut FtFaceRec,
    next: *mut FtGlyphSlotRec,
    glyph_index: c_uint,
    generic: FtGeneric,
    metrics: FtGlyphMetrics,
    linear_hori_advance: c_long,
    linear_vert_advance: c_long,
    advance: FtVector,
    format: c_uint,
    bitmap: FtBitmap,
    bitmap_left: c_int,
    bitmap_top: c_int,
}

#[repr(C)]
struct FtFaceRec {
    num_faces: c_long,
    face_index: c_long,
    face_flags: c_long,
    style_flags: c_long,
    num_glyphs: c_long,
    family_name: *const c_char,
    style_name: *const c_char,
    num_fixed_sizes: c_int,
    available_sizes: *mut c_void,
    num_charmaps: c_int,
    charmaps: *mut *mut c_void,
    generic: FtGeneric,
    bbox: FtBBox,
    units_per_em: u16,
    ascender: i16,
    descender: i16,
    height: i16,
    max_advance_width: i16,
    max_advance_height: i16,
    underline_position: i16,
    underline_thickness: i16,
    glyph: *mut FtGlyphSlotRec,
    size: *mut FtSizeRec,
}

struct FtLib {
    init: unsafe extern "C" fn(*mut *mut c_void) -> c_int,
    done: unsafe extern "C" fn(*mut c_void) -> c_int,
    new_face: unsafe extern "C" fn(*mut c_void, *const c_char, c_long, *mut *mut FtFaceRec) -> c_int,
    new_memory_face: unsafe extern "C" fn(
        *mut c_void,
        *const u8,
        c_long,
        c_long,
        *mut *mut FtFaceRec,
    ) -> c_int,
    done_face: unsafe extern "C" fn(*mut FtFaceRec) -> c_int,
    set_pixel_sizes: unsafe extern "C" fn(*mut FtFaceRec, c_uint, c_uint) -> c_int,
    get_char_index: unsafe extern "C" fn(*mut FtFaceRec, c_ulong) -> c_uint,
    load_glyph: unsafe extern "C" fn(*mut FtFaceRec, c_uint, i32) -> c_int,
    render_glyph: unsafe extern "C" fn(*mut FtGlyphSlotRec, c_uint) -> c_int,
    get_kerning:
        unsafe extern "C" fn(*mut FtFaceRec, c_uint, c_uint, c_uint, *mut FtVector) -> c_int,
}

struct FcLib {
    init_load_config_and_fonts: unsafe extern "C" fn() -> *mut c_void,
    pattern_create: unsafe extern "C" fn() -> *mut c_void,
    pattern_add_string: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
    pattern_add_integer: unsafe extern "C" fn(*mut c_void, *const c_char, c_int) -> c_int,
    pattern_add_charset: unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void) -> c_int,
    charset_create: unsafe extern "C" fn() -> *mut c_void,
    charset_add_char: unsafe extern "C" fn(*mut c_void, u32) -> c_int,
    charset_destroy: unsafe extern "C" fn(*mut c_void),
    config_substitute: unsafe extern "C" fn(*mut c_void, *mut c_void, c_int) -> c_int,
    default_substitute: unsafe extern "C" fn(*mut c_void),
    font_match: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_int) -> *mut c_void,
    pattern_get_string:
        unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut *const c_char) -> c_int,
    pattern_destroy: unsafe extern "C" fn(*mut c_void),
    config_destroy: unsafe extern "C" fn(*mut c_void),
}

unsafe impl Send for FtLib {}
unsafe impl Sync for FtLib {}
unsafe impl Send for FcLib {}
unsafe impl Sync for FcLib {}

static FT_LIB: OnceLock<Result<FtLib, String>> = OnceLock::new();
static FC_LIB: OnceLock<Result<FcLib, String>> = OnceLock::new();

fn ft() -> io::Result<&'static FtLib> {
    FT_LIB
        .get_or_init(|| unsafe {
            let h = open("libfreetype.so.6", RTLD_LAZY).ok_or("could not load libfreetype.so.6")?;
            Ok(FtLib {
                init: sym(h, "FT_Init_FreeType")?,
                done: sym(h, "FT_Done_FreeType")?,
                new_face: sym(h, "FT_New_Face")?,
                new_memory_face: sym(h, "FT_New_Memory_Face")?,
                done_face: sym(h, "FT_Done_Face")?,
                set_pixel_sizes: sym(h, "FT_Set_Pixel_Sizes")?,
                get_char_index: sym(h, "FT_Get_Char_Index")?,
                load_glyph: sym(h, "FT_Load_Glyph")?,
                render_glyph: sym(h, "FT_Render_Glyph")?,
                get_kerning: sym(h, "FT_Get_Kerning")?,
            })
        })
        .as_ref()
        .map_err(|e| io::Error::other(e.clone()))
}

fn fc() -> io::Result<&'static FcLib> {
    FC_LIB
        .get_or_init(|| unsafe {
            let h = open("libfontconfig.so.1", RTLD_LAZY).ok_or("could not load libfontconfig.so.1")?;
            Ok(FcLib {
                init_load_config_and_fonts: sym(h, "FcInitLoadConfigAndFonts")?,
                pattern_create: sym(h, "FcPatternCreate")?,
                pattern_add_string: sym(h, "FcPatternAddString")?,
                pattern_add_integer: sym(h, "FcPatternAddInteger")?,
                pattern_add_charset: sym(h, "FcPatternAddCharSet")?,
                charset_create: sym(h, "FcCharSetCreate")?,
                charset_add_char: sym(h, "FcCharSetAddChar")?,
                charset_destroy: sym(h, "FcCharSetDestroy")?,
                config_substitute: sym(h, "FcConfigSubstitute")?,
                default_substitute: sym(h, "FcDefaultSubstitute")?,
                font_match: sym(h, "FcFontMatch")?,
                pattern_get_string: sym(h, "FcPatternGetString")?,
                pattern_destroy: sym(h, "FcPatternDestroy")?,
                config_destroy: sym(h, "FcConfigDestroy")?,
            })
        })
        .as_ref()
        .map_err(|e| io::Error::other(e.clone()))
}

struct RegisteredFont {
    family: String,
    weight: i32,
    bytes: Vec<u8>,
}

fn parse_style_weight(style: &str, style_flags: c_long) -> i32 {
    let lower = style.to_ascii_lowercase();
    if lower.contains("thin") || lower.contains("hairline") {
        100
    } else if lower.contains("extralight") || lower.contains("ultralight") {
        200
    } else if lower.contains("light") {
        300
    } else if lower.contains("medium") {
        500
    } else if lower.contains("semibold") || lower.contains("demibold") {
        600
    } else if lower.contains("extrabold") || lower.contains("ultrabold") {
        800
    } else if lower.contains("bold") {
        700
    } else if lower.contains("black") || lower.contains("heavy") {
        900
    } else if (style_flags & 2) != 0 {
        700
    } else {
        400
    }
}

static PRIVATE_FONTS: OnceLock<Mutex<Vec<RegisteredFont>>> = OnceLock::new();

fn private_fonts() -> &'static Mutex<Vec<RegisteredFont>> {
    PRIVATE_FONTS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Handle to a private font loaded from a file or embedded asset.
pub struct Font {
    family: String,
}

impl Font {
    pub fn family(&self) -> &str {
        &self.family
    }
}

/// Loads a private TrueType/OpenType font file (or embedded asset) for `Face::Named`.
pub fn load_font(path: impl AsRef<Path>) -> io::Result<Font> {
    let path_str = path.as_ref().to_string_lossy();
    let bytes = match vitreo_core::embedded(&path_str) {
        Some(embedded) => embedded.to_vec(),
        None => std::fs::read(path.as_ref())?,
    };
    let lib = ft()?;
    let mut ft_lib = std::ptr::null_mut();
    if unsafe { (lib.init)(&mut ft_lib) } != 0 {
        return Err(io::Error::other("FT_Init_FreeType failed"));
    }
    let mut face = std::ptr::null_mut();
    let err = unsafe {
        (lib.new_memory_face)(ft_lib, bytes.as_ptr(), bytes.len() as c_long, 0, &mut face)
    };
    if err != 0 || face.is_null() {
        unsafe { (lib.done)(ft_lib) };
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid font data"));
    }
    let (family, weight) = unsafe {
        let family = if (*face).family_name.is_null() {
            String::new()
        } else {
            CStr::from_ptr((*face).family_name).to_string_lossy().into_owned()
        };
        let style = if (*face).style_name.is_null() {
            String::new()
        } else {
            CStr::from_ptr((*face).style_name).to_string_lossy().into_owned()
        };
        let weight = parse_style_weight(&style, (*face).style_flags);
        (family, weight)
    };
    unsafe {
        (lib.done_face)(face);
        (lib.done)(ft_lib);
    }
    private_fonts().lock().unwrap().push(RegisteredFont {
        family: family.clone(),
        weight,
        bytes,
    });
    Ok(Font { family })
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct FaceSpec {
    face: Face,
    weight_bucket: u16,
    italic: bool,
}

struct LoadedFace {
    id: u32,
    raw: *mut FtFaceRec,
    _owned_bytes: Option<Vec<u8>>,
    pixel_size: u32,
}

struct FreeTypeEngine {
    ft_lib: *mut c_void,
    fc_cfg: *mut c_void,
    faces: Vec<LoadedFace>,
    by_spec: HashMap<FaceSpec, usize>,
    by_path: HashMap<String, usize>,
    fallbacks: HashMap<(FaceSpec, char), Option<usize>>,
    scale: f32,
}

impl Drop for FreeTypeEngine {
    fn drop(&mut self) {
        if let Ok(lib) = ft() {
            unsafe {
                for f in &self.faces {
                    if !f.raw.is_null() {
                        (lib.done_face)(f.raw);
                    }
                }
                if !self.ft_lib.is_null() {
                    (lib.done)(self.ft_lib);
                }
            }
        }
        if !self.fc_cfg.is_null() {
            if let Ok(fclib) = fc() {
                unsafe { (fclib.config_destroy)(self.fc_cfg) };
            }
        }
    }
}

fn family_for(face: Face) -> &'static str {
    match face {
        Face::Ui => vitreo_core::text::ui_font().unwrap_or("sans-serif"),
        Face::Mono => vitreo_core::text::mono_font().unwrap_or("monospace"),
        Face::Emoji => "emoji",
        Face::Symbol => vitreo_core::text::ui_font().unwrap_or("sans-serif"),
        Face::Named(name) => name,
    }
}

fn fc_weight(weight: i32) -> c_int {
    if weight >= 700 {
        200
    } else if weight >= 600 {
        180
    } else if weight >= 500 {
        100
    } else {
        80
    }
}

fn resolve_font_path(cfg: *mut c_void, family: &str, weight: i32, italic: bool, ch: Option<char>) -> Option<String> {
    let fclib = fc().ok()?;
    let fam_c = CString::new(family).ok()?;
    let k_family = CString::new("family").unwrap();
    let k_weight = CString::new("weight").unwrap();
    let k_slant = CString::new("slant").unwrap();
    let k_charset = CString::new("charset").unwrap();
    let k_file = CString::new("file").unwrap();
    unsafe {
        let pat = (fclib.pattern_create)();
        if pat.is_null() {
            return None;
        }
        (fclib.pattern_add_string)(pat, k_family.as_ptr(), fam_c.as_ptr());
        (fclib.pattern_add_integer)(pat, k_weight.as_ptr(), fc_weight(weight));
        (fclib.pattern_add_integer)(pat, k_slant.as_ptr(), if italic { 100 } else { 0 });
        if let Some(ch) = ch {
            let cs = (fclib.charset_create)();
            if !cs.is_null() {
                (fclib.charset_add_char)(cs, ch as u32);
                (fclib.pattern_add_charset)(pat, k_charset.as_ptr(), cs);
                (fclib.charset_destroy)(cs);
            }
        }
        (fclib.config_substitute)(cfg, pat, FC_MATCH_PATTERN);
        (fclib.default_substitute)(pat);
        let mut res: c_int = 0;
        let matched = (fclib.font_match)(cfg, pat, &mut res);
        (fclib.pattern_destroy)(pat);
        if matched.is_null() {
            return None;
        }
        let mut file_ptr: *const c_char = std::ptr::null();
        let got = (fclib.pattern_get_string)(matched, k_file.as_ptr(), 0, &mut file_ptr);
        let path = if got == FC_RESULT_MATCH && !file_ptr.is_null() {
            Some(CStr::from_ptr(file_ptr).to_string_lossy().into_owned())
        } else {
            None
        };
        (fclib.pattern_destroy)(matched);
        path
    }
}

impl FreeTypeEngine {
    fn new() -> io::Result<Self> {
        let lib = ft()?;
        let fclib = fc()?;
        let mut ft_lib = std::ptr::null_mut();
        if unsafe { (lib.init)(&mut ft_lib) } != 0 || ft_lib.is_null() {
            return Err(io::Error::other("FT_Init_FreeType failed"));
        }
        let fc_cfg = unsafe { (fclib.init_load_config_and_fonts)() };
        Ok(Self {
            ft_lib,
            fc_cfg,
            faces: Vec::new(),
            by_spec: HashMap::new(),
            by_path: HashMap::new(),
            fallbacks: HashMap::new(),
            scale: 1.0,
        })
    }

    fn scaled_size(&self, size: i32) -> u32 {
        ((size.max(1) as f32) * self.scale).round().max(1.0) as u32
    }

    fn spec_of(style: Style) -> FaceSpec {
        let weight_bucket = if style.weight >= 700 {
            700
        } else if style.weight >= 600 {
            600
        } else {
            400
        };
        FaceSpec { face: style.face, weight_bucket, italic: style.italic }
    }

    fn load_path_face(&mut self, path: String) -> Option<usize> {
        if let Some(&idx) = self.by_path.get(&path) {
            return Some(idx);
        }
        let lib = ft().ok()?;
        let path_c = CString::new(path.as_str()).ok()?;
        let mut raw: *mut FtFaceRec = std::ptr::null_mut();
        if unsafe { (lib.new_face)(self.ft_lib, path_c.as_ptr(), 0, &mut raw) } != 0 || raw.is_null() {
            return None;
        }
        let idx = self.faces.len();
        self.faces.push(LoadedFace { id: idx as u32, raw, _owned_bytes: None, pixel_size: 0 });
        self.by_path.insert(path, idx);
        Some(idx)
    }

    fn face_for(&mut self, style: Style) -> Option<usize> {
        let spec = Self::spec_of(style);
        if let Some(&idx) = self.by_spec.get(&spec) {
            return Some(idx);
        }
        let lib = ft().ok()?;
        let requested_family = family_for(style.face);
        let found = private_fonts()
            .lock()
            .unwrap()
            .iter()
            .filter(|f| f.family.eq_ignore_ascii_case(requested_family))
            .min_by_key(|f| (f.weight - style.weight).abs())
            .map(|f| f.bytes.clone());
        if let Some(bytes) = found {
            let mut raw: *mut FtFaceRec = std::ptr::null_mut();
            let err = unsafe {
                (lib.new_memory_face)(
                    self.ft_lib,
                    bytes.as_ptr(),
                    bytes.len() as c_long,
                    0,
                    &mut raw,
                )
            };
            if err == 0 && !raw.is_null() {
                let idx = self.faces.len();
                self.faces.push(LoadedFace {
                    id: idx as u32,
                    raw,
                    _owned_bytes: Some(bytes),
                    pixel_size: 0,
                });
                self.by_spec.insert(spec, idx);
                return Some(idx);
            }
        }

        let family = family_for(style.face);
        let path = resolve_font_path(self.fc_cfg, family, style.weight, style.italic, None)
            .or_else(|| resolve_font_path(self.fc_cfg, "sans-serif", 400, false, None))?;
        let idx = self.load_path_face(path)?;
        self.by_spec.insert(spec, idx);
        Some(idx)
    }

    fn fallback_for(&mut self, style: Style, ch: char) -> Option<(usize, u32)> {
        let spec = Self::spec_of(style);
        let key = (spec, ch);
        let idx = if let Some(&cached) = self.fallbacks.get(&key) {
            cached?
        } else {
            if self.fallbacks.len() >= 2048 {
                self.fallbacks.clear();
            }
            let family = family_for(style.face);
            let found = resolve_font_path(self.fc_cfg, family, style.weight, style.italic, Some(ch))
                .and_then(|path| self.load_path_face(path));
            self.fallbacks.insert(key, found);
            found?
        };
        let lib = ft().ok()?;
        let gid = unsafe { (lib.get_char_index)(self.faces[idx].raw, ch as c_ulong) };
        (gid != 0).then_some((idx, gid))
    }

    fn set_size(&mut self, idx: usize, size_px: u32) -> bool {
        let size_px = size_px.max(1);
        let entry = &mut self.faces[idx];
        if entry.pixel_size == size_px {
            return true;
        }
        let Ok(lib) = ft() else { return false };
        if unsafe { (lib.set_pixel_sizes)(entry.raw, 0, size_px) } == 0 {
            entry.pixel_size = size_px;
            true
        } else {
            false
        }
    }

    fn line_metrics(&self, idx: usize, size_px: i32) -> (i32, i32) {
        let face = self.faces[idx].raw;
        unsafe {
            let size = (*face).size;
            if size.is_null() {
                return (size_px, size_px.max(1));
            }
            let m = &(*size).metrics;
            let asc = ((m.ascender + 32) >> 6) as i32;
            let desc = ((-m.descender + 32) >> 6) as i32;
            let h = ((m.height + 32) >> 6) as i32;
            (asc.max(1), h.max(asc + desc).max(size_px).max(1))
        }
    }
}

fn pack_key(face_id: u32, size_px: u32, glyph_index: u32) -> GlyphKey {
    let bits = ((face_id as u128) << 64) | ((size_px as u128) << 32) | (glyph_index as u128);
    GlyphKey(bits)
}

fn unpack_key(key: GlyphKey) -> (usize, u32, u32) {
    let face_id = ((key.0 >> 64) & 0xFFFF_FFFF) as usize;
    let size_px = ((key.0 >> 32) & 0xFFFF_FFFF) as u32;
    let glyph_index = (key.0 & 0xFFFF_FFFF) as u32;
    (face_id, size_px, glyph_index)
}

impl FreeTypeEngine {
    fn shape(&mut self, text: &str, style: Style, mut out: Option<&mut Vec<GlyphOut>>) -> io::Result<(i32, i32)> {
        let size_px = self.scaled_size(style.size);
        let Some(idx) = self.face_for(style) else {
            return Ok((0, size_px as i32));
        };
        if !self.set_size(idx, size_px) {
            return Ok((0, size_px as i32));
        }
        let (asc, line_h) = self.line_metrics(idx, size_px as i32);
        let lib = ft()?;
        let spacing = (style.letter_spacing * self.scale * 64.0).round() as i64;
        let mut pen_x: i64 = 0;
        let mut prev: Option<(usize, u32)> = None;
        for ch in text.chars() {
            let primary_face = self.faces[idx].raw;
            let mut use_idx = idx;
            let mut gid = unsafe { (lib.get_char_index)(primary_face, ch as c_ulong) };
            if gid == 0 && !ch.is_whitespace() {
                if let Some((fb_idx, fb_gid)) = self.fallback_for(style, ch) {
                    if self.set_size(fb_idx, size_px) {
                        use_idx = fb_idx;
                        gid = fb_gid;
                    }
                }
            }
            let face = self.faces[use_idx].raw;
            let face_id = self.faces[use_idx].id;
            if let Some((prev_idx, prev_gid)) = prev {
                if prev_idx == use_idx && prev_gid != 0 && gid != 0 {
                    let mut kern = FtVector::default();
                    if unsafe { (lib.get_kerning)(face, prev_gid, gid, FT_KERNING_DEFAULT, &mut kern) } == 0 {
                        pen_x += kern.x as i64;
                    }
                }
            }
            if unsafe { (lib.load_glyph)(face, gid, FT_LOAD_DEFAULT) } == 0 {
                let slot = unsafe { (*face).glyph };
                if !slot.is_null() {
                    if let Some(glyphs) = out.as_deref_mut() {
                        if !ch.is_whitespace() {
                            glyphs.push(GlyphOut::Glyph {
                                key: pack_key(face_id, size_px, gid),
                                x: ((pen_x + 32) >> 6) as i32,
                                y: asc,
                            });
                        }
                    }
                    pen_x += unsafe { (*slot).advance.x } as i64 + spacing;
                }
            }
            prev = Some((use_idx, gid));
        }
        let width = ((pen_x + 32) >> 6).max(0) as i32;
        if let Some(glyphs) = out {
            if style.strike && pen_x > 0 {
                glyphs.push(GlyphOut::Rect(Rect {
                    x: 0,
                    y: (asc * 2 / 3).max(1),
                    w: width,
                    h: (size_px as i32 / 14).max(1),
                }));
            }
        }
        Ok((width, line_h))
    }
}

impl Engine for FreeTypeEngine {
    fn fonts_changed(&mut self, scale: f32) {
        self.scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        self.by_spec.clear();
        self.fallbacks.clear();
    }

    fn underline(&mut self, style: Style) -> Option<(i32, i32)> {
        let size_px = self.scaled_size(style.size);
        let idx = self.face_for(style)?;
        if !self.set_size(idx, size_px) {
            return None;
        }
        let (asc, _) = self.line_metrics(idx, size_px as i32);
        let face = self.faces[idx].raw;
        unsafe {
            let size = (*face).size;
            if size.is_null() || ((*face).underline_position == 0 && (*face).underline_thickness == 0) {
                return None;
            }
            let y_scale = (*size).metrics.y_scale as i64;
            let mul = |v: i16| ((((v as i64 * y_scale) >> 16) + 32) >> 6) as i32;
            let thick = mul((*face).underline_thickness).max(1);
            let pos = mul((*face).underline_position);
            let top = (asc - pos - thick / 2).max(1);
            Some((top, thick))
        }
    }

    fn measure(&mut self, text: &str, style: Style) -> (i32, i32) {
        self.shape(text, style, None).unwrap_or((0, self.scaled_size(style.size) as i32))
    }

    fn layout(&mut self, text: &str, style: Style, out: &mut Vec<GlyphOut>) -> io::Result<()> {
        self.shape(text, style, Some(out)).map(|_| ())
    }

    fn rasterize(&mut self, key: GlyphKey) -> Option<Mask> {
        let (idx, size_px, gid) = unpack_key(key);
        if idx >= self.faces.len() || !self.set_size(idx, size_px) {
            return None;
        }
        let lib = ft().ok()?;
        let face = self.faces[idx].raw;
        let rendered = unsafe { (lib.load_glyph)(face, gid, FT_LOAD_TARGET_LCD) == 0 }
            && {
                let slot = unsafe { (*face).glyph };
                !slot.is_null() && unsafe { (lib.render_glyph)(slot, FT_RENDER_MODE_LCD) == 0 }
            };
        if !rendered {
            if unsafe { (lib.load_glyph)(face, gid, FT_LOAD_DEFAULT) } != 0 {
                return None;
            }
            let slot = unsafe { (*face).glyph };
            if slot.is_null() || unsafe { (lib.render_glyph)(slot, FT_RENDER_MODE_NORMAL) } != 0 {
                return None;
            }
        }
        let slot = unsafe { &*(*face).glyph };
        let bmp = &slot.bitmap;
        if bmp.rows == 0 || bmp.width == 0 || bmp.buffer.is_null() {
            return None;
        }
        let lcd = match bmp.pixel_mode {
            FT_PIXEL_MODE_LCD if bmp.width >= 3 => true,
            FT_PIXEL_MODE_GRAY => false,
            _ => return None,
        };
        let pitch = bmp.pitch.unsigned_abs() as usize;
        let rows = bmp.rows as usize;
        let w = if lcd { (bmp.width / 3) as usize } else { bmp.width as usize };
        let mut pixels = vec![0u32; w * rows];
        for y in 0..rows {
            let src_y = if bmp.pitch >= 0 { y } else { rows - 1 - y };
            let row_ptr = unsafe { bmp.buffer.add(src_y * pitch) };
            for x in 0..w {
                pixels[y * w + x] = if lcd {
                    let r = unsafe { *row_ptr.add(x * 3) } as u32;
                    let g = unsafe { *row_ptr.add(x * 3 + 1) } as u32;
                    let b = unsafe { *row_ptr.add(x * 3 + 2) } as u32;
                    let a = (r + g + b + 1) / 3;
                    (a << 24) | (r << 16) | (g << 8) | b
                } else {
                    unsafe { *row_ptr.add(x) as u32 * 0x0101_0101 }
                };
            }
        }
        Some(Mask {
            left: slot.bitmap_left,
            top: -slot.bitmap_top,
            width: w as u32,
            height: rows as u32,
            pixels,
        })
    }
}

/// Factory for `Plugins::text(vitreo_freetype::engine)`.
pub fn engine() -> io::Result<Box<dyn Engine>> {
    Ok(Box::new(FreeTypeEngine::new()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_lays_out_and_rasterizes_system_font() {
        let mut eng = engine().expect("FreeType + Fontconfig engine");
        let style = Style {
            face: Face::Ui,
            size: 16,
            weight: 400,
            italic: false,
            strike: true,
            letter_spacing: 0.0,
        };
        let (w, h) = eng.measure("Hello vitreo!", style);
        assert!(w > 40 && w < 200, "unexpected measured width: {w}");
        assert!(h >= 16 && h < 36, "unexpected measured height: {h}");

        let mut items = Vec::new();
        eng.layout("Hello", style, &mut items).unwrap();
        let glyphs: Vec<_> = items
            .iter()
            .filter_map(|item| match *item {
                GlyphOut::Glyph { key, x, y } => Some((key, x, y)),
                GlyphOut::Rect(_) => None,
            })
            .collect();
        assert_eq!(glyphs.len(), 5);
        assert!(items.iter().any(|item| matches!(item, GlyphOut::Rect(_))));

        let mask = eng.rasterize(glyphs[0].0).expect("rasterized 'H'");
        assert!(mask.width > 0 && mask.height > 0);
        assert_eq!(mask.pixels.len(), (mask.width * mask.height) as usize);
        assert!(mask.pixels.iter().any(|&p| p != 0));
    }

    #[test]
    fn scale_and_underline_metrics_follow_fonts_changed() {
        let mut eng = engine().expect("FreeType + Fontconfig engine");
        let style = Style {
            face: Face::Ui,
            size: 16,
            weight: 400,
            italic: false,
            strike: false,
            letter_spacing: 0.0,
        };
        let (w1, h1) = eng.measure("Hello vitreo", style);
        let (u1_top, u1_thick) = eng.underline(style).expect("font reports underline metrics");
        assert!(u1_top > 0 && u1_top <= h1 + 4, "underline top {u1_top} for height {h1}");
        assert!(u1_thick >= 1);

        eng.fonts_changed(2.0);
        let (w2, h2) = eng.measure("Hello vitreo", style);
        let (u2_top, u2_thick) = eng.underline(style).expect("scaled underline metrics");
        assert!(w2 >= (w1 as f32 * 1.8) as i32 && w2 <= (w1 as f32 * 2.2) as i32, "w1={w1} w2={w2}");
        assert!(h2 >= (h1 as f32 * 1.7) as i32, "h1={h1} h2={h2}");
        assert!(u2_top > u1_top && u2_thick >= u1_thick);
    }
}
