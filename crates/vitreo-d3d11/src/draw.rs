use super::device::{BindFlags, Device, GpuTexture, Tally};
use super::ffi::{
    create_blend_state, create_buffer, create_input_layout, create_rasterizer_state,
    create_sampler, create_shader, ClearRenderTarget, DrawInstanced, IASetInputLayout,
    IASetPrimitiveTopology, IASetVertexBuffers, Map, MappedSubresource, OMSetBlendState,
    OMSetRenderTargets, PSSetSamplers, PSSetShader, PSSetShaderResources, RSSetScissorRects,
    RSSetState, RSSetViewports, ScissorRect, Unmap, UpdateSubresource, VSSetConstantBuffers,
    VSSetShader, Viewport,
};
use vitreo_core::com::{method, ComPtr};
use vitreo_core::render::{Color as RenderColor, Filter, GlyphKind, LcdParams, Pixels as RenderPixels, Rect as RenderRect};
use vitreo_core::Rect;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

const INSTANCE_CAPACITY: usize = 1024;
// Must match BATCH_SLOTS in the pixel shader (starting at GLYPH_SLOT).
const GLYPH_PAGES: usize = 32;
const GLYPH_SLOT: u32 = 2;
// An image instance read from t0 (a lent native frame) instead of a batch slot.
pub(super) const SOURCE_SLOT: u32 = u32::MAX;
const INSTANCE_BYTES: usize = size_of::<Instance>();
const SURFACE_BUDGET: usize = 128 * 1024 * 1024;
pub(super) const SHADOW_BUDGET: usize = 32 * 1024 * 1024;
pub(super) const MAX_EFFECT_PIXELS: i64 = 16 * 1024 * 1024;

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Instance {
    pub(super) rect: [f32; 4],
    pub(super) color: [f32; 4],
    pub(super) p0: [f32; 4],
    pub(super) p1: [f32; 4],
    pub(super) p2: [f32; 4],
    pub(super) kind: u32,
    // Target-local [l, t, r, b] clipped in the VS so clip changes don't break batches.
    pub(super) clip: [u16; 4],
    pub(super) page: u32,
}

const NO_CLIP: [u16; 4] = [0, 0, u16::MAX, u16::MAX];

impl Instance {
    pub(super) fn new(rect: Rect, color: u32, kind: u32) -> Self {
        Self {
            rect: [rect.x as f32, rect.y as f32, rect.w as f32, rect.h as f32],
            color: rgba(color, 1.0),
            p0: [0.0; 4],
            p1: [0.0; 4],
            p2: [0.0; 4],
            kind,
            clip: NO_CLIP,
            page: 0,
        }
    }
}

const PICTURE_ALONE: i64 = 256 * 256;

pub(super) const KERNEL: u32 = 12;

pub(super) struct SurfaceSlot {
    pub(super) texture: GpuTexture,
    pub(super) bytes: usize,
    pub(super) used: bool,
    pub(super) last_used: u64,
    pub(super) at: Instant,
}

pub(super) fn target_local(mut rect: Rect, origin: Rect) -> Rect {
    rect.x -= origin.x;
    rect.y -= origin.y;
    rect
}

pub(super) struct ShadowSlot {
    pub(super) texture: GpuTexture,
    pub(super) bytes: usize,
    pub(super) key: (u32, u32, i32, i32),
    pub(super) last_used: u64,
}


pub(crate) struct Group {
    underlay: usize,
    pub(super) rect: Rect,
    roi: Rect,
    corners: i32,
}

fn corner_squares(rect: Rect, r: i32) -> [(Rect, i32, i32); 4] {
    let right = rect.x + rect.w - r;
    let bottom = rect.y + rect.h - r;
    [
        (Rect { x: rect.x, y: rect.y, w: r, h: r }, 0, 0),
        (Rect { x: right, y: rect.y, w: r, h: r }, r, 0),
        (Rect { x: rect.x, y: bottom, w: r, h: r }, 0, r),
        (Rect { x: right, y: bottom, w: r, h: r }, r, r),
    ]
}

pub(crate) struct Draw {
    vertex_shader: ComPtr,
    pixel_shader: ComPtr,
    picture_shader: ComPtr,
    kernel_shader: ComPtr,
    shader: *mut c_void,
    blending: *mut c_void,
    blend: ComPtr,
    plain_blend: ComPtr,
    input_layout: ComPtr,
    instance_buffer: ComPtr,
    instance_cursor: usize,
    cached_instance_start: usize,
    cached_instances: Vec<Instance>,
    target_buffer: ComPtr,
    target_size: (u32, u32),
    context_revision: Option<u64>,
    bound_target: (*mut c_void, u64),
    scissor: Option<ScissorRect>,
    sampler: *mut c_void,
    opaque_blend: ComPtr,
    rasterizer: ComPtr,
    clamp_sampler: ComPtr,
    nearest_sampler: ComPtr,
    pub(super) mirror_sampler: ComPtr,
    generation: u64,
    pub(super) clip: Rect,
    pub(super) target_override: Option<(*const GpuTexture, Rect)>,
    // The layer drawn into was cleared opaque: subpixel text blends against it as on the scene.
    target_opaque: bool,
    pending: Vec<Instance>,
    pending_srv: *mut c_void,
    pub(super) pending_nearest: bool,
    // Persistent shader-slot bindings kept across batches to avoid breaking on page/image switches.
    pages: Vec<*mut c_void>,
    pages_bound: bool,
    last_page: (*mut c_void, u32),
    pub(super) surfaces: Vec<Option<SurfaceSlot>>,
    pub(super) shadows: Vec<ShadowSlot>,
    pub(super) surface_bytes: usize,
    pub(super) shadow_bytes: usize,
    pub(super) clock: u64,
}

