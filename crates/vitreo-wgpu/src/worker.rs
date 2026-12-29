use super::draw::{Draw, DrawCtx, Resource, TextureStorage};
use super::frame::Frame;
use super::gpu::{self, Counts, ErrorLatch, Gpu, Metric, Window};
use super::pages::{LayerSlot, Pages, PAGE_SIDE};
use super::screen::{PresentStatus, Screen};
use super::shader::{Texture, TextureKind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use vitreo_core::idhash::{IdMap, IdSet};
use vitreo_core::render::support::{scroll_fits, Drawn, Draws, Work};
use vitreo_core::render::{
    self, Batch, Config, Error, Format, Id, Load, Pixels, Size, Status, Step, Target, Usage,
};
use vitreo_core::Rect;

// Backoff after a skipped present so the host does not spin; `Shared::set_urgent` cuts it short.
const RETRY_PAUSE: Duration = Duration::from_millis(100);

pub(crate) enum Message {
    Open(Option<Window>),
    Configure(Config),
    Create { id: Id, size: Size, format: Format, usage: Usage, bytes: Option<Vec<u8>> },
    Write { id: Id, region: Pixels, bytes: Vec<u8> },
    Destroy(Id),
    Batch(Batch),
    Scroll { source: Pixels, dy: i32 },
    Present(Vec<Rect>),
    Idle,
    Abort,
    Close,
    #[cfg(test)]
    Read,
    #[cfg(test)]
    Count,
    #[cfg(test)]
    Fail(Error),
}

#[derive(Clone, Copy)]
pub(crate) struct DeviceInfo {
    pub color_format: Format,
    pub max_side: u32,
    pub is_cpu: bool,
    pub supports_immediate: bool,
}

#[derive(Default)]
pub(crate) struct WorkerReport {
    pub opened: Option<Result<DeviceInfo, Error>>,
    pub configured: Option<Status>,
    pub recycled_batches: Vec<Batch>,
    pub counts: Counts,
    pub idle_pending: Option<bool>,
    #[cfg(test)]
    pub pixels: Option<Vec<[u8; 4]>>,
    #[cfg(test)]
    pub counted: Option<Counted>,
}

#[cfg(test)]
#[derive(Debug)]
pub(crate) struct Counted {
    pub draws: u64,
    pub passes: u64,
    pub copies: u64,
    pub uploads: u64,
    pub textures: u64,
}

#[derive(Default)]
pub(crate) struct Shared {
    pub failure: ErrorLatch,
    report: Mutex<WorkerReport>,
    urgent: Mutex<bool>,
    wake_pause: Condvar,
}

impl Shared {
    pub fn report(&self) -> MutexGuard<'_, WorkerReport> {
        self.report.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_urgent(&self, on: bool) {
        *self.urgent.lock().unwrap_or_else(PoisonError::into_inner) = on;
        self.wake_pause.notify_all();
    }

    fn wait_retry_pause(&self) {
        let urgent = self.urgent.lock().unwrap_or_else(PoisonError::into_inner);
        drop(self.wake_pause.wait_timeout_while(urgent, RETRY_PAUSE, |urgent| !*urgent));
    }
}

pub(crate) struct Worker {
    shared: Arc<Shared>,
    renderer: Option<Renderer>,
    frame_failed: bool,
    present_pending: bool,
    idle_since_present: bool,
}

impl Worker {
    pub fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            renderer: None,
            frame_failed: false,
            present_pending: false,
            idle_since_present: false,
        }
    }

    fn handle(&mut self, message: Message) -> Status {
        match message {
            Message::Open(window) => self.open(window),
            Message::Configure(config) => self.configure(&config),
            Message::Create { id, size, format, usage, bytes } => {
                self.with_renderer(|renderer| renderer.create(id, size, format, usage, bytes))
            }
            Message::Write { id, region, bytes } => self.with_renderer(|renderer| renderer.write(id, region, &bytes)),
            Message::Destroy(id) => self.with_renderer(|renderer| renderer.destroy(id)),
            Message::Batch(batch) => self.batch(batch),
            Message::Scroll { .. } if self.frame_failed => Ok(()),
            Message::Scroll { source, dy } => self.with_renderer(|renderer| renderer.scroll(source, dy)),
            Message::Present(damage) => self.present(&damage),
            Message::Idle => self.idle(),
            Message::Abort => self.abort(),
            Message::Close => {
                self.renderer = None;
                Ok(())
            }
            #[cfg(test)]
            Message::Read => self.read(),
            #[cfg(test)]
            Message::Count => self.count(),
            #[cfg(test)]
            Message::Fail(error) => Err(error),
        }
    }

    // There is no renderer once opening it failed, which `Open` has already reported.
    fn with_renderer(&mut self, act: impl FnOnce(&mut Renderer) -> Status) -> Status {
        self.renderer.as_mut().map_or(Ok(()), act)
    }

    fn open(&mut self, window: Option<Window>) -> Status {
        let opened = Renderer::open(window).map(|(renderer, info)| {
            self.renderer = Some(renderer);
            info
        });
        self.shared.report().opened = Some(opened);
        Ok(())
    }

    fn configure(&mut self, config: &Config) -> Status {
        let Some(renderer) = &mut self.renderer else { return Ok(()) };
        let configured = renderer.configure(config);
        self.shared.report().configured = Some(configured);
        Ok(())
    }

    fn batch(&mut self, mut batch: Batch) -> Status {
        let status = if self.frame_failed { Ok(()) } else { self.with_renderer(|renderer| renderer.batch(&batch)) };
        batch.clear();
        self.shared.report().recycled_batches.push(batch);
        status
    }

    fn abort(&mut self) -> Status {
        if std::mem::take(&mut self.frame_failed) {
            return Ok(());
        }
        // Draws into persistent layers remain valid even when a frame is aborted.
        self.with_renderer(Renderer::submit)
    }

    #[cfg(test)]
    fn read(&mut self) -> Status {
        let Some(renderer) = &mut self.renderer else { return Ok(()) };
        let pixels = renderer.read()?;
        self.shared.report().pixels = Some(pixels);
        Ok(())
    }

    #[cfg(test)]
    fn count(&mut self) -> Status {
        let Some(renderer) = &mut self.renderer else { return Ok(()) };
        renderer.submit()?;
        let (uploads, textures) = renderer.take_test_counts();
        self.flush_counts();
        let mut report = self.shared.report();
        let counts = std::mem::take(&mut report.counts);
        report.counted = Some(Counted {
            draws: counts.get(Metric::DrawCalls),
            passes: counts.get(Metric::RenderPasses),
            copies: counts.get(Metric::Copies),
            uploads,
            textures,
        });
        Ok(())
    }

    fn present(&mut self, damage: &[Rect]) -> Status {
        self.idle_since_present = false;
        self.shared.report().idle_pending = None;
        if self.frame_failed {
            return Ok(());
        }
        let Some(renderer) = &mut self.renderer else { return Ok(()) };
        let shown = if renderer.screen.is_some() {
            renderer.flush();
            self.show(damage)
        } else {
            renderer.submit()
        };
        self.flush_counts();
        shown?;
        if self.present_pending {
            self.shared.wait_retry_pause();
        }
        Ok(())
    }

    fn show(&mut self, damage: &[Rect]) -> Status {
        let Some(Renderer { screen: Some(screen), gpu, frame, scene, .. }) = &mut self.renderer else { return Ok(()) };
        let status = screen.show(gpu, frame, scene, damage);
        self.present_pending = !matches!(status, Ok(PresentStatus::Presented));
        status.map(drop)
    }

    fn idle(&mut self) -> Status {
        // Retry a deferred present during idle in case the host has no further draws queued.
        if self.present_pending && !self.frame_failed {
            if let Some(renderer) = &mut self.renderer {
                renderer.flush();
            }
            self.show(&[])?;
        }
        let Some(renderer) = &mut self.renderer else { return Ok(()) };
        renderer.submit()?;
        let was_idle = std::mem::replace(&mut self.idle_since_present, true);
        let mut pending = self.present_pending | !was_idle | renderer.draw.trim();
        if was_idle {
            renderer.frame.trim();
        }
        let polled = renderer.gpu.device.poll(wgpu::PollType::Poll);
        pending |= polled.is_ok_and(|status| !status.is_queue_empty());
        self.flush_counts();
        let mut report = self.shared.report();
        if was_idle {
            report.recycled_batches = Vec::new();
        }
        report.idle_pending = Some(pending);
        Ok(())
    }

    fn flush_counts(&self) {
        let Some(renderer) = &self.renderer else { return };
        self.shared.report().counts.merge(renderer.gpu.tally.take());
    }

    fn fail(&mut self, error: Error) {
        if let Some(renderer) = &mut self.renderer {
            renderer.discard();
        }
        self.frame_failed = true;
        self.shared.failure.note(error);
    }
}

