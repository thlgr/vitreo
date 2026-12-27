//! Drawing contract for vitreo's retained UI. Implement [Backend] and pass a [Factory]
//! to `vitreo::run_with_backend` on the host. The backend owns its device, surface,
//! and textures. Vitreo owns the element tree, layout, damage, and prepared text.

use std::error::Error as StdError;
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

#[cfg(any(target_os = "windows", target_os = "linux", target_arch = "wasm32"))]
pub(crate) mod record;
#[doc(hidden)]
pub mod support;

/// Width and height in physical pixels.
pub type Size = [u32; 2];
/// Premultiplied RGBA with source-over blending in encoded sRGB channels.
pub type Color = [u8; 4];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    #[inline]
    pub fn to_pixel_rect(self) -> crate::Rect {
        let x0 = self.x.round() as i32;
        let y0 = self.y.round() as i32;
        let x1 = (self.x + self.w).round() as i32;
        let y1 = (self.y + self.h).round() as i32;
        crate::Rect { x: x0, y: y0, w: (x1 - x0).max(0), h: (y1 - y0).max(0) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pixels {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Id {
    window: u64,
    generation: u64,
    slot: u64,
}

impl Id {
    pub(crate) const fn new(window: u64, generation: u64, slot: u64) -> Self {
        Self {
            window,
            generation,
            slot,
        }
    }

    /// An ID for the tests of a backend outside this crate.
    #[doc(hidden)]
    pub const fn from_parts(window: u64, generation: u64, slot: u64) -> Self {
        Self::new(window, generation, slot)
    }

    pub const fn window(self) -> u64 {
        self.window
    }

    pub const fn generation(self) -> u64 {
        self.generation
    }

    pub const fn slot(self) -> u64 {
        self.slot
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Scene,
    Texture(Id),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
/// Byte order for uploads. Mask8 stores one coverage byte and LcdRgb8 stores RGB coverage.
pub enum Format {
    Rgba8,
    Bgra8,
    Mask8,
    LcdRgb8,
}

impl Format {
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgba8 | Self::Bgra8 => 4,
            Self::Mask8 => 1,
            Self::LcdRgb8 => 3,
        }
    }

    /// Decodes one row of uploaded bytes into premultiplied `0xAARRGGBB` (`Bgra8`) `u32` pixels.
    #[inline]
    pub fn decode_row_bgra(self, src: &[u8], dst: &mut [u32]) {
        match self {
            Self::Bgra8 => {
                for (out, px) in dst.iter_mut().zip(src.chunks_exact(4)) {
                    *out = u32::from_le_bytes([px[0], px[1], px[2], px[3]]);
                }
            }
            Self::Rgba8 => {
                for (out, px) in dst.iter_mut().zip(src.chunks_exact(4)) {
                    *out = u32::from_le_bytes([px[2], px[1], px[0], px[3]]);
                }
            }
            Self::Mask8 => {
                for (out, &a) in dst.iter_mut().zip(src.iter()) {
                    *out = (a as u32) * 0x0101_0101;
                }
            }
            Self::LcdRgb8 => {
                for (out, px) in dst.iter_mut().zip(src.chunks_exact(3)) {
                    let a = px[0].max(px[1]).max(px[2]);
                    *out = u32::from_le_bytes([px[2], px[1], px[0], a]);
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Usage {
    Sampled,
    RenderAndSample,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Linear,
    Nearest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlyphKind {
    Coverage,
    Lcd,
    Color,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glyph {
    pub atlas: Id,
    pub src: Pixels,
    pub dst: Rect,
    pub kind: GlyphKind,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LcdParams {
    pub gamma_ratios: [f32; 4],
    pub contrast: f32,
    pub gray_contrast: f32,
    pub level: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
/// A texture operation. The executor consumes or copies upload bytes before returning.
pub enum Resource<'a> {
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
        bytes: &'a [u8],
    },
    Destroy(Id),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Draw<'a> {
    Fill {
        rect: Rect,
        radius: f32,
        color: Color,
    },
    Stroke {
        rect: Rect,
        radius: f32,
        width: f32,
        color: Color,
    },
    Wedge {
        rect: Rect,
        start_rad: f32,
        end_rad: f32,
        color: Color,
    },
    Radial {
        rect: Rect,
        area: Rect,
        radius: f32,
        stops: &'a [(f32, Color)],
    },
    Text {
        glyphs: &'a [Glyph],
        color: Color,
        lcd: Option<&'a LcdParams>,
    },
    Image {
        id: Id,
        src: Pixels,
        dst: Rect,
        filter: Filter,
        opacity: f32,
        tint: Option<Color>,
        invert: f32,
    },
    /// The shadow of the box `rect`: drawn outside of it only, or inside of it only when
    /// `inset`. `raster::shadow_shape` gives what is blurred.
    Shadow {
        rect: Rect,
        radius: f32,
        offset: [f32; 2],
        blur: f32,
        spread: f32,
        inset: bool,
        color: Color,
    },
    Backdrop {
        rect: Rect,
        radius: f32,
        blur: f32,
    },
    PushClip {
        rect: Rect,
        radius: f32,
    },
    PopClip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Load {
    Keep,
    Clear(Color),
}

#[derive(Clone, Copy, Debug, PartialEq)]
/// Executes ordered draws against one target. Draw coordinates are client-relative.
/// Subtract `origin` to map them to the target. Damage is target-local and half-open.
/// Clear affects only the listed damage. Balance all clip operations within the pass.
pub struct Pass<'a> {
    pub target: Target,
    pub origin: [i32; 2],
    pub load: Load,
    pub damage: &'a [Pixels],
    pub draws: &'a [Draw<'a>],
}

/// Indices `start..start + len` of one of a [Batch]'s arrays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub start: u32,
    pub len: u32,
}

impl Span {
    #[inline]
    pub fn range(self) -> Range<usize> {
        let start = self.start as usize;
        start..start.saturating_add(self.len as usize)
    }
}

/// A draw of a [Batch]: what the matching [Draw] borrows is a span of the batch's arrays,
/// and text with `lcd` set takes the batch's LCD parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    Fill {
        rect: Rect,
        radius: f32,
        color: Color,
    },
    Stroke {
        rect: Rect,
        radius: f32,
        width: f32,
        color: Color,
    },
    Wedge {
        rect: Rect,
        start_rad: f32,
        end_rad: f32,
        color: Color,
    },
    Radial {
        rect: Rect,
        area: Rect,
        radius: f32,
        stops: Span,
    },
    Text {
        glyphs: Span,
        color: Color,
        lcd: bool,
    },
    Image {
        id: Id,
        src: Pixels,
        dst: Rect,
        filter: Filter,
        opacity: f32,
        tint: Option<Color>,
        invert: f32,
    },
    Shadow {
        rect: Rect,
        radius: f32,
        offset: [f32; 2],
        blur: f32,
        spread: f32,
        inset: bool,
        color: Color,
    },
    Backdrop {
        rect: Rect,
        radius: f32,
        blur: f32,
    },
    PushClip {
        rect: Rect,
        radius: f32,
    },
    PopClip,
}

impl Op {
    /// The draw `submit` would get for this op. A span outside the arrays panics, as reading
    /// the recorder's own arrays did: [ResourceTable::validate_step] rejects one before a
    /// backend keeps the arrays.
    #[inline]
    pub fn draw<'a>(&self, glyphs: &'a [Glyph], stops: &'a [(f32, Color)], lcd: &'a LcdParams) -> Draw<'a> {
        match *self {
            Op::Fill {
                rect,
                radius,
                color,
            } => Draw::Fill {
                rect,
                radius,
                color,
            },
            Op::Stroke {
                rect,
                radius,
                width,
                color,
            } => Draw::Stroke {
                rect,
                radius,
                width,
                color,
            },
            Op::Wedge {
                rect,
                start_rad,
                end_rad,
                color,
            } => Draw::Wedge {
                rect,
                start_rad,
                end_rad,
                color,
            },
            Op::Radial {
                rect,
                area,
                radius,
                stops: span,
            } => Draw::Radial {
                rect,
                area,
                radius,
                stops: &stops[span.range()],
            },
            Op::Text {
                glyphs: span,
                color,
                lcd: uses_lcd,
            } => Draw::Text {
                glyphs: &glyphs[span.range()],
                color,
                lcd: uses_lcd.then_some(lcd),
            },
            Op::Image {
                id,
                src,
                dst,
                filter,
                opacity,
                tint,
                invert,
            } => Draw::Image {
                id,
                src,
                dst,
                filter,
                opacity,
                tint,
                invert,
            },
            Op::Shadow {
                rect,
                radius,
                offset,
                blur,
                spread,
                inset,
                color,
            } => Draw::Shadow {
                rect,
                radius,
                offset,
                blur,
                spread,
                inset,
                color,
            },
            Op::Backdrop { rect, radius, blur } => Draw::Backdrop { rect, radius, blur },
            Op::PushClip { rect, radius } => Draw::PushClip { rect, radius },
            Op::PopClip => Draw::PopClip,
        }
    }
}

/// A step of a [Batch], in submission order. A pass spans the batch's damage and ops.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Pass {
        target: Target,
        origin: [i32; 2],
        load: Load,
        damage: Span,
        draws: Span,
    },
    Scroll {
        source: Pixels,
        dy: i32,
    },
}

/// Passes and scrolls with the arrays their draws read, given to the backend by ownership
/// ([Backend::submit_batch]). Ops no step spans are ignored.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Batch {
    pub steps: Vec<Step>,
    pub ops: Vec<Op>,
    pub glyphs: Vec<Glyph>,
    pub stops: Vec<(f32, Color)>,
    pub damage: Vec<Pixels>,
    pub lcd: LcdParams,
}

impl Batch {
    /// Empties the arrays and keeps their capacity.
    pub fn clear(&mut self) {
        self.steps.clear();
        self.ops.clear();
        self.glyphs.clear();
        self.stops.clear();
        self.damage.clear();
    }

    /// `op` as `submit` would get it, borrowing from this batch's arrays.
    #[inline]
    pub fn draw(&self, op: &Op) -> Draw<'_> {
        op.draw(&self.glyphs, &self.stops, &self.lcd)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    OutOfMemory,
    InvalidArgument(&'static str),
    SurfaceLost,
    DeviceLost,
    Driver { operation: &'static str, code: i64 },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfMemory => f.write_str("out of memory"),
            Self::InvalidArgument(reason) => write!(f, "invalid argument: {reason}"),
            Self::SurfaceLost => f.write_str("surface lost"),
            Self::DeviceLost => f.write_str("device lost"),
            Self::Driver { operation, code } => {
                write!(f, "driver error during {operation} (code {code})")
            }
        }
    }
}

impl StdError for Error {}

pub type Status = Result<(), Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Contents {
    /// The host has to paint the entire scene.
    Unknown,
    /// The scene still contains the last presented frame.
    Previous,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Acquire {
    Ready(Contents),
    /// Ask the host to retry through the wake callback when acquisition can proceed.
    Pending,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentMode {
    Vsync,
    Immediate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pacing {
    MayBlock,
    HostTimed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub size: Size,
    pub mode: PresentMode,
    pub background: u32,
    pub live_resize: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub texture: Size,
    pub render_target: Size,
}

#[derive(Clone)]
pub struct Init<W> {
    pub window: W,
    pub size: Size,
    pub wake: Arc<dyn Fn() + Send + Sync>,
}

pub type Factory<W> = fn(Init<W>) -> Result<Box<dyn Backend>, Error>;

/// Executor for one window, driven on its UI thread.
///
/// Configure before acquiring. Each successful acquisition ends with either
/// present or abort. Present ends the acquisition even on error. A failed
/// submit can be followed by abort, which must retain the device's loss status.
/// Validate a pass before changing its target. A pass may not sample its own
/// target. A destroyed ID becomes unavailable immediately, and the executor can
/// retain its allocation until previously submitted work has finished.
pub trait Backend {
    fn limits(&self) -> Limits;
    fn configure(&mut self, config: &Config) -> Result<Pacing, Error>;
    fn accepts(&self, format: Format, usage: Usage) -> bool;
    fn resource(&mut self, op: Resource<'_>) -> Status;
    /// Optionally create a sampled texture directly from a complete initial upload.
    /// Return false to let the caller use separate Create and Write operations.
    fn create_sampled_with_data(
        &mut self, _id: Id, _size: Size, _format: Format, _stride: usize, _bytes: &[u8],
    ) -> Result<bool, Error> {
        Ok(false)
    }
    fn acquire(&mut self) -> Result<Acquire, Error>;
    /// Optionally move retained pixels by `dy`. Returning false leaves the target unchanged.
    fn try_scroll(&mut self, _source: Pixels, _dy: i32) -> Result<bool, Error> {
        Ok(false)
    }
    fn submit(&mut self, pass: Pass<'_>) -> Status;
    /// Submits the steps of `batch` in order, each pass as `submit` and each scroll as
    /// `try_scroll` would, and appends the source of each scroll it did not make to
    /// `unscrolled`. A backend whose work reads the arrays after the call may keep them: it
    /// takes `batch` and leaves in its place a batch of its own, emptied, whose capacity the
    /// caller refills. On error `batch` must be left as it was given.
    fn submit_batch(&mut self, batch: &mut Batch, unscrolled: &mut Vec<Pixels>) -> Status {
        let batch = &*batch;
        let mut draws = Vec::new();
        for step in &batch.steps {
            match *step {
                Step::Pass {
                    target,
                    origin,
                    load,
                    damage,
                    draws: ops,
                } => {
                    draws.clear();
                    draws.extend(batch.ops[ops.range()].iter().map(|op| batch.draw(op)));
                    self.submit(Pass {
                        target,
                        origin,
                        load,
                        damage: &batch.damage[damage.range()],
                        draws: &draws,
                    })?;
                }
                Step::Scroll { source, dy } => {
                    if !self.try_scroll(source, dy)? {
                        unscrolled.push(source);
                    }
                }
            }
        }
        Ok(())
    }
    fn present(&mut self, damage: &[Pixels]) -> Status;
    fn abort(&mut self);
    /// Called between frames once presentation has been quiet for a moment, to
    /// release transient memory. Return true to be called again later.
    fn idle(&mut self) -> Result<bool, Error> {
        Ok(false)
    }
    /// For hosts that wait on Win32 handles: called once after creation. With a
    /// handle, a pending acquisition no longer calls `wake`; the host adds the
    /// handle to its own wait and calls `signaled` when that wait consumes it.
    /// Such a backend may also accept frames before the handle signals and leave
    /// the flip of a presented frame queued; the host then keeps waiting on the
    /// handle and calls `flip` until `flip_queued` turns false.
    fn wait_handle(&mut self) -> Option<isize> {
        None
    }
    fn signaled(&mut self) {}
    /// Tests whether a flip can be issued now, keeping the answer cached for the frame.
    fn poll_ready(&mut self) -> Result<bool, Error> {
        Ok(true)
    }
    fn flip_queued(&self) -> bool {
        false
    }
    fn flip(&mut self) -> Status {
        Ok(())
    }
}

pub struct Frame<'a> {
    backend: Option<&'a mut dyn Backend>,
    lost: Option<Error>,
}

impl<'a> Frame<'a> {
    pub fn acquire(backend: &'a mut dyn Backend) -> Result<Option<(Contents, Self)>, Error> {
        match backend.acquire()? {
            Acquire::Pending => Ok(None),
            Acquire::Ready(contents) => Ok(Some((
                contents,
                Self {
                    backend: Some(backend),
                    lost: None,
                },
            ))),
        }
    }

    fn call<T>(&mut self, f: impl FnOnce(&mut dyn Backend) -> Result<T, Error>) -> Result<T, Error> {
        if let Some(error) = &self.lost {
            return Err(error.clone());
        }
        let result = f(self.backend.as_deref_mut().unwrap());
        self.record_loss(&result);
        result
    }

    pub fn resource(&mut self, op: Resource<'_>) -> Status {
        self.call(|b| b.resource(op))
    }

    pub(crate) fn create_sampled_with_data(
        &mut self, id: Id, size: Size, format: Format, stride: usize, bytes: &[u8],
    ) -> Result<bool, Error> {
        self.call(|b| b.create_sampled_with_data(id, size, format, stride, bytes))
    }

    pub fn try_scroll(&mut self, source: Pixels, dy: i32) -> Result<bool, Error> {
        self.call(|b| b.try_scroll(source, dy))
    }

    pub fn submit(&mut self, pass: Pass<'_>) -> Status {
        self.call(|b| b.submit(pass))
    }

    pub fn submit_batch(&mut self, batch: &mut Batch, unscrolled: &mut Vec<Pixels>) -> Status {
        self.call(|b| b.submit_batch(batch, unscrolled))
    }

    pub fn present(mut self, damage: &[Pixels]) -> Status {
        if let Some(error) = &self.lost {
            return Err(error.clone());
        }
        let backend = self.backend.take().unwrap();
        backend.present(damage)
    }

    fn record_loss<T>(&mut self, result: &Result<T, Error>) {
        if matches!(result, Err(Error::SurfaceLost | Error::DeviceLost)) {
            self.lost = result.as_ref().err().cloned();
        }
    }
}

impl Drop for Frame<'_> {
    fn drop(&mut self) {
        if let Some(backend) = self.backend.take() {
            backend.abort();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceInfo {
    pub size: Size,
    pub format: Format,
    pub usage: Usage,
}

pub struct ResourceTable {
    window: u64,
    generation: u64,
    limits: Limits,
    // Read at every atlas page change of every text drawn.
    entries: crate::idhash::IdMap<Id, ResourceInfo>,
}

impl ResourceTable {
    pub fn new(window: u64, generation: u64, limits: Limits) -> Self {
        Self {
            window,
            generation,
            limits,
            entries: Default::default(),
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn reset_generation(&mut self, generation: u64) {
        self.generation = generation;
        self.entries.clear();
    }

    pub fn get(&self, id: Id) -> Option<ResourceInfo> {
        self.entries.get(&id).copied()
    }

    pub fn validate_resource(&self, op: &Resource<'_>) -> Status {
        match op {
            Resource::Create {
                id,
                size,
                format: _,
                usage,
            } => {
                self.validate_id(*id)?;
                validate_size(*size, self.limits.texture, "texture size")?;
                if *usage == Usage::RenderAndSample {
                    validate_size(*size, self.limits.render_target, "render target size")?;
                }
                if self.entries.contains_key(id) {
                    return Err(Error::InvalidArgument("resource ID already exists"));
                }
                Ok(())
            }
            Resource::Write {
                id,
                region,
                stride,
                bytes,
            } => {
                self.validate_id(*id)?;
                let info = self
                    .entries
                    .get(id)
                    .ok_or(Error::InvalidArgument("write to unknown resource ID"))?;
                validate_write(*region, info.size, info.format, *stride, bytes.len())
            }
            Resource::Destroy(id) => {
                self.validate_id(*id)?;
                if self.entries.contains_key(id) {
                    Ok(())
                } else {
                    Err(Error::InvalidArgument("destroy of unknown resource ID"))
                }
            }
        }
    }

    pub fn commit_resource(&mut self, op: &Resource<'_>) -> Status {
        self.validate_resource(op)?;
        match op {
            Resource::Create {
                id,
                size,
                format,
                usage,
            } => {
                self.entries.insert(
                    *id,
                    ResourceInfo {
                        size: *size,
                        format: *format,
                        usage: *usage,
                    },
                );
            }
            Resource::Write { .. } => {}
            Resource::Destroy(id) => {
                self.entries.remove(id);
            }
        }
        Ok(())
    }

    pub fn validate_pass(&self, pass: &Pass<'_>, scene_size: Size) -> Status {
        let active_target = self.validate_target(pass.target, pass.damage, scene_size)?;
        let mut clips = 0usize;
        for draw in pass.draws {
            self.validate_draw(draw, active_target, &mut clips)?;
        }
        validate_balanced(clips)
    }

    /// Validates a pass of `batch` as `validate_pass` does, and that what it spans lies within
    /// the batch's arrays. Scrolls are left to the backend.
    pub fn validate_step(&self, batch: &Batch, step: &Step, scene_size: Size) -> Status {
        const OUTSIDE: Error = Error::InvalidArgument("pass reads outside its batch");
        let Step::Pass {
            target,
            damage,
            draws,
            ..
        } = *step
        else {
            return Ok(());
        };
        let damage = batch.damage.get(damage.range()).ok_or(OUTSIDE)?;
        let ops = batch.ops.get(draws.range()).ok_or(OUTSIDE)?;
        let active_target = self.validate_target(target, damage, scene_size)?;
        let mut clips = 0usize;
        for op in ops {
            let inside = match *op {
                Op::Radial { stops, .. } => batch.stops.get(stops.range()).is_some(),
                Op::Text { glyphs, .. } => batch.glyphs.get(glyphs.range()).is_some(),
                _ => true,
            };
            if !inside {
                return Err(OUTSIDE);
            }
            self.validate_draw(&batch.draw(op), active_target, &mut clips)?;
        }
        validate_balanced(clips)
    }

    // Checks the target and the damage against its size. Returns the texture drawn into, which
    // the pass may not read.
    fn validate_target(&self, target: Target, damage: &[Pixels], scene_size: Size) -> Result<Option<Id>, Error> {
        let target_size = match target {
            Target::Scene => scene_size,
            Target::Texture(id) => {
                self.validate_id(id)?;
                let info = self
                    .entries
                    .get(&id)
                    .ok_or(Error::InvalidArgument("unknown pass target ID"))?;
                if info.usage != Usage::RenderAndSample {
                    return Err(Error::InvalidArgument("pass target is not renderable"));
                }
                info.size
            }
        };
        if target_size[0] == 0 || target_size[1] == 0 {
            return Err(Error::InvalidArgument("pass target has zero size"));
        }
        for damage in damage {
            validate_pixels(*damage, target_size)?;
        }
        Ok(match target {
            Target::Scene => None,
            Target::Texture(id) => Some(id),
        })
    }

    fn validate_draw(&self, draw: &Draw<'_>, active_target: Option<Id>, clips: &mut usize) -> Status {
        match draw {
            Draw::Fill { rect, radius, .. } => {
                validate_rect(*rect)?;
                validate_nonnegative(*radius, "fill radius")?;
            }
            Draw::Stroke {
                rect,
                radius,
                width,
                ..
            } => {
                validate_rect(*rect)?;
                validate_nonnegative(*radius, "stroke radius")?;
                validate_nonnegative(*width, "stroke width")?;
            }
            Draw::Wedge {
                rect,
                start_rad,
                end_rad,
                ..
            } => {
                validate_rect(*rect)?;
                validate_finite(*start_rad, "wedge start")?;
                validate_finite(*end_rad, "wedge end")?;
            }
            Draw::Radial {
                rect,
                area,
                radius,
                stops,
            } => {
                validate_rect(*rect)?;
                validate_rect(*area)?;
                validate_nonnegative(*radius, "radial radius")?;
                let mut previous = f32::NEG_INFINITY;
                for (position, _) in *stops {
                    if !position.is_finite() || *position < previous {
                        return Err(Error::InvalidArgument(
                            "radial stops must be finite and ordered",
                        ));
                    }
                    previous = *position;
                }
            }
            Draw::Text { glyphs, lcd, .. } => {
                if let Some(params) = lcd {
                    for value in params.gamma_ratios.iter().chain([
                        &params.contrast,
                        &params.gray_contrast,
                        &params.level,
                    ]) {
                        validate_finite(*value, "LCD text parameter")?;
                    }
                }
                let mut atlas: Option<(Id, ResourceInfo)> = None;
                for glyph in *glyphs {
                    if Some(glyph.atlas) == active_target {
                        return Err(Error::InvalidArgument(
                            "pass reads from its active target",
                        ));
                    }
                    let info = match atlas {
                        Some((id, info)) if id == glyph.atlas => info,
                        _ => atlas.insert((glyph.atlas, self.sampled(glyph.atlas)?)).1,
                    };
                    validate_pixels(glyph.src, info.size)?;
                    validate_rect(glyph.dst)?;
                }
            }
            Draw::Image {
                id,
                src,
                dst,
                opacity,
                invert,
                ..
            } => {
                if Some(*id) == active_target {
                    return Err(Error::InvalidArgument("pass reads from its active target"));
                }
                let info = self.sampled(*id)?;
                validate_pixels(*src, info.size)?;
                validate_rect(*dst)?;
                validate_unit(*opacity, "image opacity")?;
                validate_unit(*invert, "image invert")?;
            }
            Draw::Shadow {
                rect,
                radius,
                offset,
                blur,
                spread,
                ..
            } => {
                validate_rect(*rect)?;
                validate_finite(*spread, "shadow spread")?;
                validate_nonnegative(*radius, "shadow radius")?;
                validate_finite(offset[0], "shadow x offset")?;
                validate_finite(offset[1], "shadow y offset")?;
                validate_nonnegative(*blur, "shadow blur")?;
            }
            Draw::Backdrop { rect, radius, blur } => {
                validate_rect(*rect)?;
                validate_nonnegative(*radius, "backdrop radius")?;
                validate_nonnegative(*blur, "backdrop blur")?;
            }
            Draw::PushClip { rect, radius } => {
                validate_rect(*rect)?;
                validate_nonnegative(*radius, "clip radius")?;
                *clips = clips
                    .checked_add(1)
                    .ok_or(Error::InvalidArgument("clip stack overflow"))?;
            }
            Draw::PopClip => {
                *clips = clips
                    .checked_sub(1)
                    .ok_or(Error::InvalidArgument("clip stack underflow"))?;
            }
        }
        Ok(())
    }

    fn sampled(&self, id: Id) -> Result<ResourceInfo, Error> {
        self.validate_id(id)?;
        let info = self
            .entries
            .get(&id)
            .ok_or(Error::InvalidArgument("read from unknown resource ID"))?;
        if !matches!(info.usage, Usage::Sampled | Usage::RenderAndSample) {
            return Err(Error::InvalidArgument("resource is not sampleable"));
        }
        Ok(*info)
    }

    fn validate_id(&self, id: Id) -> Status {
        if id.window != self.window {
            return Err(Error::InvalidArgument(
                "resource ID belongs to another window",
            ));
        }
        if id.generation != self.generation {
            return Err(Error::InvalidArgument("stale resource ID generation"));
        }
        Ok(())
    }
}

pub fn validate_write(
    region: Pixels,
    size: Size,
    format: Format,
    stride: usize,
    byte_len: usize,
) -> Status {
    validate_pixels(region, size)?;
    if region.w == 0 || region.h == 0 {
        return Ok(());
    }
    let row_bytes = usize::try_from(region.w)
        .ok()
        .and_then(|w| w.checked_mul(format.bytes_per_pixel()))
        .ok_or(Error::InvalidArgument("write row size overflow"))?;
    if stride < row_bytes {
        return Err(Error::InvalidArgument("write stride is smaller than a row"));
    }
    let preceding_rows = usize::try_from(region.h - 1)
        .ok()
        .and_then(|h| h.checked_mul(stride))
        .ok_or(Error::InvalidArgument("write byte size overflow"))?;
    let required = preceding_rows
        .checked_add(row_bytes)
        .ok_or(Error::InvalidArgument("write byte size overflow"))?;
    if byte_len < required {
        return Err(Error::InvalidArgument("write data is too short"));
    }
    Ok(())
}

fn validate_balanced(clips: usize) -> Status {
    if clips != 0 {
        return Err(Error::InvalidArgument("unbalanced clip stack"));
    }
    Ok(())
}

fn validate_size(size: Size, limit: Size, what: &'static str) -> Status {
    if size[0] == 0 || size[1] == 0 || size[0] > limit[0] || size[1] > limit[1] {
        return Err(Error::InvalidArgument(what));
    }
    Ok(())
}

fn validate_pixels(region: Pixels, size: Size) -> Status {
    if region.x < 0 || region.y < 0 {
        return Err(Error::InvalidArgument("pixel region has a negative origin"));
    }
    let right = u32::try_from(region.x)
        .ok()
        .and_then(|x| x.checked_add(region.w))
        .ok_or(Error::InvalidArgument("pixel region overflow"))?;
    let bottom = u32::try_from(region.y)
        .ok()
        .and_then(|y| y.checked_add(region.h))
        .ok_or(Error::InvalidArgument("pixel region overflow"))?;
    if right > size[0] || bottom > size[1] {
        return Err(Error::InvalidArgument(
            "pixel region is outside its resource",
        ));
    }
    Ok(())
}

fn validate_rect(rect: Rect) -> Status {
    validate_finite(rect.x, "rectangle x")?;
    validate_finite(rect.y, "rectangle y")?;
    validate_finite(rect.w, "rectangle width")?;
    validate_finite(rect.h, "rectangle height")?;
    if rect.w < 0.0 || rect.h < 0.0 {
        return Err(Error::InvalidArgument("rectangle has a negative size"));
    }
    Ok(())
}

fn validate_finite(value: f32, what: &'static str) -> Status {
    if value.is_finite() {
        Ok(())
    } else {
        Err(Error::InvalidArgument(what))
    }
}

fn validate_nonnegative(value: f32, what: &'static str) -> Status {
    validate_finite(value, what)?;
    if value < 0.0 {
        Err(Error::InvalidArgument(what))
    } else {
        Ok(())
    }
}

fn validate_unit(value: f32, what: &'static str) -> Status {
    validate_finite(value, what)?;
    if !(0.0..=1.0).contains(&value) {
        Err(Error::InvalidArgument(what))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockBackend {
        acquired: Acquire,
        aborts: usize,
        presents: usize,
        present_error: Option<Error>,
        submit_error: Option<Error>,
        lost: bool,
    }

    impl Backend for MockBackend {
        fn limits(&self) -> Limits {
            Limits {
                texture: [4096, 4096],
                render_target: [4096, 4096],
            }
        }

        fn configure(&mut self, _: &Config) -> Result<Pacing, Error> {
            Ok(Pacing::HostTimed)
        }

        fn accepts(&self, _: Format, _: Usage) -> bool {
            true
        }

        fn resource(&mut self, _: Resource<'_>) -> Status {
            Ok(())
        }

        fn acquire(&mut self) -> Result<Acquire, Error> {
            Ok(self.acquired)
        }

        fn submit(&mut self, _: Pass<'_>) -> Status {
            if let Some(error) = self.submit_error.take() {
                self.lost = matches!(error, Error::DeviceLost | Error::SurfaceLost);
                Err(error)
            } else {
                Ok(())
            }
        }

        fn present(&mut self, _: &[Pixels]) -> Status {
            self.presents += 1;
            self.present_error.take().map_or(Ok(()), Err)
        }

        fn abort(&mut self) {
            self.aborts += 1;
        }
    }

    fn ready_backend() -> MockBackend {
        MockBackend {
            acquired: Acquire::Ready(Contents::Previous),
            aborts: 0,
            presents: 0,
            present_error: None,
            submit_error: None,
            lost: false,
        }
    }

    #[test]
    fn frame_pending_does_not_abort_and_ready_drop_does() {
        let mut pending = ready_backend();
        pending.acquired = Acquire::Pending;
        assert!(Frame::acquire(&mut pending).unwrap().is_none());
        assert_eq!(pending.aborts, 0);

        let mut ready = ready_backend();
        let (contents, frame) = Frame::acquire(&mut ready).unwrap().unwrap();
        assert_eq!(contents, Contents::Previous);
        drop(frame);
        assert_eq!(ready.aborts, 1);
    }

    #[test]
    fn frame_present_disarms_before_returning() {
        let mut backend = ready_backend();
        let (_, frame) = Frame::acquire(&mut backend).unwrap().unwrap();
        frame.present(&[]).unwrap();
        assert_eq!(backend.presents, 1);
        assert_eq!(backend.aborts, 0);
    }

    #[test]
    fn failed_present_still_disarms_the_guard() {
        let mut backend = ready_backend();
        backend.present_error = Some(Error::SurfaceLost);
        let (_, frame) = Frame::acquire(&mut backend).unwrap().unwrap();
        assert_eq!(frame.present(&[]), Err(Error::SurfaceLost));
        assert_eq!(backend.presents, 1);
        assert_eq!(backend.aborts, 0);
    }

    #[test]
    fn frame_drop_after_device_loss_aborts_without_erasing_loss() {
        let mut backend = ready_backend();
        backend.submit_error = Some(Error::DeviceLost);
        let (_, mut frame) = Frame::acquire(&mut backend).unwrap().unwrap();
        let empty: [Draw<'_>; 0] = [];
        let pass = Pass {
            target: Target::Scene,
            origin: [0, 0],
            load: Load::Keep,
            damage: &[],
            draws: &empty,
        };
        assert_eq!(frame.submit(pass), Err(Error::DeviceLost));
        assert_eq!(frame.submit(pass), Err(Error::DeviceLost));
        drop(frame);
        assert_eq!(backend.aborts, 1);
        assert!(backend.lost);
    }

    #[test]
    fn present_after_device_loss_returns_the_loss_and_aborts() {
        let mut backend = ready_backend();
        backend.submit_error = Some(Error::SurfaceLost);
        let (_, mut frame) = Frame::acquire(&mut backend).unwrap().unwrap();
        let draws: [Draw<'_>; 0] = [];
        let pass = Pass {
            target: Target::Scene,
            origin: [0, 0],
            load: Load::Keep,
            damage: &[],
            draws: &draws,
        };
        assert_eq!(frame.submit(pass), Err(Error::SurfaceLost));
        assert_eq!(frame.present(&[]), Err(Error::SurfaceLost));
        assert_eq!(backend.presents, 0);
        assert_eq!(backend.aborts, 1);
    }

    #[test]
    fn write_validation_checks_bounds_stride_and_required_bytes() {
        let region = Pixels {
            x: 1,
            y: 1,
            w: 2,
            h: 2,
        };
        assert_eq!(
            validate_write(region, [8, 8], Format::Rgba8, 12, 20),
            Ok(())
        );
        assert_eq!(
            validate_write(region, [8, 8], Format::Rgba8, 7, 20),
            Err(Error::InvalidArgument("write stride is smaller than a row"))
        );
        assert_eq!(
            validate_write(region, [8, 8], Format::Rgba8, 12, 19),
            Err(Error::InvalidArgument("write data is too short"))
        );
        assert_eq!(
            validate_write(
                Pixels {
                    x: 7,
                    y: 0,
                    w: 2,
                    h: 1,
                },
                [8, 8],
                Format::Mask8,
                2,
                2
            ),
            Err(Error::InvalidArgument(
                "pixel region is outside its resource"
            ))
        );
    }

    #[test]
    fn empty_write_needs_no_bytes_but_stays_in_bounds() {
        let empty = Pixels {
            x: 8,
            y: 3,
            w: 0,
            h: 5,
        };
        assert_eq!(validate_write(empty, [8, 8], Format::Bgra8, 0, 0), Ok(()));
    }

    #[test]
    fn resource_table_commits_only_valid_resource_transitions() {
        let id = Id::new(1, 2, 3);
        let mut table = ResourceTable::new(
            1,
            2,
            Limits {
                texture: [128, 128],
                render_target: [64, 64],
            },
        );
        let create = Resource::Create {
            id,
            size: [32, 24],
            format: Format::Bgra8,
            usage: Usage::RenderAndSample,
        };
        assert_eq!(table.validate_resource(&create), Ok(()));
        assert_eq!(table.get(id), None);
        table.commit_resource(&create).unwrap();
        assert_eq!(table.get(id).unwrap().size, [32, 24]);

        let bytes = [0; 16];
        let write = Resource::Write {
            id,
            region: Pixels {
                x: 1,
                y: 1,
                w: 2,
                h: 2,
            },
            stride: 8,
            bytes: &bytes,
        };
        assert_eq!(table.validate_resource(&write), Ok(()));
        let other_window = Resource::Destroy(Id::new(9, 2, 3));
        assert_eq!(
            table.validate_resource(&other_window),
            Err(Error::InvalidArgument(
                "resource ID belongs to another window"
            ))
        );
        table.commit_resource(&Resource::Destroy(id)).unwrap();
        assert_eq!(table.get(id), None);
    }

    #[test]
    fn pass_validation_checks_clips_sampling_and_radial_stops() {
        let target = Id::new(4, 1, 1);
        let image = Id::new(4, 1, 2);
        let mut table = ResourceTable::new(
            4,
            1,
            Limits {
                texture: [256, 256],
                render_target: [128, 128],
            },
        );
        table
            .commit_resource(&Resource::Create {
                id: target,
                size: [64, 64],
                format: Format::Rgba8,
                usage: Usage::RenderAndSample,
            })
            .unwrap();
        table
            .commit_resource(&Resource::Create {
                id: image,
                size: [16, 16],
                format: Format::Bgra8,
                usage: Usage::Sampled,
            })
            .unwrap();

        let draws = [
            Draw::PushClip {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 32.0,
                    h: 32.0,
                },
                radius: 4.0,
            },
            Draw::Image {
                id: image,
                src: Pixels {
                    x: 0,
                    y: 0,
                    w: 16,
                    h: 16,
                },
                dst: Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 16.0,
                    h: 16.0,
                },
                filter: Filter::Linear,
                opacity: 1.0,
                tint: None,
                invert: 0.0,
            },
            Draw::PopClip,
        ];
        let pass = Pass {
            target: Target::Texture(target),
            origin: [0, 0],
            load: Load::Clear([0, 0, 0, 0]),
            damage: &[],
            draws: &draws,
        };
        assert_eq!(table.validate_pass(&pass, [64, 64]), Ok(()));

        let unbalanced = [Draw::PopClip];
        let invalid_pass = Pass {
            draws: &unbalanced,
            ..pass
        };
        assert_eq!(
            table.validate_pass(&invalid_pass, [64, 64]),
            Err(Error::InvalidArgument("clip stack underflow"))
        );

        let stops = [(0.8, [0, 0, 0, 0]), (0.2, [0, 0, 0, 0])];
        let gradient = [Draw::Radial {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                w: 10.0,
                h: 10.0,
            },
            area: Rect {
                x: 0.0,
                y: 0.0,
                w: 10.0,
                h: 10.0,
            },
            radius: 2.0,
            stops: &stops,
        }];
        let invalid_pass = Pass {
            draws: &gradient,
            ..pass
        };
        assert_eq!(
            table.validate_pass(&invalid_pass, [64, 64]),
            Err(Error::InvalidArgument(
                "radial stops must be finite and ordered"
            ))
        );
    }

    #[test]
    fn a_step_is_validated_as_its_pass_and_inside_its_batch() {
        let atlas = Id::new(4, 1, 2);
        let mut table = ResourceTable::new(
            4,
            1,
            Limits {
                texture: [256, 256],
                render_target: [128, 128],
            },
        );
        table
            .commit_resource(&Resource::Create {
                id: atlas,
                size: [16, 16],
                format: Format::Mask8,
                usage: Usage::Sampled,
            })
            .unwrap();
        let rect = Rect { x: 0.0, y: 0.0, w: 8.0, h: 8.0 };
        let span = |start, len| Span { start, len };
        let pass = |damage, draws| Step::Pass { target: Target::Scene, origin: [0, 0], load: Load::Keep, damage, draws };
        let mut batch = Batch {
            ops: vec![
                Op::PushClip { rect, radius: 2.0 },
                Op::Text { glyphs: span(0, 1), color: [1, 2, 3, 255], lcd: true },
                Op::Radial { rect, area: rect, radius: 1.0, stops: span(0, 2) },
                Op::PopClip,
            ],
            glyphs: vec![Glyph { atlas, src: Pixels { x: 0, y: 0, w: 4, h: 4 }, dst: rect, kind: GlyphKind::Coverage }],
            stops: vec![(0.0, [0, 0, 0, 255]), (1.0, [255; 4])],
            damage: vec![Pixels { x: 0, y: 0, w: 8, h: 8 }],
            ..Batch::default()
        };
        let step = pass(span(0, 1), span(0, 4));
        assert_eq!(table.validate_step(&batch, &step, [64, 64]), Ok(()));
        // Read from the batch, the draws are those a lent pass carries, and validate the same.
        let draws: Vec<Draw<'_>> = batch.ops.iter().map(|op| batch.draw(op)).collect();
        assert_eq!(draws[1], Draw::Text { glyphs: &batch.glyphs, color: [1, 2, 3, 255], lcd: Some(&batch.lcd) });
        assert_eq!(draws[2], Draw::Radial { rect, area: rect, radius: 1.0, stops: &batch.stops });
        let lent = Pass { target: Target::Scene, origin: [0, 0], load: Load::Keep, damage: &batch.damage, draws: &draws };
        assert_eq!(table.validate_pass(&lent, [64, 64]), Ok(()));
        assert_eq!(
            table.validate_step(&batch, &pass(span(0, 1), span(0, 3)), [64, 64]),
            Err(Error::InvalidArgument("unbalanced clip stack"))
        );
        let outside = Err(Error::InvalidArgument("pass reads outside its batch"));
        assert_eq!(table.validate_step(&batch, &pass(span(0, 2), span(0, 4)), [64, 64]), outside);
        assert_eq!(table.validate_step(&batch, &pass(span(0, 1), span(2, 3)), [64, 64]), outside);
        batch.ops[1] = Op::Text { glyphs: span(1, 1), color: [0; 4], lcd: false };
        assert_eq!(table.validate_step(&batch, &step, [64, 64]), outside);
        // A scroll is the backend's to check.
        let scroll = Step::Scroll { source: Pixels { x: 0, y: 0, w: 0, h: 0 }, dy: 0 };
        assert_eq!(table.validate_step(&batch, &scroll, [64, 64]), Ok(()));
    }
}