impl Draw {
    pub(crate) fn new(device: &Device) -> Result<Self, String> {
        let raw_device = device.raw_device();
        let vertex_bytes = include_bytes!("draw/quad_vs_10.0.26100.cso");
        let pixel_bytes = include_bytes!("draw/quad_ps_10.0.26100.cso");
        let vertex_shader = create_shader(raw_device, 12, vertex_bytes)?;
        let pixel_shader = create_shader(raw_device, 15, pixel_bytes)?;
        let picture_shader = create_shader(raw_device, 15, include_bytes!("draw/picture_ps_10.0.26100.cso"))?;
        let kernel_shader = create_shader(raw_device, 15, include_bytes!("draw/kernel_ps_10.0.26100.cso"))?;
        let blend = create_blend_state(raw_device, true, true)?;
        let plain_blend = create_blend_state(raw_device, true, false)?;
        let input_layout = create_input_layout(raw_device, vertex_bytes)?;
        let instance_buffer = create_buffer(
            raw_device,
            (INSTANCE_CAPACITY * INSTANCE_BYTES) as u32,
            1,
            2,
            0x10000,
        )?;
        let target_buffer = create_buffer(raw_device, 16, 4, 0, 0)?;
        let opaque_blend = create_blend_state(raw_device, false, false)?;
        let rasterizer = create_rasterizer_state(raw_device)?;
        let clamp_sampler = create_sampler(raw_device, 3, 0x15)?;
        let nearest_sampler = create_sampler(raw_device, 3, 0x00)?;
        let mirror_sampler = create_sampler(raw_device, 2, 0x15)?;
        let (width, height) = device.scene_size();
        let clip = Rect { x: 0, y: 0, w: width as i32, h: height as i32 };
        Ok(Self {
            vertex_shader,
            pixel_shader,
            picture_shader,
            kernel_shader,
            shader: null_mut(),
            blending: null_mut(),
            blend,
            plain_blend,
            input_layout,
            instance_buffer,
            instance_cursor: 0,
            cached_instance_start: 0,
            cached_instances: Vec::new(),
            target_buffer,
            target_size: (0, 0),
            context_revision: None,
            bound_target: (null_mut(), 0),
            scissor: None,
            sampler: null_mut(),
            opaque_blend,
            rasterizer,
            clamp_sampler,
            nearest_sampler,
            mirror_sampler,
            generation: device.generation(),
            clip,
            target_override: None,
            target_opaque: false,
            pending: Vec::with_capacity(INSTANCE_CAPACITY),
            pending_srv: null_mut(),
            pending_nearest: false,
            pages: Vec::with_capacity(GLYPH_PAGES),
            pages_bound: false,
            last_page: (null_mut(), 0),
            surfaces: Vec::new(),
            shadows: Vec::new(),
            surface_bytes: 0,
            shadow_bytes: 0,
            clock: 0,
        })
    }

    pub(crate) fn set_clip(&mut self, clip: Rect) {
        self.clip = clip;
    }

    pub(crate) fn rounded(
        &mut self,
        device: &Device,
        rect: Rect,
        color: u32,
        alpha: f32,
        radius: i32,
    ) -> Result<(), String> {
        if alpha <= 0.0 || rect.w <= 0 || rect.h <= 0 {
            return Ok(());
        }
        let mut item = Instance::new(rect, color, 1);
        item.p0 = [
            radius.max(0).min(rect.w / 2).min(rect.h / 2) as f32,
            0.0,
            alpha.clamp(0.0, 1.0),
            0.0,
        ];
        self.queue(device, item)
    }

    pub(crate) fn stroke_alpha(
        &mut self,
        device: &Device,
        rect: Rect,
        color: u32,
        radius: i32,
        width: i32,
        alpha: f32,
    ) -> Result<(), String> {
        if width <= 0 || rect.w <= 0 || rect.h <= 0 || alpha <= 0.0 {
            return Ok(());
        }
        let mut item = Instance::new(rect, color, 2);
        item.p0 = [
            radius.max(0).min(rect.w / 2).min(rect.h / 2) as f32,
            width as f32,
            alpha.clamp(0.0, 1.0),
            0.0,
        ];
        self.queue(device, item)
    }