impl Work for Worker {
    type Item = Message;

    fn run(&mut self, item: Message) -> bool {
        let status = self.handle(item);
        let device = self.renderer.as_ref().map_or(Ok(()), |renderer| renderer.gpu.errors.latch.check());
        // After device loss, subsequent calls fail with secondary errors; surface DeviceLost instead.
        let status = if device == Err(Error::DeviceLost) { device } else { status.and(device) };
        match status {
            Ok(()) => true,
            Err(error) => {
                self.fail(error);
                false
            }
        }
    }

    fn panicked(&mut self) {
        self.fail(Error::Driver { operation: "wgpu frame job", code: -1 });
    }
}

struct Renderer {
    screen: Option<Screen>,
    draw: Draw,
    frame: Frame,
    scene: Texture,
    size: Option<Size>,
    resources: IdMap<Id, Resource>,
    opaque_layers: IdSet<Id>,
    // Layers reused from the pool still hold prior pixels until cleared or fully overwritten.
    stale_layers: IdSet<Id>,
    glyphs: Pages,
    pictures: Pages,
    #[cfg(test)]
    uploads: u64,
    #[cfg(test)]
    texture_count: u64,
    gpu: Gpu,
}

impl Renderer {
    fn open(window: Option<Window>) -> Result<(Self, DeviceInfo), Error> {
        let gpu::Opened { gpu, adapter, surface } = gpu::open(window)?;
        let screen = surface.map(|surface| Screen::new(&gpu, &adapter, surface)).transpose()?;
        let info = DeviceInfo {
            color_format: if gpu.format == wgpu::TextureFormat::Bgra8Unorm { Format::Bgra8 } else { Format::Rgba8 },
            max_side: gpu.max_side,
            is_cpu: gpu.is_cpu,
            supports_immediate: screen.as_ref().is_none_or(Screen::supports_immediate),
        };
        let scene = gpu.texture((1, 1), TextureKind::Target)?;
        let glyphs = Pages::new(&gpu, TextureKind::Mask)?;
        let pictures = Pages::new(&gpu, TextureKind::Picture)?;
        #[cfg(test)]
        let texture_count = gpu.allocated_textures();
        let renderer = Self {
            screen,
            draw: Draw::new(),
            frame: Frame::new(),
            scene,
            size: None,
            resources: IdMap::default(),
            opaque_layers: IdSet::default(),
            stale_layers: IdSet::default(),
            glyphs,
            pictures,
            #[cfg(test)]
            uploads: 0,
            #[cfg(test)]
            texture_count,
            gpu,
        };
        Ok((renderer, info))
    }

