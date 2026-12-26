use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

#[cfg(test)]
use super::Draw;
use super::{
    Backend, Batch, Color, Error, Filter, Format, Frame, Glyph, GlyphKind, Id, LcdParams, Load, Op,
    Pass, Pixels, Rect, Resource, Size, Span, Status, Target, Usage,
};
use crate::element::Rect as ElementRect;
use crate::idhash::{IdMap, IdSet};
use crate::raster::render_rect as to_rect;
use crate::text::{self, Engine, GlyphKey, GlyphOut, Style};
use crate::window::Scoped;

mod atlas;
mod tape;
#[cfg(test)]
mod tests;

pub(crate) use atlas::downscale;
pub(crate) use tape::Tape;
#[cfg(test)]
pub(crate) use tests::{start_for_test, take_images, take_shown};

use atlas::{whole, GlyphPage, GlyphSlot, ImageEntry, PathImage};
use tape::{Taped, Taping, UNCLIPPED};

#[derive(Clone)]
pub(crate) struct Bitmap {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
}

#[derive(Default)]
pub(crate) struct WindowState {
    recorder: RefCell<Option<Recorder>>,
}

const RECORDER: Scoped<RefCell<Option<Recorder>>> = Scoped::new(|window| &window.record.recorder);

static NEXT_WINDOW: AtomicU64 = AtomicU64::new(1);

pub(crate) fn start(backend: &dyn Backend, size: Size, factory: Option<text::Factory>) -> std::io::Result<()> {
    let window = NEXT_WINDOW.fetch_add(1, Ordering::Relaxed).max(1);
    let factory = factory.ok_or_else(|| {
        std::io::Error::other("no text engine: pass Plugins::text, for example vitreo_directwrite::engine")
    })?;
    let text = factory()?;
    let formats = texture_formats(backend).map_err(std::io::Error::other)?;
    let recorder = Recorder::new(window, backend.limits(), size, formats, text);
    RECORDER.with(|slot| *slot.borrow_mut() = Some(recorder));
    Ok(())
}

#[derive(Clone, Copy)]
struct Formats {
    glyph: Format,
    image: Format,
    renderable: Option<Format>,
}

fn texture_formats(backend: &dyn Backend) -> Result<Formats, Error> {
    let sampled = |format| backend.accepts(format, Usage::Sampled);
    let glyph = [Format::LcdRgb8, Format::Mask8, Format::Rgba8, Format::Bgra8]
        .into_iter()
        .find(|format| sampled(*format))
        .ok_or(Error::InvalidArgument(
            "backend must accept a sampled glyph texture format",
        ))?;
    let image = [Format::Bgra8, Format::Rgba8]
        .into_iter()
        .find(|format| sampled(*format))
        .ok_or(Error::InvalidArgument(
            "backend must accept a sampled image texture format",
        ))?;
    let renderable = [Format::Rgba8, Format::Bgra8]
        .into_iter()
        .find(|format| backend.accepts(*format, Usage::RenderAndSample));
    Ok(Formats {
        glyph,
        image,
        renderable,
    })
}

pub(crate) fn rebind(backend: &dyn Backend, size: Size) -> Status {
    let formats = texture_formats(backend)?;
    with(|recorder| recorder.rebind(backend.limits(), size, formats));
    Ok(())
}

pub(crate) fn resize(size: Size) {
    with(|recorder| {
        recorder.size = size;
        recorder.discard();
    });
}

pub(crate) fn stop() {
    RECORDER.with(|slot| slot.borrow_mut().take());
}

pub(crate) fn with<R>(f: impl FnOnce(&mut Recorder) -> R) -> Option<R> {
    RECORDER.with(|slot| slot.borrow_mut().as_mut().map(f))
}

pub(crate) fn seal(rects: &[ElementRect]) {
    with(|recorder| recorder.seal(rects));
}

pub(crate) fn discard() {
    with(Recorder::discard);
}

/// True once when recordings piled up while no frame could be acquired; the host repaints instead.
pub(crate) fn take_overflow() -> bool {
    with(|recorder| std::mem::take(&mut recorder.overflow)).unwrap_or(false)
}

/// Returns the scrolled regions the backend could not move. The host repaints them.
pub(crate) fn submit(frame: &mut Frame<'_>) -> Result<Vec<ElementRect>, Error> {
    with(|recorder| recorder.submit(frame)).unwrap_or(Ok(Vec::new()))
}

pub(crate) fn presented(backend: &mut dyn Backend) -> Status {
    with(|recorder| recorder.presented(backend)).unwrap_or(Ok(()))
}

pub(crate) fn release_caches(backend: &mut dyn Backend) -> Status {
    with(|recorder| recorder.release_caches(backend)).unwrap_or(Ok(()))
}

fn span_from(start: usize, end: usize) -> Span {
    Span {
        start: start as u32,
        len: (end - start) as u32,
    }
}

// A pass or a scroll, in submission order. Scene passes get their damage when sealed.
enum Step {
    Pass {
        target: Target,
        origin: [i32; 2],
        load: Load,
        damage: Option<Span>,
        draws: Span,
    },
    Scroll {
        source: Pixels,
        dy: i32,
    },
}