    pub(crate) fn radial_stops(
        &mut self,
        device: &Device,
        rect: RenderRect,
        area: RenderRect,
        radius: f32,
        stops: &[(f32, RenderColor)],
    ) -> Result<(), String> {
        let Some(&first) = stops.first() else { return Ok(()); };
        if rect.w <= 0.0 || rect.h <= 0.0 || area.w <= 0.0 || area.h <= 0.0 {
            return Ok(());
        }
        let mut item = Instance::new(Rect { x: 0, y: 0, w: 0, h: 0 }, 0, 11);
        item.rect = [rect.x, rect.y, rect.w, rect.h];
        item.p0[0] = radius;
        item.p1 = [area.x, area.y, area.w, area.h];
        if let &[(start, inner), (end, outer)] = stops {
            if inner[3] == 255 && outer[3] == 255 && area.w >= 1.0 && area.h >= 1.0 {
                item.kind = 3;
                item.color = inner.map(|channel| f32::from(channel) / 255.0);
                item.p0 = [radius, 0.0, 1.0, start];
                item.p2 = [
                    f32::from(outer[0]) / 255.0,
                    f32::from(outer[1]) / 255.0,
                    f32::from(outer[2]) / 255.0,
                    end,
                ];
                return self.queue(device, item);
            }
        }
        let mut segment = |start: (f32, RenderColor), end: (f32, RenderColor), range: f32| {
            item.color = start.1.map(|channel| f32::from(channel) / 255.0);
            item.p0[1] = range;
            item.p0[2] = f32::from(end.1[3]) / 255.0;
            item.p0[3] = start.0;
            item.p2 = [
                f32::from(end.1[0]) / 255.0,
                f32::from(end.1[1]) / 255.0,
                f32::from(end.1[2]) / 255.0,
                end.0,
            ];
            self.queue(device, item)
        };
        segment(first, first, -1.0)?;
        for pair in stops.windows(2) {
            if pair[0].0 < pair[1].0 {
                segment(pair[0], pair[1], 0.0)?;
            }
        }
        let last = *stops.last().unwrap();
        segment(last, last, 1.0)
    }

    pub(crate) fn wedge_alpha(
        &mut self,
        device: &Device,
        rect: Rect,
        a0: f32,
        a1: f32,
        color: u32,
        alpha: f32,
    ) -> Result<(), String> {
        if rect.w <= 0 || rect.h <= 0 || alpha <= 0.0 {
            return Ok(());
        }
        let (s0, c0) = a0.sin_cos();
        let (s1, c1) = a1.sin_cos();
        let mut item = Instance::new(rect, color, 4);
        item.p0[2] = alpha;
        item.p1 = [s0, c0, s1, c1];
        self.queue(device, item)
    }

    // Unowned (lent native) textures bypass batch slots and bind at t0 since they aren't tracked by release_page.
    pub(crate) fn image_resource(
        &mut self,
        device: &Device,
        texture: &GpuTexture,
        owned: bool,
        src: RenderPixels,
        dst: RenderRect,
        filter: Filter,
        opacity: f32,
        tint: Option<RenderColor>,
        invert: f32,
    ) -> Result<(), String> {
        if dst.w <= 0.0 || dst.h <= 0.0 || opacity <= 0.0 {
            return Ok(());
        }
        let nearest = filter == Filter::Nearest;
        if self.pending_nearest != nearest {
            self.flush(device)?;
            self.pending_nearest = nearest;
        }
        let rect = dst.to_pixel_rect();
        let (color, tint_alpha) = tint.map_or((0xffffff, 1.0), render_color);
        let mut item = Instance::new(rect, color, 5);
        item.p0 = [0.0, 0.0, (opacity * tint_alpha).clamp(0.0, 1.0), invert.clamp(0.0, 1.0)];
        item.p1[3] = if tint.is_some() { 1.0 } else { 0.0 };
        item.p2 = [
            src.x as f32 / texture.width() as f32,
            src.y as f32 / texture.height() as f32,
            src.w as f32 / texture.width() as f32,
            src.h as f32 / texture.height() as f32,
        ];
        // Large plain images get their own draw call to use the dedicated picture shader.
        let shown = rect.intersect(self.clip);
        let alone = owned && tint.is_none() && invert <= 0.0 && shown.w as i64 * shown.h as i64 >= PICTURE_ALONE;
        if alone {
            self.flush(device)?;
        }
        if alone || !owned {
            item.page = SOURCE_SLOT;
            self.queue_textured(device, item, texture.raw_srv())?;
            return if alone { self.flush(device) } else { Ok(()) };
        }
        item.page = self.page_slot(device, texture.raw_srv())?;
        self.queue(device, item)
    }

    pub(crate) fn warm(&mut self, device: &Device) -> Result<(), String> {
        let texture = device.create_texture(1, 1, BindFlags::RENDER_TARGET | BindFlags::SHADER_RESOURCE)
            .map_err(|error| error.to_string())?;
        let pixel = Rect { x: 0, y: 0, w: 1, h: 1 };
        for kind in [0, 5, KERNEL] {
            let mut item = Instance::new(pixel, 0, kind);
            item.page = SOURCE_SLOT;
            self.draw_now(device, &[item], texture.raw_rtv(), (1, 1), pixel, null_mut(), null_mut(), kind == KERNEL, false)?;
        }
        device.flush();
        Ok(())
    }

    pub(crate) fn text_glyph(
        &mut self,
        device: &Device,
        texture: &GpuTexture,
        src: RenderPixels,
        dst: RenderRect,
        kind: GlyphKind,
        color: RenderColor,
        lcd: Option<LcdParams>,
        clip: Rect,
    ) -> Result<(), String> {
        if kind == GlyphKind::Color {
            return self.image_resource(device, texture, true, src, dst, Filter::Linear,
                color[3] as f32 / 255.0, None, 0.0);
        }
        let rect = dst.to_pixel_rect();
        let visible = rect.intersect(clip);
        if visible.w <= 0 || visible.h <= 0 {
            return Ok(());
        }
        let (rgb, alpha) = render_color(color);
        if alpha <= 0.0 {
            return Ok(());
        }
        let params = lcd.unwrap_or_default();
        let mut item = Instance::new(visible, rgb, 10);
        item.page = self.page_slot(device, texture.raw_srv())?;
        let transparent = self.layer_bounds().is_some() && !self.target_opaque;
        let gray = if transparent || kind != GlyphKind::Lcd { 1.0 } else { 0.0 };
        item.p0 = [gray, params.contrast, params.gray_contrast, if kind == GlyphKind::Lcd { params.level } else { 0.0 }];
        item.p1 = [
            (src.x as i32 + visible.x - rect.x) as f32,
            (src.y as i32 + visible.y - rect.y) as f32,
            0.0,
            0.0,
        ];
        item.p2 = params.gamma_ratios;
        self.queue(device, item)
    }

