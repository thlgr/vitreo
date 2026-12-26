use vitreo_core::com::{method, wide, ComPtr as Com, Guid, IID_IUNKNOWN};
use vitreo_core::idhash::IdMap;
use vitreo_core::render::LcdParams;
use vitreo_core::{Face, Rect};
use std::collections::HashMap;
use std::ffi::c_void;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

#[repr(C)]
struct GlyphOffset {
    advance: f32,
    ascender: f32,
}

#[repr(C)]
struct GlyphRun {
    face: *mut c_void,
    em: f32,
    count: u32,
    indices: *const u16,
    advances: *const f32,
    offsets: *const GlyphOffset,
    sideways: i32,
    bidi: u32,
}

#[repr(C)]
struct Strikethrough {
    width: f32,
    thickness: f32,
    offset: f32,
}

#[repr(C)]
struct Bounds {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct TextMetrics {
    left: f32,
    top: f32,
    width: f32,
    width_including_trailing_whitespace: f32,
    height: f32,
    layout_width: f32,
    layout_height: f32,
    max_bidi_reordering_depth: u32,
    line_count: u32,
}

#[repr(C)]
struct TextRange {
    start: u32,
    length: u32,
}

fn com_result(ptr: *mut c_void, hr: i32, label: &str) -> Result<Com, String> {
    if hr < 0 {
        Err(format!("{label} failed: 0x{:08x}", hr as u32))
    } else {
        Com::new(ptr).ok_or_else(|| format!("{label} returned a null interface"))
    }
}

const IID_DWRITE_FACTORY: Guid = Guid::new(0xb859ee5a, 0xd838, 0x4b5b, [0xa2, 0xe8, 0x1a, 0xdc, 0x7d, 0x93, 0xdb, 0x48]);
const IID_DWRITE_FACTORY3: Guid = Guid::new(0x9a1b41c3, 0xd3bb, 0x466a, [0x87, 0xfc, 0xfe, 0x67, 0x55, 0x6a, 0x3b, 0x65]);
const IID_DWRITE_RENDERING_PARAMS1: Guid = Guid::new(0x94413cf4, 0xa6fc, 0x4248, [0x8b, 0x50, 0x66, 0x74, 0x34, 0x8f, 0xca, 0xd3]);
const IID_TEXT_LAYOUT1: Guid = Guid::new(0x9064d822, 0x80a7, 0x465c, [0xa9, 0x86, 0xdf, 0x65, 0xf7, 0x8b, 0x8f, 0xeb]);
const IID_PIXEL_SNAPPING: Guid = Guid::new(0xeaf3a2da, 0xecf4, 0x4d24, [0xb6, 0x44, 0xb3, 0x4f, 0x68, 0x42, 0x02, 0x4b]);
const IID_TEXT_RENDERER: Guid = Guid::new(0xef8a8135, 0x5cc6, 0x45fe, [0x88, 0x25, 0xc5, 0xa0, 0x72, 0x4e, 0xb8, 0x19]);

#[link(name = "dwrite")]
extern "system" {
    fn DWriteCreateFactory(factory_type: u32, iid: *const Guid, factory: *mut *mut c_void) -> i32;
}

// Content-addressed temp file for DirectWrite; persists across runs so crashes leave no orphans.
fn font_file(ext: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hash);
    let path = std::env::temp_dir().join(format!("vitreo-font-{:x}-{:016x}.{ext}", bytes.len(), hash.finish()));
    let holds = || std::fs::read(&path).is_ok_and(|found| found == bytes);
    if holds() {
        return Ok(path);
    }
    // Under another name first, so that a start next to this one never reads half a file.
    let part = path.with_extension(format!("{}-{}.part", std::process::id(), FONT_ID.fetch_add(1, Ordering::Relaxed)));
    let moved = std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, &path));
    if let Err(error) = moved {
        let _ = std::fs::remove_file(&part);
        // Another start may have put it there meanwhile, and hold it open.
        if !holds() {
            return Err(error);
        }
    }
    Ok(path)
}

static FONT_FILES: OnceLock<Mutex<HashMap<u64, Arc<PathBuf>>>> = OnceLock::new();
static FONT_ID: AtomicU64 = AtomicU64::new(1);
static FONT_REVISION: AtomicU64 = AtomicU64::new(0);