struct Group {
    id: Id,
    bounds: Rect,
    dst: Rect,
    opacity: f32,
    // Clips set aside while a transformed group draws: they apply where it lands.
    outer_clips: Option<Vec<Clip>>,
}

// Opening a nested group splits the pass; it resumes with Load::Keep when the group ends.
struct Open {
    target: Target,
    origin: [i32; 2],
    load: Load,
    damage: Option<Span>,
    clip_base: usize,
    segment: Option<u32>,
    pushed: u32,
    drawn: bool,
    group: Option<Group>,
}

#[derive(Clone, Copy)]
struct Clip {
    rect: Rect,
    radius: f32,
    // Intersection of every rectangle on the stack up to this clip.
    bounds: Rect,
}

enum Upload {
    Create {
        id: Id,
        size: Size,
        format: Format,
        usage: Usage,
    },
    Write {
        id: Id,
        region: Pixels,
        stride: usize,
        data: UploadData,
    },
    Destroy(Id),
}

enum UploadData {
    Bytes(Vec<u8>),
    Pixels(Vec<u32>),
    Image(Rc<Bitmap>),
    SharedPixels(Arc<Vec<u32>>),
}

impl UploadData {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Bytes(bytes) => bytes,
            Self::Pixels(pixels) => bgra_bytes(pixels),
            Self::Image(bitmap) => bgra_bytes(&bitmap.pixels),
            Self::SharedPixels(pixels) => bgra_bytes(pixels),
        }
    }

    fn into_rgba(self) -> Self {
        let mut rgba = self.bytes().to_vec();
        for pixel in rgba.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        Self::Bytes(rgba)
    }
}

fn bgra_bytes(pixels: &[u32]) -> &[u8] {
    // Win32 is little-endian and each packed pixel occupies four initialized bytes.
    unsafe { std::slice::from_raw_parts(pixels.as_ptr().cast(), std::mem::size_of_val(pixels)) }
}

impl Upload {
    fn borrowed(&self) -> Resource<'_> {
        match self {
            Self::Create {
                id,
                size,
                format,
                usage,
            } => Resource::Create {
                id: *id,
                size: *size,
                format: *format,
                usage: *usage,
            },
            Self::Write {
                id,
                region,
                stride,
                data,
            } => Resource::Write {
                id: *id,
                region: *region,
                stride: *stride,
                bytes: data.bytes(),
            },
            Self::Destroy(id) => Resource::Destroy(*id),
        }
    }
}


#[derive(Clone)]
struct LayerVersion {
    id: Id,
    revision: u64,
    bounds: Rect,
}

#[derive(Default)]
struct LayerCache {
    visible: Option<LayerVersion>,
    pending: Option<LayerVersion>,
}

// Pending recordings beyond this are dropped in favor of one full repaint.
const PENDING_OPS: usize = 1 << 16;

pub(crate) struct Recorder {
    window: u64,
    generation: u64,
    next_slot: u64,
    size: Size,
    limits: super::Limits,
    text: Box<dyn Engine>,
    // What comes in is in px of the layout and leaves in px of the screen, this many times more.
    scale: f32,
    formats: Formats,
    lcd: LcdParams,
    images: IdMap<usize, ImageEntry>,
    path_images: IdMap<(u64, u32, u32), PathImage>,
    path_image_bytes: usize,
    clock: u64,
    glyph_pages: Vec<GlyphPage>,
    picture_pages: Vec<GlyphPage>,
    glyphs: IdMap<GlyphKey, Option<GlyphSlot>>,
    layers: IdMap<u64, LayerCache>,
    transient_layers: Vec<Id>,
    retire_after_present: Vec<Id>,
    ops: Vec<Op>,
    glyph_arena: Vec<Glyph>,
    stop_arena: Vec<(f32, Color)>,
    damage_arena: Vec<Pixels>,
    // The steps of the batch last handed over, kept for their capacity.
    batch_steps: Vec<super::Step>,
    unscrolled: Vec<Pixels>,
    // A scene pass of this frame went with a handed batch: what is recorded next keeps the scene.
    scene_handed: bool,
    steps: Vec<Step>,
    unsealed: usize,
    open: Vec<Open>,
    clips: Vec<Clip>,
    clip_scopes: Vec<u8>,
    implicit: Option<Rect>,
    repaint: Vec<ElementRect>,
    sent: usize,
    uploads: VecDeque<Upload>,
    live_ids: IdSet<Id>,
    scene_valid: bool,
    batches: u32,
    overflow: bool,
    text_scratch: Vec<GlyphOut>,
    // Counts the times the glyph atlas was emptied: a tape's glyphs point into it.
    glyph_epoch: u64,
    taping: Option<Box<Taping>>,
}

fn shows(r: Rect, clip: Rect) -> bool {
    r.x < clip.x + clip.w && clip.x < r.x + r.w && r.y < clip.y + clip.h && clip.y < r.y + r.h
        && r.w > 0.0 && r.h > 0.0 && clip.w > 0.0 && clip.h > 0.0
}