    pub(super) fn page_slot(&mut self, device: &Device, page: *mut c_void) -> Result<u32, String> {
        if self.last_page.0 == page {
            return Ok(self.last_page.1);
        }
        device.tally().add(Tally::PAGE_SWITCHES, 1);
        let slot = match self.pages.iter().position(|&bound| bound == page) {
            Some(slot) => slot,
            None => {
                if self.pages.len() == GLYPH_PAGES {
                    self.flush(device)?;
                    self.pages.clear();
                }
                self.pages.push(page);
                self.pages_bound = false;
                self.pages.len() - 1
            }
        };
        self.last_page = (page, slot as u32);
        Ok(slot as u32)
    }

    // Unbind before destroy (context holds a ref) or rendering into it (D3D11 silently unbinds SRV hazards).
    pub(crate) fn release_page(&mut self, device: &Device, page: *mut c_void) -> Result<(), String> {
        if !self.pages.contains(&page) {
            return Ok(());
        }
        self.flush(device)?;
        self.forget_pages();
        let empty = [null_mut(); GLYPH_PAGES];
        let context = device.raw_context();
        unsafe {
            method::<PSSetShaderResources>(context, 8)(context, GLYPH_SLOT, GLYPH_PAGES as u32, empty.as_ptr());
        }
        Ok(())
    }

    fn forget_pages(&mut self) {
        self.pages.clear();
        self.pages_bound = false;
        self.last_page = (null_mut(), 0);
    }

    pub(crate) fn clear_rect(
        &mut self,
        device: &Device,
        rect: Rect,
        color: RenderColor,
    ) -> Result<(), String> {
        if rect.w <= 0 || rect.h <= 0 {
            return Ok(());
        }
        self.flush(device)?;
        let target = self.target(device);
        let size = (target.width(), target.height());
        let bounds = self.layer_bounds().unwrap_or(Rect { x: 0, y: 0, w: size.0 as i32, h: size.1 as i32 });
        let local = target_local(rect, bounds);
        let whole = local.contains_rect(Rect { x: 0, y: 0, w: size.0 as i32, h: size.1 as i32 });
        if whole && matches!(color[3], 0 | 255) {
            let color = if color[3] == 0 { [0.0; 4] } else { color.map(|channel| f32::from(channel) / 255.0) };
            device.note_draw(target.raw_rtv());
            let context = device.raw_context();
            unsafe { method::<ClearRenderTarget>(context, 50)(context, target.raw_rtv(), color.as_ptr()) };
            return Ok(());
        }
        let (rgb, alpha) = render_color(color);
        let mut item = Instance::new(local, rgb, 0);
        item.p0[2] = alpha;
        let clip = local.intersect(Rect { x: 0, y: 0, w: size.0 as i32, h: size.1 as i32 });
        self.draw_now(device, std::slice::from_ref(&item), target.raw_rtv(), size, clip,
            null_mut(), null_mut(), true, false)
    }

    pub(crate) fn layer_bounds(&self) -> Option<Rect> {
        self.target_override.map(|(_, origin)| origin)
    }

    // Blur samples the current layer only if it is full-window opaque; otherwise it samples the scene.
    pub(super) fn under<'a>(&'a self, device: &'a Device) -> &'a GpuTexture {
        match self.layer_bounds() {
            Some(layer) if self.target_opaque && (layer.x, layer.y) == (0, 0) => self.target(device),
            _ => device.scene(),
        }
    }

    pub(super) fn target<'a>(&'a self, device: &'a Device) -> &'a GpuTexture {
        if let Some((target, _)) = self.target_override {
            unsafe { &*target }
        } else {
            device.scene()
        }
    }

    pub(crate) fn set_target_override(
        &mut self,
        device: &Device,
        target: Option<(&GpuTexture, Rect)>,
        opaque: bool,
    ) -> Result<(), String> {
        self.flush(device)?;
        if let Some((texture, _)) = target {
            self.release_page(device, texture.raw_srv())?;
        }
        self.target_override = target.map(|(texture, origin)| (texture as *const _, origin));
        self.target_opaque = opaque && target.is_some();
        Ok(())
    }

    pub(crate) fn discard_pending(&mut self) {
        self.pending.clear();
        self.pending_srv = null_mut();
        self.pending_nearest = false;
        self.target_override = None;
        self.target_opaque = false;
    }