    fn draw_context(&mut self) -> (&mut Draw, DrawCtx<'_>) {
        let ctx = DrawCtx {
            gpu: &self.gpu,
            frame: &mut self.frame,
            scene: &self.scene,
            resources: &self.resources,
            glyphs: &self.glyphs,
            pictures: &self.pictures,
        };
        (&mut self.draw, ctx)
    }

    fn flush(&mut self) {
        let (draw, mut ctx) = self.draw_context();
        draw.flush_batch(&mut ctx);
    }

    fn submit(&mut self) -> Status {
        self.flush();
        self.frame.submit(&self.gpu)
    }

    fn discard(&mut self) {
        self.draw.discard();
        self.frame.discard();
    }

    // Queue writes and texture drops take effect before the next submit, so flush pending readers first.
    fn flush_if_in_use(&mut self, serial: u64) -> Status {
        self.flush();
        if self.frame.uses(serial) {
            self.frame.submit(&self.gpu)?;
        }
        Ok(())
    }

    fn configure(&mut self, config: &Config) -> Status {
        if self.size != Some(config.size) {
            self.submit()?;
            let scene = self.gpu.texture((config.size[0], config.size[1]), TextureKind::Target)?;
            let old = std::mem::replace(&mut self.scene, scene);
            self.draw.forget(old.serial);
            self.gpu.clear_blit_group();
            let [_, r, g, b] = config.background.to_be_bytes();
            self.frame.clear(&self.scene, [r, g, b, 255]);
            self.submit()?;
            self.size = Some(config.size);
        }
        match &mut self.screen {
            Some(screen) => screen.configure(&self.gpu, config.size, config.mode),
            None => Ok(()),
        }
    }