/// Whether `op` puts anything inside `clip`. A shadow spreads past its rect: it is kept.
fn op_shows(op: Op, clip: Rect) -> bool {
    match op {
        Op::Fill { rect, .. } | Op::Wedge { rect, .. } | Op::Radial { rect, .. } => shows(rect, clip),
        Op::Stroke { rect, width, .. } => shows(Rect { x: rect.x - width, y: rect.y - width, w: rect.w + 2.0 * width, h: rect.h + 2.0 * width }, clip),
        Op::Image { dst, .. } => shows(dst, clip),
        _ => true,
    }
}

impl Recorder {
    fn new(
        window: u64,
        limits: super::Limits,
        size: Size,
        formats: Formats,
        text: Box<dyn Engine>,
    ) -> Self {
        let lcd = text.lcd_params();
        Self {
            window,
            generation: 1,
            next_slot: 1,
            size,
            limits,
            text,
            scale: 1.0,
            formats,
            lcd,
            images: Default::default(),
            path_images: Default::default(),
            path_image_bytes: 0,
            clock: 0,
            glyph_pages: Vec::new(),
            picture_pages: Vec::new(),
            glyphs: Default::default(),
            layers: Default::default(),
            transient_layers: Vec::new(),
            retire_after_present: Vec::new(),
            ops: Vec::new(),
            glyph_arena: Vec::new(),
            stop_arena: Vec::new(),
            damage_arena: Vec::new(),
            batch_steps: Vec::new(),
            unscrolled: Vec::new(),
            scene_handed: false,
            steps: Vec::new(),
            unsealed: 0,
            open: Vec::new(),
            clips: Vec::new(),
            clip_scopes: Vec::new(),
            implicit: None,
            repaint: Vec::new(),
            sent: 0,
            uploads: VecDeque::new(),
            live_ids: Default::default(),
            scene_valid: false,
            batches: 0,
            overflow: false,
            text_scratch: Vec::new(),
            glyph_epoch: 0,
            taping: None,
        }
    }

    pub(crate) fn fonts_changed(&mut self, scale: f32) {
        self.text.fonts_changed(scale);
        self.scale = scale;
        // No glyph drawn from now on is one of those kept: their pages would only take room.
        if !self.glyph_pages.is_empty() {
            self.retire_after_present.extend(self.glyph_pages.drain(..).map(|page| page.id));
            self.glyphs.clear();
            self.glyph_epoch += 1;
        }
    }

    pub(crate) fn abandon(&mut self) {
        self.taping = None;
        self.clips.clear();
        self.clip_scopes.clear();
        self.discard();
    }

    fn reset_caches(&mut self) {
        self.clear_frame();
        self.uploads.clear();
        self.scene_valid = false;
        self.images.clear();
        self.path_images.clear();
        self.path_image_bytes = 0;
        self.glyph_pages.clear();
        self.picture_pages.clear();
        self.glyphs.clear();
        self.glyph_epoch += 1;
        self.layers.clear();
        self.transient_layers.clear();
        self.retire_after_present.clear();
    }

    fn rebind(&mut self, limits: super::Limits, size: Size, formats: Formats) {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.limits = limits;
        self.size = size;
        self.formats = formats;
        self.reset_caches();
        self.live_ids.clear();
    }

    fn id(&mut self) -> Id {
        let id = Id::new(self.window, self.generation, self.next_slot);
        self.next_slot = self.next_slot.wrapping_add(1).max(1);
        id
    }

    fn viewport(&self) -> Rect {
        Rect {
            x: 0.0,
            y: 0.0,
            w: self.size[0] as f32,
            h: self.size[1] as f32,
        }
    }

    fn clip_bounds(&self) -> Rect {
        self.clips.last().map_or(self.viewport(), |clip| clip.bounds)
    }

    fn segment(&mut self) {
        if self.open.is_empty() {
            let scene_ready = self.scene_valid
                || self.scene_handed
                || self
                    .steps
                    .iter()
                    .any(|step| matches!(step, Step::Pass { target: Target::Scene, .. }));
            self.open.push(Open {
                target: Target::Scene,
                origin: [0, 0],
                load: if scene_ready {
                    Load::Keep
                } else {
                    Load::Clear([0, 0, 0, 0])
                },
                damage: None,
                clip_base: 0,
                segment: None,
                pushed: 0,
                drawn: false,
                group: None,
            });
        }
        let pass = self.open.last_mut().unwrap();
        if pass.segment.is_some() {
            return;
        }
        pass.segment = Some(self.ops.len() as u32);
        let base = pass.clip_base;
        let nested = pass.group.is_some();
        let mut pushed = 0;
        for (depth, clip) in self.clips.iter().enumerate() {
            if nested && depth < base && clip.radius != 0.0 {
                continue;
            }
            self.ops.push(Op::PushClip {
                rect: clip.rect,
                radius: clip.radius,
            });
            pushed += 1;
        }
        self.open.last_mut().unwrap().pushed = pushed;
    }

    fn close_segment(&mut self) {
        self.close_implicit();
        let Some(pass) = self.open.last_mut() else { return };
        let Some(start) = pass.segment.take() else { return };
        for _ in 0..std::mem::take(&mut pass.pushed) {
            self.ops.push(Op::PopClip);
        }
        let end = self.ops.len();
        if !std::mem::take(&mut pass.drawn) && pass.load == Load::Keep {
            self.ops.truncate(start as usize);
            return;
        }
        let step = Step::Pass {
            target: pass.target,
            origin: pass.origin,
            load: pass.load,
            damage: pass.damage,
            draws: span_from(start as usize, end),
        };
        pass.load = Load::Keep;
        self.steps.push(step);
    }