    pub(crate) fn begin_group(&mut self, device: &Device, rect: Rect, radius: i32) -> Result<Group, String> {
        self.flush(device)?;
        let target = self.target(device);
        let viewport = self.layer_bounds().unwrap_or(Rect {
            x: 0, y: 0, w: target.width() as i32, h: target.height() as i32,
        });
        let rect = target_local(rect, viewport);
        let clip = target_local(self.clip, viewport);
        let roi = rect.intersect(Rect { x: 0, y: 0, ..viewport }).intersect(clip);
        let r = radius.clamp(0, (rect.w / 2).min(rect.h / 2));
        if roi.w <= 0 || roi.h <= 0 || r <= 0 {
            return Ok(Group { underlay: usize::MAX, rect, roi, corners: 0 });
        }
        // Only the corners differ from the plain children, so only they keep an underlay.
        let underlay = self.acquire_group_surface(device, Rect { x: 0, y: 0, w: 2 * r, h: 2 * r })?;
        let group = Group { underlay, rect, roi, corners: r };
        if let Err(error) = self.copy_group_corners(device, &group, underlay) {
            self.release_surface(underlay);
            return Err(error);
        }
        Ok(group)
    }

    pub(crate) fn end_group(&mut self, device: &Device, group: Group) -> Result<(), String> {
        if group.underlay == usize::MAX {
            return Ok(());
        }
        let result = self.flush(device).and_then(|()| self.end_corner_group(device, &group));
        self.release_surface(group.underlay);
        result
    }

    fn copy_group_corners(&self, device: &Device, group: &Group, surface: usize) -> Result<(), String> {
        let destination = &self.surfaces[surface].as_ref().unwrap().texture;
        for (square, qx, qy) in corner_squares(group.rect, group.corners) {
            let visible = square.intersect(group.roi);
            if visible.w > 0 && visible.h > 0 {
                device.copy_region(
                    self.target(device),
                    visible,
                    destination,
                    qx + visible.x - square.x,
                    qy + visible.y - square.y,
                ).map_err(|error| error.to_string())?;
            }
        }
        Ok(())
    }

    fn end_corner_group(&mut self, device: &Device, group: &Group) -> Result<(), String> {
        let underlay = &self.surfaces[group.underlay].as_ref().unwrap().texture;
        let (width, height, underlay_srv) = (underlay.width(), underlay.height(), underlay.raw_srv());
        let transparent = self.layer_bounds().is_some();
        let rendered = if transparent {
            let surface = self.acquire_surface(device, width, height)?;
            if let Err(error) = self.copy_group_corners(device, group, surface) {
                self.release_surface(surface);
                return Err(error);
            }
            Some(surface)
        } else {
            None
        };
        let target = self.target(device);
        let (rtv, size) = (target.raw_rtv(), (target.width(), target.height()));
        let mut corners = [Instance::new(group.rect, 0xffffff, 6); 4];
        let bounds = corners[0].rect;
        let mut count = 0;
        for (square, qx, qy) in corner_squares(group.rect, group.corners) {
            let visible = square.intersect(group.roi);
            if visible.w <= 0 || visible.h <= 0 {
                continue;
            }
            let mut item = if transparent {
                // Clip the quad to one corner but retain the full rounded mask.
                let mut item = Instance::new(group.rect, 0xffffff, 6);
                item.p0 = [1.0, group.corners as f32, 1.0, 0.0];
                item.clip = [
                    visible.x as u16,
                    visible.y as u16,
                    (visible.x + visible.w) as u16,
                    (visible.y + visible.h) as u16,
                ];
                item
            } else {
                let mut item = Instance::new(visible, 0xffffff, 6);
                item.p0 = [0.0, group.corners as f32, 1.0, 2.0];
                item.p2 = bounds;
                item
            };
            item.p1 = [(square.x - qx) as f32, (square.y - qy) as f32, width as f32, height as f32];
            corners[count] = item;
            count += 1;
        }
        let (source, auxiliary) = match rendered {
            Some(surface) => (self.surfaces[surface].as_ref().unwrap().texture.raw_srv(), underlay_srv),
            None => (underlay_srv, null_mut()),
        };
        let result = self.draw_now(
            device, &corners[..count], rtv, size, group.roi, source, auxiliary, transparent, false,
        );
        if let Some(surface) = rendered {
            self.release_surface(surface);
        }
        result
    }

    pub(crate) fn cancel_group(&mut self, group: Group) {
        if group.underlay != usize::MAX {
            self.release_surface(group.underlay);
        }
    }

    pub(crate) fn scroll(&mut self, device: &Device, rect: Rect, dy: i32) -> Result<(), String> {
        if dy == 0 {
            return Ok(());
        }
        self.flush(device)?;
        let (width, height) = device.scene_size();
        let roi = rect.intersect(Rect {
            x: 0,
            y: 0,
            w: width as i32,
            h: height as i32,
        });
        if roi.w <= 0 || roi.h <= 0 || dy.unsigned_abs() >= roi.h as u32 {
            return Ok(());
        }
        let scratch = self.acquire_surface(device, roi.w as u32, roi.h as u32)?;
        let result = (|| {
            let surface = &self.surfaces[scratch].as_ref().unwrap().texture;
            device
                .copy_region(device.scene(), roi, surface, 0, 0)
                .map_err(|error| error.to_string())?;
            let offset = dy.unsigned_abs() as i32;
            let source_y = if dy < 0 { offset } else { 0 };
            let destination_y = if dy > 0 { offset } else { 0 };
            let copy = Rect {
                x: 0,
                y: source_y,
                w: roi.w,
                h: roi.h - offset,
            };
            device
                .copy_region(surface, copy, device.scene(), roi.x, roi.y + destination_y)
                .map_err(|error| error.to_string())
        })();
        self.release_surface(scratch);
        result
    }