fn font_files() -> &'static Mutex<HashMap<u64, Arc<PathBuf>>> {
    FONT_FILES.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn register_private_font(path: &str, bytes: &[u8]) -> std::io::Result<u64> {
    let id = FONT_ID.fetch_add(1, Ordering::Relaxed);
    let ext = Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .filter(|ext| !ext.is_empty())
        .unwrap_or("font");
    let file = Arc::new(font_file(ext, bytes)?);
    font_files().lock().unwrap().insert(id, file);
    FONT_REVISION.fetch_add(1, Ordering::Release);
    Ok(id)
}

pub(crate) fn unregister_private_font(id: u64) {
    if font_files().lock().unwrap().remove(&id).is_some() {
        FONT_REVISION.fetch_add(1, Ordering::Release);
    }
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct FormatKey {
    size: i32,
    weight: i32,
    italic: bool,
    face: Face,
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct LayoutGroupKey {
    format: FormatKey,
    strike: bool,
    spacing: u32,
}

type LayoutCache = IdMap<LayoutGroupKey, IdMap<String, LayoutEntry>>;

struct LayoutEntry {
    glyphs: Box<[GlyphOut]>,
    width: i32,
    height: i32,
}

pub(crate) use vitreo_core::text::{GlyphKey, GlyphOut, Mask};

const LOCALE_EN_US: [u16; 6] = [b'e' as u16, b'n' as u16, b'-' as u16, b'u' as u16, b's' as u16, 0];

pub(crate) struct TextRenderer {
    dwrite_factory: Com,
    dwrite_factory3: Option<Com>,
    blend: LcdParams,
    cleartype: bool,
    bgr: bool,
    faces: IdMap<usize, Com>,
    formats: IdMap<FormatKey, Com>,
    underlines: IdMap<FormatKey, (i32, i32)>,
    layouts: [LayoutCache; 2],
    layout_gen: usize,
    layout_count: usize,
    font_collection: Option<Com>,
    font_files: Vec<Arc<PathBuf>>,
    font_revision: u64,
    scale: f32,
}

// DirectWrite alpha-correction coefficients for display gamma 1.0..=2.2.
const GAMMA_RATIOS: [[f32; 4]; 13] = [
    [0.0, 0.0, 0.0, 0.0],
    [0.0166, -0.0807, 0.2227, -0.0751],
    [0.0350, -0.1760, 0.4325, -0.1370],
    [0.0543, -0.2821, 0.6302, -0.1876],
    [0.0739, -0.3963, 0.8167, -0.2287],
    [0.0933, -0.5161, 0.9926, -0.2616],
    [0.1121, -0.6395, 1.1588, -0.2877],
    [0.1300, -0.7649, 1.3159, -0.3080],
    [0.1469, -0.8911, 1.4644, -0.3234],
    [0.1627, -1.0170, 1.6051, -0.3347],
    [0.1773, -1.1420, 1.7385, -0.3426],
    [0.1908, -1.2652, 1.8650, -0.3476],
    [0.2031, -1.3864, 1.9851, -0.3501],
];

struct Collector<'a> {
    faces: &'a mut IdMap<usize, Com>,
    out: &'a mut Vec<GlyphOut>,
}

#[repr(C)]
struct RendererVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    snapping_disabled: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i32) -> i32,
    transform: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut [f32; 6]) -> i32,
    pixels_per_dip: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut f32) -> i32,
    glyph_run: unsafe extern "system" fn(*mut c_void, *mut c_void, f32, f32, u32, *const GlyphRun, *const c_void, *mut c_void) -> i32,
    underline: unsafe extern "system" fn(*mut c_void, *mut c_void, f32, f32, *const [f32; 4], *mut c_void) -> i32,
    strikethrough: unsafe extern "system" fn(*mut c_void, *mut c_void, f32, f32, *const Strikethrough, *mut c_void) -> i32,
    inline_object: unsafe extern "system" fn(*mut c_void, *mut c_void, f32, f32, *mut c_void, i32, i32, *mut c_void) -> i32,
}

#[repr(C)]
struct Renderer {
    vtbl: &'static RendererVtbl,
}

static RENDERER: Renderer = Renderer { vtbl: &RENDERER_VTBL };

static RENDERER_VTBL: RendererVtbl = RendererVtbl {
    query_interface: renderer_query,
    add_ref: renderer_ref,
    release: renderer_ref,
    snapping_disabled: renderer_snapping,
    transform: renderer_transform,
    pixels_per_dip: renderer_pixels_per_dip,
    glyph_run: renderer_glyph_run,
    underline: renderer_underline,
    strikethrough: renderer_strikethrough,
    inline_object: renderer_inline_object,
};