    fn close_implicit(&mut self) {
        if self.implicit.take().is_some() {
            self.ops.push(Op::PopClip);
        }
    }

    fn push_op(&mut self, op: Op, clip: Rect) {
        if self.taping.is_some() {
            self.tape_op(op, clip);
            return;
        }
        self.segment();
        if clip != self.clip_bounds() {
            if self.implicit != Some(clip) {
                self.close_implicit();
                self.ops.push(Op::PushClip { rect: clip, radius: 0.0 });
                self.implicit = Some(clip);
            }
        } else {
            self.close_implicit();
        }
        self.ops.push(op);
        crate::stats::work::add(crate::stats::work::OPS, 1);
        self.open.last_mut().unwrap().drawn = true;
    }

    fn raster_clip(&self) -> Option<Rect> {
        let active = self.clipped(None);
        (active.w > 0 && active.h > 0).then(|| to_rect(active))
    }

    fn clipped(&self, rect: Option<ElementRect>) -> ElementRect {
        if self.scale == 1.0 {
            let drawable = self.drawable();
            return crate::win::current_clip(rect.unwrap_or(drawable)).intersect(drawable);
        }
        scaled(crate::win::current_clip(rect.unwrap_or(UNCLIPPED)), self.scale).intersect(self.drawable())
    }

    // While taping, avoid clipping to the window because the row may replay elsewhere.
    fn drawable(&self) -> ElementRect {
        if self.taping.is_some() {
            return UNCLIPPED;
        }
        ElementRect { x: 0, y: 0, w: self.size[0] as i32, h: self.size[1] as i32 }
    }

    pub(crate) fn emit_op(&mut self, bounds: ElementRect, op: Op) {
        let (bounds, op) = if self.scale == 1.0 { (bounds, op) } else { (scaled(bounds, self.scale), scaled_op(op, self.scale)) };
        let Some(clip) = self.raster_clip() else { return };
        if !shows(to_rect(bounds), clip) {
            return;
        }
        self.push_op(op, clip);
    }

    pub(crate) fn emit_radial(&mut self, bounds: ElementRect, rect: Rect, area: Rect, radius: f32, stops: &[(f32, Color)]) {
        let of = |r: Rect| scaled_rect(r, self.scale);
        let (bounds, rect, area, radius) = (scaled(bounds, self.scale), of(rect), of(area), radius * self.scale);
        let Some(clip) = self.raster_clip() else { return };
        if !shows(to_rect(bounds), clip) {
            return;
        }
        let start = self.stop_arena.len();
        self.stop_arena.extend_from_slice(stops);
        let stops = span_from(start, self.stop_arena.len());
        self.push_op(Op::Radial { rect, area, radius, stops }, clip);
    }

    fn emit_full_image(&mut self, id: Id, size: Size, dst: ElementRect, filter: Filter, opacity: f32, tint: Option<Color>, invert: f32) {
        self.emit_image(id, whole(size), dst, filter, opacity, tint, invert);
    }

    fn emit_image(&mut self, id: Id, src: Pixels, dst: ElementRect, filter: Filter, opacity: f32, tint: Option<Color>, invert: f32) {
        let Some(clip) = self.raster_clip() else { return };
        let dst = scaled(dst, self.scale);
        self.push_op(Op::Image { id, src, dst: to_rect(dst), filter, opacity, tint, invert }, clip);
    }

    #[cfg(test)]
    pub(crate) fn emit(&mut self, draw: Draw<'_>) {
        let Some(clip) = self.raster_clip() else { return };
        let op = match draw {
            Draw::Fill { rect, radius, color } => Op::Fill { rect, radius, color },
            Draw::Stroke { rect, radius, width, color } => Op::Stroke { rect, radius, width, color },
            Draw::Wedge { rect, start_rad, end_rad, color } => Op::Wedge { rect, start_rad, end_rad, color },
            Draw::Radial { rect, area, radius, stops } => {
                let start = self.stop_arena.len();
                self.stop_arena.extend_from_slice(stops);
                Op::Radial { rect, area, radius, stops: span_from(start, self.stop_arena.len()) }
            }
            Draw::Text { glyphs, color, lcd } => {
                let start = self.glyph_arena.len();
                self.glyph_arena.extend_from_slice(glyphs);
                Op::Text { glyphs: span_from(start, self.glyph_arena.len()), color, lcd: lcd.is_some() }
            }
            Draw::Image { id, src, dst, filter, opacity, tint, invert } => {
                Op::Image { id, src, dst, filter, opacity, tint, invert }
            }
            Draw::Shadow { rect, radius, offset, blur, spread, inset, color } => {
                Op::Shadow { rect, radius, offset, blur, spread, inset, color }
            }
            Draw::Backdrop { rect, radius, blur } => Op::Backdrop { rect, radius, blur },
            Draw::PushClip { .. } | Draw::PopClip => return,
        };
        self.push_op(op, clip);
    }