    pub(crate) fn flush(&mut self, device: &Device) -> Result<(), String> {
        if self.pending.is_empty() {
            return Ok(());
        }
        self.check_generation(device)?;
        let mut pending = std::mem::take(&mut self.pending);
        let target = self.target(device);
        let clip = Rect { x: 0, y: 0, w: target.width() as i32, h: target.height() as i32 };
        let result = self.draw_now(
            device,
            &pending,
            target.raw_rtv(),
            (target.width(), target.height()),
            clip,
            self.pending_srv,
            null_mut(),
            false,
            false,
        );
        pending.clear();
        self.pending = pending;
        self.pending_srv = null_mut();
        result
    }

    pub(super) fn queue(&mut self, device: &Device, item: Instance) -> Result<(), String> {
        self.queue_textured(device, item, null_mut())
    }

    pub(super) fn queue_textured(
        &mut self,
        device: &Device,
        mut item: Instance,
        srv: *mut c_void,
    ) -> Result<(), String> {
        self.check_generation(device)?;
        let texture_changed = !self.pending_srv.is_null() && !srv.is_null() && self.pending_srv != srv;
        if texture_changed || self.pending.len() == INSTANCE_CAPACITY {
            self.flush(device)?;
        }
        let origin = self.layer_bounds().unwrap_or(Rect { x: 0, y: 0, w: 0, h: 0 });
        let clip = target_local(self.clip, origin);
        let edge = |value: i32| value.clamp(0, u16::MAX as i32) as u16;
        item.clip = [edge(clip.x), edge(clip.y), edge(clip.x + clip.w), edge(clip.y + clip.h)];
        if item.clip[0] >= item.clip[2] || item.clip[1] >= item.clip[3] {
            return Ok(());
        }
        if !srv.is_null() {
            self.pending_srv = srv;
        }
        if origin.x != 0 || origin.y != 0 {
            item.rect[0] -= origin.x as f32;
            item.rect[1] -= origin.y as f32;
            if matches!(item.kind, 3 | 11) {
                item.p1[0] -= origin.x as f32;
                item.p1[1] -= origin.y as f32;
            }
        }
        self.pending.push(item);
        Ok(())
    }

    fn check_generation(&mut self, device: &Device) -> Result<(), String> {
        if self.generation == device.generation() {
            return Ok(());
        }
        self.pending.clear();
        self.pending_srv = null_mut();
        self.forget_pages();
        self.shadows.clear();
        self.shadow_bytes = 0;
        self.surfaces.clear();
        self.surface_bytes = 0;
        Err("Direct3D device changed; recreate the draw pipeline".into())
    }

    pub(crate) fn has_idle_surfaces(&self) -> bool {
        !self.surfaces.is_empty()
    }

    pub(crate) fn trim_idle_surfaces(&mut self) {
        for place in &mut self.surfaces {
            if let Some(slot) = place.take_if(|slot| !slot.used && slot.at.elapsed() >= Duration::from_secs(1)) {
                self.surface_bytes -= slot.bytes;
            }
        }
        while self.surfaces.last().is_some_and(Option::is_none) {
            self.surfaces.pop();
        }
    }

    fn acquire_group_surface(&mut self, device: &Device, roi: Rect) -> Result<usize, String> {
        let (w, h) = (roi.w as u32, roi.h as u32);
        let fit = self.surfaces.iter().enumerate()
            .filter_map(|(index, slot)| slot.as_ref().map(|slot| (index, slot)))
            .filter(|(_, slot)| !slot.used && slot.texture.width() >= w && slot.texture.height() >= h)
            .min_by_key(|(_, slot)| slot.bytes)
            .map(|(index, _)| index);
        if let Some(index) = fit {
            self.clock = self.clock.wrapping_add(1);
            let slot = self.surfaces[index].as_mut().unwrap();
            slot.used = true;
            slot.last_used = self.clock;
            slot.at = Instant::now();
            return Ok(index);
        }
        let target = self.target(device);
        let padded_w = (w.div_ceil(128) * 128).min(target.width().max(w));
        let padded_h = (h.div_ceil(128) * 128).min(target.height().max(h));
        if padded_w as i64 * padded_h as i64 <= MAX_EFFECT_PIXELS {
            self.acquire_surface(device, padded_w, padded_h)
        } else {
            self.acquire_surface(device, w, h)
        }
    }

    pub(super) fn acquire_surface(
        &mut self,
        device: &Device,
        width: u32,
        height: u32,
    ) -> Result<usize, String> {
        if width == 0 || height == 0 || width as u64 * height as u64 > MAX_EFFECT_PIXELS as u64 {
            return Err("GPU effect surface dimensions are invalid or too large".into());
        }
        self.clock = self.clock.wrapping_add(1);
        if let Some(index) = self.surfaces.iter().position(|slot| {
            slot.as_ref().is_some_and(|slot| {
                !slot.used && slot.texture.width() == width && slot.texture.height() == height
            })
        }) {
            let slot = self.surfaces[index].as_mut().unwrap();
            slot.used = true;
            slot.last_used = self.clock;
            slot.at = Instant::now();
            return Ok(index);
        }
        let bytes = width as usize * height as usize * 4;
        if bytes > SURFACE_BUDGET {
            return Err("GPU effect surface exceeds the temporary memory budget".into());
        }
        while self.surface_bytes.saturating_add(bytes) > SURFACE_BUDGET {
            let Some(index) = self
                .surfaces
                .iter()
                .enumerate()
                .filter_map(|(index, slot)| {
                    slot.as_ref()
                        .filter(|slot| !slot.used)
                        .map(|slot| (index, slot))
                })
                .min_by_key(|(_, slot)| slot.last_used)
                .map(|(index, _)| index)
            else {
                return Err("GPU effect temporary surface budget is exhausted".into());
            };
            if let Some(slot) = self.surfaces[index].take() {
                self.surface_bytes = self.surface_bytes.saturating_sub(slot.bytes);
            }
        }
        let texture = device
            .create_texture(width, height, BindFlags::RENDER_TARGET | BindFlags::SHADER_RESOURCE)
            .map_err(|error| error.to_string())?;
        self.surface_bytes += bytes;
        let slot = SurfaceSlot {
            texture,
            bytes,
            used: true,
            last_used: self.clock,
            at: Instant::now(),
        };
        let index = if let Some(index) = self.surfaces.iter().position(Option::is_none) {
            self.surfaces[index] = Some(slot);
            index
        } else {
            self.surfaces.push(Some(slot));
            self.surfaces.len() - 1
        };
        Ok(index)
    }