    fn create(&mut self, id: Id, size: Size, format: Format, usage: Usage, bytes: Option<Vec<u8>>) -> Status {
        let is_mask = format == Format::Mask8;
        let page = if usage == Usage::Sampled && size == [PAGE_SIDE; 2] {
            self.alloc_page_layer(is_mask)?
        } else {
            None
        };
        let mut needs_zero = false;
        let storage = match page {
            Some(LayerSlot { index, dirty }) => {
                needs_zero = dirty;
                if is_mask { TextureStorage::GlyphPage(index) } else { TextureStorage::PicturePage(index) }
            }
            None => {
                let kind = match usage {
                    Usage::RenderAndSample => TextureKind::Target,
                    Usage::Sampled if is_mask => TextureKind::Mask,
                    Usage::Sampled => TextureKind::Picture,
                };
                let dims = (size[0], size[1]);
                let spare = if kind == TextureKind::Target { self.draw.take_surface(dims) } else { None };
                if spare.is_some() {
                    self.stale_layers.insert(id);
                }
                TextureStorage::Loose(match spare {
                    Some(texture) => texture,
                    None => self.gpu.texture(dims, kind)?,
                })
            }
        };
        self.resources.insert(id, Resource { storage, size: (size[0], size[1]), is_mask });
        let whole = Pixels { x: 0, y: 0, w: size[0], h: size[1] };
        match bytes {
            Some(bytes) => self.write(id, whole, &bytes),
            // Newly created textures read as zero, so a recycled atlas layer must be cleared if left unwritten.
            None if needs_zero => {
                self.write(id, whole, &vec![0; (PAGE_SIDE * PAGE_SIDE) as usize * format.bytes_per_pixel()])
            }
            None => Ok(()),
        }
    }

    fn alloc_page_layer(&mut self, is_mask: bool) -> Result<Option<LayerSlot>, Error> {
        self.flush();
        let pages = if is_mask { &mut self.glyphs } else { &mut self.pictures };
        let old_serial = pages.array().serial;
        let slot = pages.take(&self.gpu, &mut self.frame)?;
        if pages.array().serial != old_serial {
            self.draw.forget(old_serial);
            // Submit the layer copy immediately so a later frame abort cannot lose existing pages.
            self.frame.submit(&self.gpu)?;
        }
        Ok(slot)
    }

    fn resolve_texture(&self, storage: &TextureStorage) -> (Texture, u32) {
        match storage {
            TextureStorage::Loose(texture) => (texture.clone(), 0),
            TextureStorage::GlyphPage(layer) => (self.glyphs.array().clone(), *layer),
            TextureStorage::PicturePage(layer) => (self.pictures.array().clone(), *layer),
        }
    }