    pub(crate) fn push_clip(&mut self, rect: ElementRect, radius: i32) {
        if let Some(taping) = self.taping.as_mut() {
            taping.tape.items.push(Taped::Push(rect, radius));
            taping.depth += 1;
            return;
        }
        self.close_implicit();
        let shape = to_rect(scaled(rect, self.scale));
        let bounds = to_rect(scaled(crate::win::current_clip(rect), self.scale));
        let radius = radius.max(0) as f32 * self.scale;
        let outer = self.clip_bounds();
        self.push_explicit(shape, radius, intersect(outer, shape));
        if bounds != shape {
            let inner = self.clip_bounds();
            self.push_explicit(bounds, 0.0, intersect(inner, bounds));
        }
        self.clip_scopes.push(if bounds != shape { 2 } else { 1 });
    }

    fn push_explicit(&mut self, rect: Rect, radius: f32, bounds: Rect) {
        self.clips.push(Clip {
            rect,
            radius,
            bounds,
        });
        if let Some(pass) = self.open.last_mut() {
            if pass.segment.is_some() {
                self.ops.push(Op::PushClip { rect, radius });
                pass.pushed += 1;
            }
        }
    }

    pub(crate) fn pop_clip(&mut self) {
        if let Some(taping) = self.taping.as_mut() {
            // A clip pushed before the tape began is not the row's to let go of.
            if taping.depth == 0 {
                taping.ok = false;
            } else {
                taping.tape.items.push(Taped::Pop);
                taping.depth -= 1;
                return;
            }
        }
        self.close_implicit();
        let Some(count) = self.clip_scopes.pop() else { return };
        for _ in 0..count {
            if self.clips.pop().is_none() {
                break;
            }
            if let Some(pass) = self.open.last_mut() {
                if pass.segment.is_some() && pass.pushed > 0 {
                    self.ops.push(Op::PopClip);
                    pass.pushed -= 1;
                }
            }
        }
    }

    // Scaled pixels don't shift by integer offsets, and offscreen groups aren't the scene.
    pub(crate) fn pixels_move(&self) -> bool {
        self.scale == 1.0 && self.open.iter().all(|pass| pass.group.is_none())
    }

    pub(crate) fn scroll(&mut self, source: ElementRect, dy: i32) {
        if let Some(taping) = self.taping.as_mut() {
            taping.ok = false;
            return;
        }
        if !self.pixels_move() {
            self.repaint.push(source);
            return;
        }
        let Some(source) = to_pixels(&source) else { return };
        self.close_segment();
        self.steps.push(Step::Scroll { source, dy });
    }

    // A moved layer (`dst.is_some()`) draws without outer clips, which apply at `dst`.
    pub(crate) fn begin_group(
        &mut self,
        key: Option<(u64, u64)>,
        bounds: ElementRect,
        dst: Option<Rect>,
        opacity: f32,
        clear: Color,
    ) -> Result<bool, Error> {
        // Groups can't be taped; abort taping so the row falls back to normal drawing.
        if let Some(taping) = self.taping.as_mut() {
            taping.ok = false;
            return Ok(false);
        }
        let bounds = to_rect(scaled(bounds, self.scale));
        let moved = dst.is_some();
        let dst = dst.map(|d| Rect { x: d.x * self.scale, y: d.y * self.scale, w: d.w * self.scale, h: d.h * self.scale });
        let dst = dst.unwrap_or(bounds);
        let size = [bounds.w.max(0.0) as u32, bounds.h.max(0.0) as u32];
        let Some(format) = self.formats.renderable else {
            return Err(Error::OutOfMemory);
        };
        if size[0] == 0
            || size[1] == 0
            || size[0] > self.limits.texture[0].min(self.limits.render_target[0])
            || size[1] > self.limits.texture[1].min(self.limits.render_target[1])
        {
            return Err(Error::OutOfMemory);
        }
        let opacity = opacity.clamp(0.0, 1.0);
        if let Some((key, revision)) = key {
            let hit = self.layers.get(&key).and_then(|cache| {
                [cache.visible.as_ref(), cache.pending.as_ref()]
                    .into_iter()
                    .flatten()
                    .find(|v| v.revision == revision && v.bounds == bounds)
                    .map(|v| v.id)
            });
            if let Some(id) = hit {
                self.group_image(id, bounds, dst, opacity);
                return Ok(false);
            }
        }
        let id = self.id();
        self.uploads.push_back(Upload::Create {
            id,
            size,
            format,
            usage: Usage::RenderAndSample,
        });
        match key {
            Some((key, revision)) => {
                let version = LayerVersion {
                    id,
                    revision,
                    bounds,
                };
                if let Some(old) = self.layers.entry(key).or_default().pending.replace(version) {
                    self.retire_after_present.push(old.id);
                }
            }
            None => self.transient_layers.push(id),
        }
        self.close_segment();
        let outer_clips = moved.then(|| std::mem::take(&mut self.clips));
        let damage = self.push_damage(&[Pixels {
            x: 0,
            y: 0,
            w: size[0],
            h: size[1],
        }]);
        self.open.push(Open {
            target: Target::Texture(id),
            origin: [bounds.x as i32, bounds.y as i32],
            load: Load::Clear(clear),
            damage: Some(damage),
            clip_base: self.clips.len(),
            segment: None,
            pushed: 0,
            drawn: false,
            group: Some(Group {
                id,
                bounds,
                dst,
                opacity,
                outer_clips,
            }),
        });
        Ok(true)
    }