    pub(super) fn acquire_surfaces<const N: usize>(&mut self, device: &Device, sizes: [(u32, u32); N]) -> Result<[usize; N], String> {
        let mut out = [usize::MAX; N];
        for (i, (w, h)) in sizes.into_iter().enumerate() {
            match self.acquire_surface(device, w, h) {
                Ok(index) => out[i] = index,
                Err(error) => {
                    for &index in &out[..i] {
                        self.release_surface(index);
                    }
                    return Err(error);
                }
            }
        }
        Ok(out)
    }

    pub(super) fn release_surface(&mut self, index: usize) {
        if let Some(Some(slot)) = self.surfaces.get_mut(index) {
            slot.used = false;
            slot.last_used = self.clock;
        }
    }

    pub(super) fn clear_surface(&self, device: &Device, index: usize) -> Result<(), String> {
        let rtv = self
            .surfaces
            .get(index)
            .and_then(Option::as_ref)
            .ok_or_else(|| "GPU surface lease was lost".to_string())?
            .texture
            .raw_rtv();
        clear_target(device, rtv);
        Ok(())
    }

    fn upload_instances(&mut self, device: &Device, items: &[Instance]) -> Result<usize, String> {
        fn bytes(instances: &[Instance]) -> &[u8] {
            // The vertex records have explicit padding and no uninitialized bytes.
            unsafe {
                std::slice::from_raw_parts(instances.as_ptr().cast(), std::mem::size_of_val(instances))
            }
        }

        let cacheable = items.len() <= 4;
        if cacheable && bytes(items) == bytes(&self.cached_instances) {
            return Ok(self.cached_instance_start);
        }
        let first = if self.instance_cursor + items.len() <= INSTANCE_CAPACITY {
            self.instance_cursor
        } else {
            0
        };
        let context = device.raw_context();
        let buffer = self.instance_buffer.as_ptr();
        let mut mapped = MappedSubresource {
            data: null_mut(),
            row_pitch: 0,
            depth_pitch: 0,
        };
        // DISCARD renames the buffer on wrap. NO_OVERWRITE appends into untouched instances.
        let mapping = if first == 0 { 4 } else { 5 };
        let hr = unsafe { method::<Map>(context, 14)(context, buffer, 0, mapping, 0, &mut mapped) };
        if hr < 0 {
            return Err(format!(
                "ID3D11DeviceContext::Map failed: 0x{:08x}",
                hr as u32
            ));
        }
        unsafe {
            std::ptr::copy_nonoverlapping(
                items.as_ptr().cast::<u8>(),
                mapped.data.cast::<u8>().add(first * INSTANCE_BYTES),
                std::mem::size_of_val(items),
            );
            method::<Unmap>(context, 15)(context, buffer, 0);
        }
        if first == 0 || cacheable {
            self.cached_instances.clear();
        }
        if cacheable {
            self.cached_instances.extend_from_slice(items);
            self.cached_instance_start = first;
        }
        self.instance_cursor = first + items.len();
        Ok(first)
    }