    fn write(&mut self, id: Id, region: Pixels, bytes: &[u8]) -> Status {
        // Missing if creation failed; that error was already recorded.
        let Some(resource) = self.resources.get(&id) else { return Ok(()) };
        let row_bytes = if resource.is_mask { region.w } else { region.w * 4 };
        let covers_whole = (region.w, region.h) == resource.size;
        let (texture, layer) = self.resolve_texture(&resource.storage);
        if covers_whole {
            self.stale_layers.remove(&id);
        } else {
            self.clear_if_stale(id);
        }
        self.flush_if_in_use(texture.serial)?;
        #[cfg(test)]
        {
            self.uploads += 1;
        }
        let _timed = self.gpu.tally.time(Metric::UploadTime);
        self.gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture.raw,
                mip_level: 0,
                origin: wgpu::Origin3d { x: region.x as u32, y: region.y as u32, z: layer },
                aspect: wgpu::TextureAspect::All,
            },
            bytes,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row_bytes), rows_per_image: None },
            wgpu::Extent3d { width: region.w, height: region.h, depth_or_array_layers: 1 },
        );
        Ok(())
    }

    fn destroy(&mut self, id: Id) -> Status {
        self.opaque_layers.remove(&id);
        self.stale_layers.remove(&id);
        let Some(resource) = self.resources.get(&id) else { return Ok(()) };
        let (texture, _) = self.resolve_texture(&resource.storage);
        // Target layers return to the pool, so future writes to them are ordered after queued frame commands.
        let freed = if texture.kind == TextureKind::Target {
            self.flush();
            Ok(())
        } else {
            self.flush_if_in_use(texture.serial)
        };
        if freed.is_err() {
            self.discard();
        }
        match self.resources.remove(&id).map(|resource| resource.storage) {
            Some(TextureStorage::Loose(texture)) if texture.kind == TextureKind::Target => {
                self.draw.park_surface(texture);
            }
            Some(TextureStorage::Loose(texture)) => self.draw.forget(texture.serial),
            Some(TextureStorage::GlyphPage(layer)) => self.glyphs.give(layer),
            Some(TextureStorage::PicturePage(layer)) => self.pictures.give(layer),
            None => {}
        }
        freed
    }

    fn clear_if_stale(&mut self, id: Id) {
        if self.stale_layers.remove(&id) {
            self.flush();
            if let Some(Resource { storage: TextureStorage::Loose(texture), .. }) = self.resources.get(&id) {
                self.frame.clear(texture, [0; 4]);
            }
        }
    }

    fn clear_stale_for_pass(&mut self, pass: &Drawn<'_>) {
        if self.stale_layers.is_empty() {
            return;
        }
        for draw in pass.draws.iter() {
            match draw {
                render::Draw::Image { id, .. } => self.clear_if_stale(id),
                render::Draw::Text { glyphs, .. } => {
                    for glyph in glyphs {
                        self.clear_if_stale(glyph.atlas);
                    }
                }
                _ => {}
            }
        }
        match pass.target {
            Target::Texture(id) if matches!(pass.load, Load::Clear(_)) && self.damage_covers_resource(id, pass.damage) => {
                self.stale_layers.remove(&id);
            }
            Target::Texture(id) => self.clear_if_stale(id),
            Target::Scene => {}
        }
    }

    fn damage_covers_resource(&self, id: Id, damage: &[Pixels]) -> bool {
        self.resources.get(&id).is_some_and(|resource| {
            damage.iter().any(|d| d.x == 0 && d.y == 0 && d.w >= resource.size.0 && d.h >= resource.size.1)
        })
    }

    fn batch(&mut self, batch: &Batch) -> Status {
        for step in &batch.steps {
            match *step {
                Step::Pass { target, origin, load, damage, draws } => {
                    let draws = Draws::Handed(batch, &batch.ops[draws.range()]);
                    self.pass(Drawn { target, origin, load, damage: &batch.damage[damage.range()], draws })?;
                }
                Step::Scroll { source, dy } => {
                    if scroll_fits([self.scene.size.0, self.scene.size.1], source, dy) {
                        self.scroll(source, dy)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn pass(&mut self, pass: Drawn<'_>) -> Status {
        self.clear_stale_for_pass(&pass);
        let opaque = self.update_layer_opacity(&pass);
        let (draw, mut ctx) = self.draw_context();
        let target = match pass.target {
            Target::Scene => None,
            Target::Texture(id) => match ctx.resources.get(&id) {
                Some(Resource { storage: TextureStorage::Loose(texture), .. }) => Some(texture),
                _ => return Err(Error::InvalidArgument("pass target texture is unavailable")),
            },
        };
        draw.pass(&mut ctx, target, opaque, pass)
    }

    fn update_layer_opacity(&mut self, pass: &Drawn<'_>) -> bool {
        let Target::Texture(id) = pass.target else { return false };
        if let Load::Clear(color) = pass.load {
            if color[3] == 255 && self.damage_covers_resource(id, pass.damage) {
                self.opaque_layers.insert(id);
            } else {
                self.opaque_layers.remove(&id);
            }
        }
        self.opaque_layers.contains(&id)
    }

    fn scroll(&mut self, source: Pixels, dy: i32) -> Status {
        let (draw, mut ctx) = self.draw_context();
        draw.scroll(&mut ctx, source, dy)
    }

    #[cfg(test)]
    fn take_test_counts(&mut self) -> (u64, u64) {
        let total = self.gpu.allocated_textures();
        let textures = total - std::mem::replace(&mut self.texture_count, total);
        (std::mem::take(&mut self.uploads), textures)
    }

    #[cfg(test)]
    fn read(&mut self) -> Result<Vec<[u8; 4]>, Error> {
        self.submit()?;
        let gpu = &self.gpu;
        let (width, height) = self.scene.size;
        let row = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = gpu.guard(|| {
            let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(row) * u64::from(height),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            encoder.copy_texture_to_buffer(
                self.scene.raw.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None },
                },
                wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            );
            gpu.queue.submit([encoder.finish()]);
            buffer.map_async(wgpu::MapMode::Read, .., |_| {});
            buffer
        })?;
        const UNREAD: Error = Error::Driver { operation: "reading the scene", code: 0 };
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|_| UNREAD)?;
        let bytes = buffer.get_mapped_range(..).map_err(|_| UNREAD)?;
        let swapped = gpu.format == wgpu::TextureFormat::Bgra8Unorm;
        let mut pixels = Vec::with_capacity(width as usize * height as usize);
        for line in bytes.chunks_exact(row as usize) {
            let texels = line[..width as usize * 4].chunks_exact(4);
            pixels.extend(texels.map(|p| if swapped { [p[2], p[1], p[0], p[3]] } else { [p[0], p[1], p[2], p[3]] }));
        }
        Ok(pixels)
    }
}