    fn group_image(&mut self, id: Id, bounds: Rect, dst: Rect, opacity: f32) {
        let clip = self.raster_clip().unwrap_or(dst);
        self.push_op(
            Op::Image {
                id,
                src: Pixels {
                    x: 0,
                    y: 0,
                    w: bounds.w.max(0.0) as u32,
                    h: bounds.h.max(0.0) as u32,
                },
                dst,
                filter: Filter::Linear,
                opacity,
                tint: None,
                invert: 0.0,
            },
            clip,
        );
    }

    pub(crate) fn end_group(&mut self) -> Status {
        let group = self.close_group()?;
        self.group_image(group.id, group.bounds, group.dst, group.opacity);
        Ok(())
    }

    pub(crate) fn end_ramped_group(&mut self, rows: bool, alpha: &dyn Fn(i32) -> f32) -> Status {
        let group = self.close_group()?;
        let Rect { x, y, w, h } = group.bounds;
        let (scale, at_px) = (self.scale, alpha);
        let alpha = |at: i32| at_px(if scale == 1.0 { at } else { (at as f32 / scale) as i32 });
        for at in 0..(if rows { h } else { w }) as i32 {
            let (opacity, line) = if rows {
                (alpha(y as i32 + at), ElementRect { x: 0, y: at, w: w as i32, h: 1 })
            } else {
                (alpha(x as i32 + at), ElementRect { x: at, y: 0, w: 1, h: h as i32 })
            };
            if opacity <= 0.0 { continue; }
            let dst = Rect { x: x + line.x as f32, y: y + line.y as f32, w: line.w as f32, h: line.h as f32 };
            let Some(clip) = self.raster_clip() else { break };
            self.push_op(
                Op::Image {
                    id: group.id,
                    src: Pixels { x: line.x, y: line.y, w: line.w as u32, h: line.h as u32 },
                    dst,
                    // Texel to pixel, so it samples as nearest would, in one batch with the text.
                    filter: Filter::Linear,
                    opacity: opacity.min(1.0),
                    tint: None,
                    invert: 0.0,
                },
                clip,
            );
        }
        Ok(())
    }

    fn close_group(&mut self) -> Result<Group, Error> {
        if !self.open.last().is_some_and(|pass| pass.group.is_some()) {
            return Err(Error::InvalidArgument("group end without a group"));
        }
        // An empty group still clears its texture before it is composited.
        self.segment();
        self.close_segment();
        let mut group = self.open.pop().unwrap().group.unwrap();
        if let Some(clips) = group.outer_clips.take() {
            self.clips = clips;
        }
        Ok(group)
    }

    pub(crate) fn release_layer(&mut self, key: u64) {
        if let Some(cache) = self.layers.remove(&key) {
            self.retire_after_present
                .extend(cache.visible.into_iter().chain(cache.pending).map(|v| v.id));
        }
    }

    fn push_damage(&mut self, rects: &[Pixels]) -> Span {
        let start = self.damage_arena.len();
        self.damage_arena.extend_from_slice(rects);
        span_from(start, self.damage_arena.len())
    }

    pub(crate) fn seal(&mut self, rects: &[ElementRect]) {
        while self.open.len() > 1 {
            self.close_segment();
            self.open.pop();
        }
        self.close_segment();
        self.open.clear();
        if self.steps.len() == self.unsealed {
            return;
        }
        let start = self.damage_arena.len();
        let scale = self.scale;
        self.damage_arena
            .extend(rects.iter().filter_map(|r| {
                if scale == 1.0 {
                    return to_pixels(r);
                }
                let window = ElementRect { x: 0, y: 0, w: self.size[0] as i32, h: self.size[1] as i32 };
                to_pixels(&scaled(*r, scale).intersect(window))
            }));
        if self.damage_arena.len() == start {
            if let Some(Step::Pass { draws, .. }) = self.steps.get(self.unsealed) {
                self.ops.truncate(draws.start as usize);
            }
            self.steps.truncate(self.unsealed);
            return;
        }
        let damage = span_from(start, self.damage_arena.len());
        for step in &mut self.steps[self.unsealed..] {
            if let Step::Pass {
                target: Target::Scene,
                damage: slot,
                ..
            } = step
            {
                *slot = Some(damage);
            }
        }
        self.unsealed = self.steps.len();
        self.batches += 1;
        if self.batches > 1 && self.ops.len() + self.glyph_arena.len() > PENDING_OPS {
            self.discard();
            self.overflow = true;
        }
    }

    pub(crate) fn initializes_scene(&self) -> bool {
        for step in &self.steps[..self.unsealed] {
            match step {
                Step::Scroll { .. } => return false,
                Step::Pass { target: Target::Texture(_), .. } => continue,
                Step::Pass { load: Load::Clear(_), damage: Some(span), .. } => {
                    return self.damage_arena[span.range()].iter().any(|r|
                        r.x == 0 && r.y == 0 && [r.w, r.h] == self.size);
                }
                _ => return false,
            }
        }
        false
    }