    pub(super) fn draw_now(
        &mut self,
        device: &Device,
        items: &[Instance],
        target: *mut c_void,
        size: (u32, u32),
        clip: Rect,
        source: *mut c_void,
        auxiliary: *mut c_void,
        opaque: bool,
        mirror: bool,
    ) -> Result<(), String> {
        if items.is_empty() || size.0 == 0 || size.1 == 0 {
            return Ok(());
        }
        let _timed = device.tally().time(Tally::T_DRAW);
        device.note_draw(target);
        let context = device.raw_context();
        let first = self.upload_instances(device, items)?;
        let size_changed = self.target_size != size;
        unsafe {
            if size_changed {
                let dimensions = [size.0 as f32, size.1 as f32, 0.0, 0.0];
                method::<UpdateSubresource>(context, 48)(
                    context,
                    self.target_buffer.as_ptr(),
                    0,
                    null(),
                    dimensions.as_ptr().cast(),
                    0,
                    0,
                );
            }
            let buffer = self.instance_buffer.as_ptr();
            let revision = device.context_revision();
            let bind_pipeline = revision.is_none() || self.context_revision != revision;
            let bound = (target, device.outputs_revision());
            if bind_pipeline || self.bound_target != bound {
                let bind_targets = [target];
                method::<OMSetRenderTargets>(context, 33)(
                    context,
                    1,
                    bind_targets.as_ptr(),
                    null_mut(),
                );
                self.bound_target = bound;
            }
            if bind_pipeline {
                method::<RSSetState>(context, 43)(context, self.rasterizer.as_ptr());
                method::<IASetInputLayout>(context, 17)(context, self.input_layout.as_ptr());
                let strides = [INSTANCE_BYTES as u32];
                let offsets = [0u32];
                let buffers = [buffer];
                method::<IASetVertexBuffers>(context, 18)(
                    context, 0, 1, buffers.as_ptr(), strides.as_ptr(), offsets.as_ptr(),
                );
                method::<IASetPrimitiveTopology>(context, 24)(context, 4);
                method::<VSSetShader>(context, 11)(context, self.vertex_shader.as_ptr(), null(), 0);
                let constants = [self.target_buffer.as_ptr()];
                method::<VSSetConstantBuffers>(context, 7)(context, 0, 1, constants.as_ptr());
                self.context_revision = revision;
            }
            let (shader, blending) = self.shading(items, opaque);
            if bind_pipeline || self.shader != shader {
                method::<PSSetShader>(context, 9)(context, shader, null(), 0);
                self.shader = shader;
            }
            if bind_pipeline || size_changed {
                let viewport = Viewport {
                    x: 0.0,
                    y: 0.0,
                    width: size.0 as f32,
                    height: size.1 as f32,
                    min_depth: 0.0,
                    max_depth: 1.0,
                };
                method::<RSSetViewports>(context, 44)(context, 1, &viewport);
                self.target_size = size;
            }
            let scissor = scissor_rect(clip);
            if bind_pipeline || self.scissor.as_ref() != Some(&scissor) {
                method::<RSSetScissorRects>(context, 45)(context, 1, &scissor);
                self.scissor = Some(scissor);
            }
            if bind_pipeline || self.blending != blending {
                method::<OMSetBlendState>(context, 35)(context, blending, null(), 0xffff_ffff);
                self.blending = blending;
            }
            if !self.pages.is_empty() && (bind_pipeline || !self.pages_bound) {
                method::<PSSetShaderResources>(context, 8)(
                    context, GLYPH_SLOT, self.pages.len() as u32, self.pages.as_ptr(),
                );
                self.pages_bound = true;
            }
            if !source.is_null() || !auxiliary.is_null() {
                let resources = [source, auxiliary];
                method::<PSSetShaderResources>(context, 8)(context, 0, 2, resources.as_ptr());
            } else if bind_pipeline {
                self.unbind_resources(device);
            }
            // Images in the batch slots read through it too, with no texture at t0.
            let sampler = if self.pending_nearest {
                self.nearest_sampler.as_ptr()
            } else if mirror {
                self.mirror_sampler.as_ptr()
            } else {
                self.clamp_sampler.as_ptr()
            };
            if bind_pipeline || self.sampler != sampler {
                method::<PSSetSamplers>(context, 10)(context, 0, 1, &sampler);
                self.sampler = sampler;
            }
            method::<DrawInstanced>(context, 21)(context, 6, items.len() as u32, 0, first as u32);
            device.tally().add(Tally::DRAW_CALLS, 1);
        }
        if !source.is_null() || !auxiliary.is_null() {
            self.unbind_resources(device);
        }
        Ok(())
    }

    // Dedicated picture/kernel shaders emit a single output (plain_blend) instead of dual-source blend.
    fn shading(&self, items: &[Instance], opaque: bool) -> (*mut c_void, *mut c_void) {
        let own = match items {
            [item] if item.kind == 5 && item.page == SOURCE_SLOT && item.p0[3] == 0.0 && item.p1[3] == 0.0 => Some(&self.picture_shader),
            [item] if item.kind == KERNEL => Some(&self.kernel_shader),
            _ => None,
        };
        let blend = match own {
            _ if opaque => &self.opaque_blend,
            Some(_) => &self.plain_blend,
            None => &self.blend,
        };
        (own.unwrap_or(&self.pixel_shader).as_ptr(), blend.as_ptr())
    }

    fn unbind_resources(&self, device: &Device) {
        let resources = [null_mut(), null_mut()];
        unsafe {
            method::<PSSetShaderResources>(device.raw_context(), 8)(
                device.raw_context(),
                0,
                2,
                resources.as_ptr(),
            );
        }
    }
}

pub(super) fn rgba(color: u32, alpha: f32) -> [f32; 4] {
    [
        channel(color, 16),
        channel(color, 8),
        channel(color, 0),
        alpha,
    ]
}

pub(crate) fn render_color(color: RenderColor) -> (u32, f32) {
    let a = color[3] as u32;
    if a == 0 {
        return (0, 0.0);
    }
    let straight = |channel: u8| ((channel as u32 * 255 + a / 2) / a).min(255);
    (
        straight(color[0]) << 16 | straight(color[1]) << 8 | straight(color[2]),
        a as f32 / 255.0,
    )
}

fn scissor_rect(rect: Rect) -> ScissorRect {
    ScissorRect {
        left: rect.x,
        top: rect.y,
        right: rect.x.saturating_add(rect.w),
        bottom: rect.y.saturating_add(rect.h),
    }
}

fn clear_target(device: &Device, rtv: *mut c_void) {
    let clear = [0.0f32; 4];
    unsafe { method::<ClearRenderTarget>(device.raw_context(), 50)(device.raw_context(), rtv, clear.as_ptr()) };
}

fn channel(color: u32, shift: u32) -> f32 {
    ((color >> shift) & 255) as f32 / 255.0
}