unsafe extern "system" fn renderer_query(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> i32 {
    let iid = *iid;
    if iid == IID_IUNKNOWN || iid == IID_PIXEL_SNAPPING || iid == IID_TEXT_RENDERER {
        *out = this;
        0
    } else {
        *out = std::ptr::null_mut();
        0x8000_4002u32 as i32
    }
}

unsafe extern "system" fn renderer_ref(_: *mut c_void) -> u32 {
    1
}

unsafe extern "system" fn renderer_snapping(_: *mut c_void, _: *mut c_void, disabled: *mut i32) -> i32 {
    *disabled = 0;
    0
}

unsafe extern "system" fn renderer_transform(_: *mut c_void, _: *mut c_void, matrix: *mut [f32; 6]) -> i32 {
    *matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    0
}

unsafe extern "system" fn renderer_pixels_per_dip(_: *mut c_void, _: *mut c_void, ppd: *mut f32) -> i32 {
    *ppd = 1.0;
    0
}

unsafe extern "system" fn renderer_glyph_run(
    _: *mut c_void,
    context: *mut c_void,
    x: f32,
    y: f32,
    measuring: u32,
    run: *const GlyphRun,
    _: *const c_void,
    _: *mut c_void,
) -> i32 {
    let collector = &mut *(context as *mut Collector);
    let run = &*run;
    if run.count == 0 || run.face.is_null() {
        return 0;
    }
    let face = run.face as usize;
    if !collector.faces.contains_key(&face) {
        if let Some(com) = Com::retain(run.face) {
            collector.faces.insert(face, com);
        }
    }
    let em = run.em.to_bits();
    // Match Chromium/Skia (`SkScalerContext_DW`): natural-symmetric rendering across sizes.
    let mode: u8 = 5;
    let _ = measuring;
    let indices = std::slice::from_raw_parts(run.indices, run.count as usize);
    let advances = (!run.advances.is_null()).then(|| std::slice::from_raw_parts(run.advances, run.count as usize));
    let offsets = (!run.offsets.is_null()).then(|| std::slice::from_raw_parts(run.offsets, run.count as usize));
    let rtl = run.bidi & 1 == 1;
    let mut pen = x;
    for (i, &index) in indices.iter().enumerate() {
        let advance = advances.map_or(0.0, |a| a[i]);
        if rtl { pen -= advance; }
        let offset = offsets.map_or((0.0, 0.0), |o| (o[i].advance, o[i].ascender));
        let gx = pen + if rtl { -offset.0 } else { offset.0 };
        let gy = y - offset.1;
        let quarters = (gx * 4.0).round() as i32;
        let bin = quarters.rem_euclid(4) as u8;
        collector.out.push(GlyphOut::Glyph {
            key: GlyphKey((face as u128) << 56 | (em as u128) << 24 | (index as u128) << 8 | (mode | bin << 4) as u128),
            x: quarters.div_euclid(4),
            y: gy.round() as i32,
        });
        if !rtl { pen += advance; }
    }
    0
}

unsafe extern "system" fn renderer_underline(_: *mut c_void, context: *mut c_void, x: f32, y: f32, line: *const [f32; 4], _: *mut c_void) -> i32 {
    let collector = &mut *(context as *mut Collector);
    let [width, thickness, offset, _] = *line;
    push_line(collector, x, y, width, thickness, offset);
    0
}

unsafe extern "system" fn renderer_strikethrough(_: *mut c_void, context: *mut c_void, x: f32, y: f32, line: *const Strikethrough, _: *mut c_void) -> i32 {
    let collector = &mut *(context as *mut Collector);
    let line = &*line;
    push_line(collector, x, y, line.width, line.thickness, line.offset);
    0
}

fn push_line(collector: &mut Collector, x: f32, y: f32, width: f32, thickness: f32, offset: f32) {
    let top = (y + offset).round() as i32;
    collector.out.push(GlyphOut::Rect(Rect {
        x: x.round() as i32,
        y: top,
        w: width.round().max(1.0) as i32,
        h: thickness.round().max(1.0) as i32,
    }));
}

unsafe extern "system" fn renderer_inline_object(_: *mut c_void, _: *mut c_void, _: f32, _: f32, _: *mut c_void, _: i32, _: i32, _: *mut c_void) -> i32 {
    0x8000_4001u32 as i32
}

impl TextRenderer {
    pub(crate) fn new() -> Result<Self, String> {
        let mut dwrite_factory_ptr = std::ptr::null_mut();
        let hr = unsafe { DWriteCreateFactory(0, &IID_DWRITE_FACTORY, &mut dwrite_factory_ptr) };
        let dwrite_factory = com_result(dwrite_factory_ptr, hr, "DWriteCreateFactory")?;
        let dwrite_factory3 = unsafe { dwrite_factory.query(&IID_DWRITE_FACTORY3) };
        let create_params: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            unsafe { method(dwrite_factory.as_ptr(), 10) };
        let mut params_ptr = std::ptr::null_mut();
        let hr = unsafe { create_params(dwrite_factory.as_ptr(), &mut params_ptr) };
        let rendering_params = com_result(params_ptr, hr, "IDWriteFactory::CreateRenderingParams")?;
        let (blend, cleartype, bgr) = unsafe {
            let gamma: unsafe extern "system" fn(*mut c_void) -> f32 = method(rendering_params.as_ptr(), 3);
            let contrast: unsafe extern "system" fn(*mut c_void) -> f32 = method(rendering_params.as_ptr(), 4);
            let ct_level: unsafe extern "system" fn(*mut c_void) -> f32 = method(rendering_params.as_ptr(), 5);
            let geometry: unsafe extern "system" fn(*mut c_void) -> u32 = method(rendering_params.as_ptr(), 6);
            let gamma = gamma(rendering_params.as_ptr());
            let index = ((gamma - 1.0) * 10.0).round().clamp(0.0, 12.0) as usize;
            let contrast = contrast(rendering_params.as_ptr()).max(0.0);
            let level = ct_level(rendering_params.as_ptr()).clamp(0.0, 1.0);
            let geom = geometry(rendering_params.as_ptr());
            let gray_contrast = rendering_params
                .query(&IID_DWRITE_RENDERING_PARAMS1)
                .map_or(contrast, |p1| {
                    let gray_c: unsafe extern "system" fn(*mut c_void) -> f32 = method(p1.as_ptr(), 8);
                    gray_c(p1.as_ptr()).max(0.0)
                });
            let cleartype = level > 0.0 && geom != 0;
            let bgr = geom == 2;
            (
                LcdParams {
                    gamma_ratios: GAMMA_RATIOS[index],
                    contrast,
                    gray_contrast,
                    level: if cleartype { level } else { 0.0 },
                },
                cleartype,
                bgr,
            )
        };
        Ok(Self {
            dwrite_factory,
            dwrite_factory3,
            blend,
            cleartype,
            bgr,
            faces: IdMap::default(),
            formats: IdMap::default(),
            underlines: IdMap::default(),
            layouts: [LayoutCache::default(), LayoutCache::default()],
            layout_gen: 0,
            layout_count: 0,
            font_collection: None,
            font_files: Vec::new(),
            font_revision: u64::MAX,
            scale: 1.0,
        })
    }

    pub(crate) fn rasterize(&self, key: GlyphKey) -> Option<Mask> {
        let face = self.faces.get(&((key.0 >> 56) as usize))?;
        let em = f32::from_bits((key.0 >> 24) as u32);
        let index = (key.0 >> 8) as u16;
        let mode = key.0 as u8 & 0x0f;
        let origin = f32::from((key.0 as u8 >> 4) & 0x03) / 4.0;
        let advance = 0.0f32;
        let offset = GlyphOffset { advance: 0.0, ascender: 0.0 };
        let run = GlyphRun {
            face: face.as_ptr(),
            em,
            count: 1,
            indices: &index,
            advances: &advance,
            offsets: &offset,
            sideways: 0,
            bidi: 0,
        };
        let mut ptr = std::ptr::null_mut();
        // Match Chromium/Skia: ClearType 3x1 subpixel AA when enabled by the system,
        // grayscale AA when ClearType is disabled.
        let aa_mode: u32 = if self.cleartype { 0 } else { 1 };
        let (hr, gray) = match &self.dwrite_factory3 {
            Some(factory) => unsafe {
                let create: unsafe extern "system" fn(*mut c_void, *const GlyphRun, *const c_void, u32, u32, u32, u32, f32, f32, *mut *mut c_void) -> i32 =
                    method(factory.as_ptr(), 30);
                (create(factory.as_ptr(), &run, std::ptr::null(), mode as u32, 0, 0, aa_mode, origin, 0.0, &mut ptr), !self.cleartype)
            },
            None => unsafe {
                let create: unsafe extern "system" fn(*mut c_void, *const GlyphRun, f32, *const c_void, u32, u32, f32, f32, *mut *mut c_void) -> i32 =
                    method(self.dwrite_factory.as_ptr(), 23);
                (create(self.dwrite_factory.as_ptr(), &run, 1.0, std::ptr::null(), mode as u32, 0, origin, 0.0, &mut ptr), false)
            },
        };
        let analysis = com_result(ptr, hr, "IDWriteFactory::CreateGlyphRunAnalysis").ok()?;
        let texture_type = if gray || mode == 1 { 0 } else { 1 };
        let bounds_of: unsafe extern "system" fn(*mut c_void, u32, *mut Bounds) -> i32 = unsafe { method(analysis.as_ptr(), 3) };
        let mut bounds = Bounds { left: 0, top: 0, right: 0, bottom: 0 };
        if unsafe { bounds_of(analysis.as_ptr(), texture_type, &mut bounds) } < 0 {
            return None;
        }
        let width = (bounds.right - bounds.left).max(0) as u32;
        let height = (bounds.bottom - bounds.top).max(0) as u32;
        if width == 0 || height == 0 {
            return Some(Mask { left: 0, top: 0, width: 0, height: 0, pixels: Vec::new() });
        }
        let channels = if texture_type == 0 { 1 } else { 3 };
        let mut coverage = vec![0u8; (width * height) as usize * channels];
        let texture: unsafe extern "system" fn(*mut c_void, u32, *const Bounds, *mut u8, u32) -> i32 = unsafe { method(analysis.as_ptr(), 4) };
        if unsafe { texture(analysis.as_ptr(), texture_type, &bounds, coverage.as_mut_ptr(), coverage.len() as u32) } < 0 {
            return None;
        }
        let pixels = if channels == 1 {
            coverage.iter().map(|&a| a as u32 * 0x0101_0101).collect()
        } else {
            let bgr = self.bgr;
            coverage
                .chunks_exact(3)
                .map(|c| {
                    let (r, g, b) = if bgr { (c[2], c[1], c[0]) } else { (c[0], c[1], c[2]) };
                    let a = r.max(g).max(b);
                    (a as u32) << 24 | (r as u32) << 16 | (g as u32) << 8 | b as u32
                })
                .collect()
        };
        Some(Mask { left: bounds.left, top: bounds.top, width, height, pixels })
    }

    fn with_layout<R>(&mut self, text: &str, style: vitreo_core::text::Style, f: impl FnOnce(&LayoutEntry) -> R) -> Result<R, String> {
        vitreo_core::memtag("text-cache", || self.cache_layout(text, style, f))
    }

    fn cache_layout<R>(&mut self, text: &str, style: vitreo_core::text::Style, f: impl FnOnce(&LayoutEntry) -> R) -> Result<R, String> {
        let format = FormatKey {
            size: style.size,
            weight: style.weight,
            italic: style.italic,
            face: style.face,
        };
        let key = LayoutGroupKey {
            format: format.clone(),
            strike: style.strike,
            spacing: style.letter_spacing.to_bits(),
        };
        self.ensure_font_collection()?;
        if let Some(entry) = self.layouts[self.layout_gen].get(&key).and_then(|m| m.get(text)) {
            return Ok(f(entry));
        }
        // Two-generation cache: promotes hits from the older gen so clearing doesn't evict hot strings.
        let promoted = self.layouts[self.layout_gen ^ 1].get_mut(&key).and_then(|m| m.remove(text));
        if self.layout_count >= 4096 {
            self.layout_gen ^= 1;
            self.layouts[self.layout_gen].clear();
            self.layout_count = 0;
        }
        let entry = match promoted {
            Some(entry) => entry,
            None => self.shape_layout(text, &format, style.strike, false, style.letter_spacing)?,
        };
        self.layout_count += 1;
        let stored = self.layouts[self.layout_gen].entry(key).or_default().entry(text.to_owned()).or_insert(entry);
        Ok(f(stored))
    }

    fn underline_of(&mut self, format: FormatKey) -> Option<(i32, i32)> {
        if let Some(found) = self.underlines.get(&format) {
            return Some(*found);
        }
        self.ensure_font_collection().ok()?;
        let entry = self.shape_layout("x", &format, false, true, 0.0).ok()?;
        let found = entry.glyphs.iter().find_map(|g| match g {
            GlyphOut::Rect(r) => Some((r.y, r.h.max(1))),
            _ => None,
        })?;
        self.underlines.insert(format, found);
        Some(found)
    }

    fn shape_layout(&mut self, text: &str, format: &FormatKey, strike: bool, underline: bool, spacing: f32) -> Result<LayoutEntry, String> {
        vitreo_core::stats::work::add(vitreo_core::stats::work::SHAPED, 1);
        let format_ptr = self.ensure_format(format)?;
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let utf16_len = utf16.len() as u32;
        let create_layout: unsafe extern "system" fn(
            *mut c_void, *const u16, u32, *mut c_void, f32, f32, *mut *mut c_void,
        ) -> i32 = unsafe { method(self.dwrite_factory.as_ptr(), 18) };
        let mut layout_ptr = std::ptr::null_mut();
        let hr = unsafe {
            create_layout(
                self.dwrite_factory.as_ptr(),
                utf16.as_ptr(),
                utf16_len,
                format_ptr,
                1_000_000.0,
                1_000_000.0,
                &mut layout_ptr,
            )
        };
        let layout = com_result(layout_ptr, hr, "IDWriteFactory::CreateTextLayout")?;
        let set_wrap: unsafe extern "system" fn(*mut c_void, u32) -> i32 = unsafe { method(layout.as_ptr(), 5) };
        let set_strike: unsafe extern "system" fn(*mut c_void, i32, TextRange) -> i32 =
            unsafe { method(layout.as_ptr(), 37) };
        unsafe {
            let _ = set_wrap(layout.as_ptr(), 1);
            if strike && utf16_len > 0 {
                let _ = set_strike(layout.as_ptr(), 1, TextRange { start: 0, length: utf16_len });
            }
            if underline && utf16_len > 0 {
                let set_underline: unsafe extern "system" fn(*mut c_void, i32, TextRange) -> i32 = method(layout.as_ptr(), 36);
                let _ = set_underline(layout.as_ptr(), 1, TextRange { start: 0, length: utf16_len });
            }
            // IDWriteTextLayout1::SetCharacterSpacing: trailing space after every cluster.
            if spacing != 0.0 && utf16_len > 0 {
                if let Some(layout1) = layout.query(&IID_TEXT_LAYOUT1) {
                    let set_spacing: unsafe extern "system" fn(*mut c_void, f32, f32, f32, TextRange) -> i32 =
                        method(layout1.as_ptr(), 69);
                    let _ = set_spacing(layout1.as_ptr(), 0.0, spacing * self.scale, 0.0, TextRange { start: 0, length: utf16_len });
                }
            }
        }
        let get_metrics: unsafe extern "system" fn(*mut c_void, *mut TextMetrics) -> i32 =
            unsafe { method(layout.as_ptr(), 60) };
        let mut metrics = TextMetrics {
            left: 0.0,
            top: 0.0,
            width: 0.0,
            width_including_trailing_whitespace: 0.0,
            height: 0.0,
            layout_width: 0.0,
            layout_height: 0.0,
            max_bidi_reordering_depth: 0,
            line_count: 0,
        };
        let hr = unsafe { get_metrics(layout.as_ptr(), &mut metrics) };
        if hr < 0 {
            return Err(format!("IDWriteTextLayout::GetMetrics failed: 0x{:08x}", hr as u32));
        }
        let mut glyphs = Vec::new();
        let mut collector = Collector {
            faces: &mut self.faces,
            out: &mut glyphs,
        };
        let draw: unsafe extern "system" fn(*mut c_void, *mut c_void, *const Renderer, f32, f32) -> i32 =
            unsafe { method(layout.as_ptr(), 58) };
        let hr = unsafe {
            draw(layout.as_ptr(), (&mut collector as *mut Collector).cast(), &RENDERER, 0.0, 0.0)
        };
        if hr < 0 {
            return Err(format!("IDWriteTextLayout::Draw failed: 0x{:08x}", hr as u32));
        }
        Ok(LayoutEntry {
            glyphs: glyphs.into_boxed_slice(),
            width: metrics.width_including_trailing_whitespace.ceil().max(0.0) as i32,
            height: metrics.height.ceil().max(0.0) as i32,
        })
    }

    fn ensure_format(&mut self, key: &FormatKey) -> Result<*mut c_void, String> {
        if let Some(format) = self.formats.get(key) {
            return Ok(format.as_ptr());
        }
        if self.formats.len() >= 512 {
            self.formats.clear();
        }
        let family = wide(key.face.name());
        let collection = self.collection_of(&family, key);
        let create_format: unsafe extern "system" fn(
            *mut c_void, *const u16, *mut c_void, u32, u32, u32, f32, *const u16, *mut *mut c_void,
        ) -> i32 = unsafe { method(self.dwrite_factory.as_ptr(), 15) };
        let mut format_ptr = std::ptr::null_mut();
        let hr = unsafe {
            create_format(
                self.dwrite_factory.as_ptr(),
                family.as_ptr(),
                collection,
                key.weight.clamp(1, 999) as u32,
                if key.italic { 2 } else { 0 },
                5,
                key.size.max(1) as f32 * self.scale,
                LOCALE_EN_US.as_ptr(),
                &mut format_ptr,
            )
        };
        let format = com_result(format_ptr, hr, "IDWriteFactory::CreateTextFormat")?;
        let raw = format.as_ptr();
        self.formats.insert(key.clone(), format);
        Ok(raw)
    }

    // Falls back to system collection (null) when the private family lacks the requested weight/slant.
    fn collection_of(&self, family: &[u16], key: &FormatKey) -> *mut c_void {
        let null = std::ptr::null_mut();
        let Some(private) = &self.font_collection else { return null };
        match has_cut(private, family, key) {
            None => null,
            Some(false) if self.system_collection().and_then(|system| has_cut(&system, family, key)) == Some(true) => null,
            Some(_) => private.as_ptr(),
        }
    }

    fn system_collection(&self) -> Option<Com> {
        let get: unsafe extern "system" fn(*mut c_void, *mut *mut c_void, i32) -> i32 =
            unsafe { method(self.dwrite_factory.as_ptr(), 3) };
        let mut ptr = std::ptr::null_mut();
        let hr = unsafe { get(self.dwrite_factory.as_ptr(), &mut ptr, 0) };
        com_result(ptr, hr, "IDWriteFactory::GetSystemFontCollection").ok()
    }

    fn ensure_font_collection(&mut self) -> Result<(), String> {
        let revision = FONT_REVISION.load(Ordering::Acquire);
        if self.font_revision == revision {
            return Ok(());
        }
        let files = font_files().lock().unwrap().values().cloned().collect::<Vec<_>>();
        let mut new_collection = None;
        if !files.is_empty() {
            if let Some(factory3) = &self.dwrite_factory3 {
                new_collection = create_font_collection(factory3.as_ptr(), &files).ok();
            }
        }
        self.layouts = [LayoutCache::default(), LayoutCache::default()];
        self.layout_gen = 0;
        self.layout_count = 0;
        self.formats.clear();
        self.underlines.clear();
        self.font_collection.take();
        self.font_files = files;
        self.font_collection = new_collection;
        self.font_revision = revision;
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn a_font_is_written_once_and_again_when_it_was_damaged() {
    let bytes = format!("not a font, {}", std::process::id()).into_bytes();
    let path = font_file("ttf", &bytes).unwrap();
    let written = |path: &Path| std::fs::metadata(path).unwrap().modified().unwrap();
    let first = written(&path);
    assert_eq!((font_file("ttf", &bytes).unwrap(), written(&path)), (path.clone(), first));
    std::fs::write(&path, b"something else").unwrap();
    assert_eq!(std::fs::read(font_file("ttf", &bytes).unwrap()).unwrap(), bytes);
    std::fs::remove_file(path).unwrap();
}

#[cfg(test)]
#[test]
fn a_private_family_goes_before_the_systems_which_lends_the_cuts_it_lacks() {
    let regular = std::fs::read("C:/Windows/Fonts/consola.ttf").unwrap();
    let id = register_private_font("consola.ttf", &regular).unwrap();
    let mut text = TextRenderer::new().unwrap();
    text.ensure_font_collection().unwrap();
    let private = text.font_collection.as_ref().unwrap().as_ptr();
    let found = |face: &'static str, weight, italic| {
        let key = FormatKey { size: 13, weight, italic, face: Face::Named(face) };
        text.collection_of(&wide(face), &key)
    };
    assert_eq!(found("Consolas", 400, false), private);
    assert!(found("Consolas", 700, false).is_null() && found("Consolas", 400, true).is_null());
    assert_eq!(found("Consolas", 500, false), private, "neither has it");
    assert!(found("Segoe UI", 400, false).is_null());
    unregister_private_font(id);
}

// Returns Some(true) only for an exact, non-simulated weight/slant match; None if family is absent.
fn has_cut(collection: &Com, family: &[u16], key: &FormatKey) -> Option<bool> {
    unsafe {
        let find: unsafe extern "system" fn(*mut c_void, *const u16, *mut u32, *mut i32) -> i32 =
            method(collection.as_ptr(), 5);
        let (mut index, mut exists) = (0, 0);
        if find(collection.as_ptr(), family.as_ptr(), &mut index, &mut exists) < 0 || exists == 0 {
            return None;
        }
        let get_family: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
            method(collection.as_ptr(), 4);
        let mut ptr = std::ptr::null_mut();
        let hr = get_family(collection.as_ptr(), index, &mut ptr);
        let family = com_result(ptr, hr, "IDWriteFontCollection::GetFontFamily").ok()?;
        let matching: unsafe extern "system" fn(*mut c_void, u32, u32, u32, *mut *mut c_void) -> i32 =
            method(family.as_ptr(), 7);
        let weight = key.weight.clamp(1, 999) as u32;
        let mut ptr = std::ptr::null_mut();
        let hr = matching(family.as_ptr(), weight, 5, if key.italic { 2 } else { 0 }, &mut ptr);
        let font = com_result(ptr, hr, "IDWriteFontFamily::GetFirstMatchingFont").ok()?;
        let read = |slot| method::<unsafe extern "system" fn(*mut c_void) -> u32>(font.as_ptr(), slot)(font.as_ptr());
        let (own_weight, style, simulated) = (read(4), read(6), read(10));
        Some(simulated == 0 && own_weight == weight && (style != 0) == key.italic)
    }
}

// Private-only collection: merging system fonts costs ~100 ms.
fn create_font_collection(factory3: *mut c_void, files: &[Arc<PathBuf>]) -> Result<Com, String> {
    unsafe {
        let create_builder: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            method(factory3, 36);
        let mut builder_ptr = std::ptr::null_mut();
        let hr = create_builder(factory3, &mut builder_ptr);
        let builder = com_result(builder_ptr, hr, "IDWriteFactory3::CreateFontSetBuilder")?;
        let add_face: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 =
            method(builder.as_ptr(), 4);
        let mut face_refs = Vec::with_capacity(files.len());
        let create_face_ref: unsafe extern "system" fn(
            *mut c_void, *const u16, *const c_void, u32, u32, *mut *mut c_void,
        ) -> i32 = method(factory3, 34);
        for file in files {
            let path = wide(&file.to_string_lossy());
            let mut face_ref_ptr = std::ptr::null_mut();
            let hr = create_face_ref(factory3, path.as_ptr(), std::ptr::null(), 0, 0, &mut face_ref_ptr);
            let face_ref = com_result(face_ref_ptr, hr, "IDWriteFactory3::CreateFontFaceReference")?;
            if add_face(builder.as_ptr(), face_ref.as_ptr()) >= 0 {
                face_refs.push(face_ref);
            }
        }
        let create_set: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            method(builder.as_ptr(), 6);
        let mut font_set_ptr = std::ptr::null_mut();
        let hr = create_set(builder.as_ptr(), &mut font_set_ptr);
        let font_set = com_result(font_set_ptr, hr, "IDWriteFontSetBuilder::CreateFontSet")?;
        let create_collection: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> i32 =
            method(factory3, 37);
        let mut collection_ptr = std::ptr::null_mut();
        let hr = create_collection(factory3, font_set.as_ptr(), &mut collection_ptr);
        com_result(collection_ptr, hr, "IDWriteFactory3::CreateFontCollectionFromFontSet")
    }
}

impl vitreo_core::text::Engine for TextRenderer {
    fn fonts_changed(&mut self, scale: f32) {
        self.scale = scale;
        self.font_revision = u64::MAX;
    }

    fn measure(&mut self, value: &str, style: vitreo_core::text::Style) -> (i32, i32) {
        let measured = if value.is_empty() { "Ag" } else { value };
        self.with_layout(measured, style, |entry| (if value.is_empty() { 0 } else { entry.width }, entry.height))
            .unwrap_or((0, style.size.max(1)))
    }

    fn layout(&mut self, value: &str, style: vitreo_core::text::Style, out: &mut Vec<GlyphOut>) -> std::io::Result<()> {
        if value.is_empty() {
            return Ok(());
        }
        self.with_layout(value, style, |entry| out.extend_from_slice(&entry.glyphs))
            .map_err(std::io::Error::other)
    }

    fn rasterize(&mut self, key: GlyphKey) -> Option<Mask> {
        TextRenderer::rasterize(self, key)
    }

    fn underline(&mut self, style: vitreo_core::text::Style) -> Option<(i32, i32)> {
        self.underline_of(FormatKey { size: style.size, weight: style.weight, italic: style.italic, face: style.face })
    }

    fn lcd_params(&self) -> LcdParams {
        self.blend
    }
}