    fn clear_frame(&mut self) {
        self.ops.clear();
        self.glyph_arena.clear();
        self.stop_arena.clear();
        self.damage_arena.clear();
        self.steps.clear();
        self.unsealed = 0;
        self.sent = 0;
        self.batches = 0;
        self.open.clear();
        self.implicit = None;
        self.repaint.clear();
        self.scene_handed = false;
    }

    pub(crate) fn discard(&mut self) {
        self.clear_frame();
        self.scene_valid = false;
        for cache in self.layers.values_mut() {
            if let Some(pending) = cache.pending.take() {
                if !cache.visible.as_ref().is_some_and(|v| v.id == pending.id) {
                    self.retire_after_present.push(pending.id);
                }
            }
        }
        self.retire_after_present.append(&mut self.transient_layers);
        self.queue_retirements();
    }

    fn submit(&mut self, frame: &mut Frame<'_>) -> Result<Vec<ElementRect>, Error> {
        self.upload(frame)?;
        let mut failed = std::mem::take(&mut self.repaint);
        if self.sent < self.unsealed {
            if self.handable() {
                self.hand(frame, &mut failed)?;
            } else {
                self.lend(frame, &mut failed)?;
            }
        }
        self.batches = 0;
        Ok(failed)
    }

    fn upload(&mut self, frame: &mut Frame<'_>) -> Status {
        while let Some(upload) = self.uploads.front() {
            if let (
                Upload::Create { id, size, format, usage: Usage::Sampled },
                Some(Upload::Write { id: write_id, region, stride, data }),
            ) = (upload, self.uploads.get(1))
            {
                if !matches!(data, UploadData::Bytes(_))
                    && id == write_id
                    && *region == (Pixels { x: 0, y: 0, w: size[0], h: size[1] })
                    && frame.create_sampled_with_data(*id, *size, *format, *stride, data.bytes())?
                {
                    self.live_ids.insert(*id);
                    self.uploads.pop_front();
                    self.uploads.pop_front();
                    continue;
                }
            }
            frame.resource(upload.borrowed())?;
            match upload {
                Upload::Create { id, .. } => {
                    self.live_ids.insert(*id);
                }
                Upload::Destroy(id) => {
                    self.live_ids.remove(id);
                }
                Upload::Write { .. } => {}
            }
            self.uploads.pop_front();
        }
        Ok(())
    }

    fn handable(&self) -> bool {
        self.sent == 0
            && self.unsealed == self.steps.len()
            && self.open.is_empty()
            && self.taping.is_none()
    }

    fn lend(&mut self, frame: &mut Frame<'_>, failed: &mut Vec<ElementRect>) -> Status {
        let mut draws = Vec::new();
        for step in &self.steps[self.sent..self.unsealed] {
            match *step {
                Step::Pass {
                    target,
                    origin,
                    load,
                    damage: Some(damage),
                    draws: ops,
                } => {
                    draws.clear();
                    draws.extend(
                        self.ops[ops.range()]
                            .iter()
                            .map(|op| op.draw(&self.glyph_arena, &self.stop_arena, &self.lcd)),
                    );
                    frame.submit(Pass {
                        target,
                        origin,
                        load,
                        damage: &self.damage_arena[damage.range()],
                        draws: &draws,
                    })?;
                }
                Step::Pass { damage: None, .. } => {}
                Step::Scroll { source, dy } => {
                    if !frame.try_scroll(source, dy)? {
                        failed.push(to_element(&source));
                    }
                }
            }
        }
        self.sent = self.unsealed;
        Ok(())
    }

    // On error the backend leaves the batch intact so the steps stay recorded.
    fn hand(&mut self, frame: &mut Frame<'_>, failed: &mut Vec<ElementRect>) -> Status {
        let mut steps = std::mem::take(&mut self.batch_steps);
        steps.clear();
        let mut scene = false;
        for step in &self.steps {
            match *step {
                Step::Pass {
                    target,
                    origin,
                    load,
                    damage: Some(damage),
                    draws,
                } => {
                    scene |= target == Target::Scene;
                    steps.push(super::Step::Pass {
                        target,
                        origin,
                        load,
                        damage,
                        draws,
                    });
                }
                Step::Pass { damage: None, .. } => {}
                Step::Scroll { source, dy } => steps.push(super::Step::Scroll { source, dy }),
            }
        }
        let mut batch = Batch {
            steps,
            ops: std::mem::take(&mut self.ops),
            glyphs: std::mem::take(&mut self.glyph_arena),
            stops: std::mem::take(&mut self.stop_arena),
            damage: std::mem::take(&mut self.damage_arena),
            lcd: self.lcd,
        };
        let given = (batch.ops.len(), batch.glyphs.len(), batch.stops.len(), batch.damage.len());
        self.unscrolled.clear();
        let result = frame.submit_batch(&mut batch, &mut self.unscrolled);
        self.batch_steps = batch.steps;
        self.ops = batch.ops;
        self.glyph_arena = batch.glyphs;
        self.stop_arena = batch.stops;
        self.damage_arena = batch.damage;
        if let Err(error) = result {
            // A backend that kept the arrays anyway took what the steps span: they go too.
            let kept = (self.ops.len(), self.glyph_arena.len(), self.stop_arena.len(), self.damage_arena.len());
            if kept != given {
                self.discard();
            }
            return Err(error);
        }
        self.batch_steps.clear();
        self.ops.clear();
        self.glyph_arena.clear();
        self.stop_arena.clear();
        self.damage_arena.clear();
        self.steps.clear();
        self.unsealed = 0;
        self.scene_handed |= scene;
        failed.extend(self.unscrolled.iter().map(to_element));
        Ok(())
    }

    fn presented(&mut self, backend: &mut dyn Backend) -> Status {
        if self.sent == self.steps.len() && self.open.is_empty() {
            self.clear_frame();
        } else {
            self.steps.drain(..self.sent);
            self.unsealed -= self.sent;
            self.sent = 0;
        }
        self.scene_handed = false;
        self.scene_valid = true;
        self.clock += 1;
        for cache in self.layers.values_mut() {
            if let Some(next) = cache.pending.take() {
                if let Some(old) = cache.visible.replace(next.clone()) {
                    if old.id != next.id {
                        self.retire_after_present.push(old.id);
                    }
                }
            }
        }
        self.retire_after_present.append(&mut self.transient_layers);
        let expired = &mut self.retire_after_present;
        self.images.retain(|_, entry| {
            let live = entry.weak.strong_count() > 0;
            if !live {
                expired.push(entry.id);
            }
            live
        });
        self.queue_retirements();
        while let Some(Upload::Destroy(id)) = self.uploads.front() {
            let id = *id;
            backend.resource(Resource::Destroy(id))?;
            self.live_ids.remove(&id);
            self.uploads.pop_front();
        }
        Ok(())
    }

    fn queue_retirements(&mut self) {
        self.retire_after_present
            .sort_by_key(|id| (id.window(), id.generation(), id.slot()));
        self.retire_after_present.dedup();
        for id in self.retire_after_present.drain(..) {
            self.uploads.push_back(Upload::Destroy(id));
        }
    }

    fn release_caches(&mut self, backend: &mut dyn Backend) -> Status {
        self.reset_caches();
        for id in std::mem::take(&mut self.live_ids) {
            backend.resource(Resource::Destroy(id))?;
        }
        Ok(())
    }
}

fn to_element(pixels: &Pixels) -> ElementRect {
    ElementRect {
        x: pixels.x,
        y: pixels.y,
        w: pixels.w as i32,
        h: pixels.h as i32,
    }
}

fn to_pixels(rect: &ElementRect) -> Option<Pixels> {
    (rect.w > 0 && rect.h > 0).then_some(Pixels {
        x: rect.x,
        y: rect.y,
        w: rect.w as u32,
        h: rect.h as u32,
    })
}

fn on_scale(v: i32, scale: f32) -> i32 {
    if scale == 1.0 { v } else { (v as f32 * scale).round() as i32 }
}

// Scale edges so adjacent rects meet without gaps, keeping 1-2px hairlines uniform.
fn scaled(r: ElementRect, scale: f32) -> ElementRect {
    if scale == 1.0 {
        return r;
    }
    let span = |at: i32, len: i32| {
        let from = on_scale(at, scale);
        let to = match len {
            ..=0 => from,
            1..=2 => from + on_scale(len, scale).max(1),
            _ => on_scale(at.saturating_add(len), scale),
        };
        (from, to.saturating_sub(from))
    };
    let ((x, w), (y, h)) = (span(r.x, r.w), span(r.y, r.h));
    ElementRect { x, y, w, h }
}

pub(crate) fn on_screen(rect: ElementRect) -> ElementRect {
    scaled(rect, crate::engine::scale())
}

// What the layout draws is on whole px.
fn scaled_rect(r: Rect, scale: f32) -> Rect {
    if scale == 1.0 {
        return r;
    }
    to_rect(scaled(ElementRect { x: r.x as i32, y: r.y as i32, w: r.w as i32, h: r.h as i32 }, scale))
}

fn scaled_op(op: Op, scale: f32) -> Op {
    let of = |r: Rect| scaled_rect(r, scale);
    match op {
        Op::Fill { rect, radius, color } => Op::Fill { rect: of(rect), radius: radius * scale, color },
        Op::Stroke { rect, radius, width, color } => {
            Op::Stroke { rect: of(rect), radius: radius * scale, width: (width * scale).round().max(1.0), color }
        }
        Op::Wedge { rect, start_rad, end_rad, color } => Op::Wedge { rect: of(rect), start_rad, end_rad, color },
        Op::Shadow { rect, radius, offset, blur, spread, inset, color } => Op::Shadow {
            rect: of(rect), radius: radius * scale, offset: offset.map(|v| v * scale), blur: blur * scale,
            spread: spread * scale, inset, color,
        },
        Op::Backdrop { rect, radius, blur } => Op::Backdrop { rect: of(rect), radius: radius * scale, blur: blur * scale },
        op => op,
    }
}

fn intersect(a: Rect, b: Rect) -> Rect {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = (a.x + a.w).min(b.x + b.w);
    let bottom = (a.y + a.h).min(b.y + b.h);
    Rect {
        x,
        y,
        w: (right - x).max(0.0),
        h: (bottom - y).max(0.0),
    }
}