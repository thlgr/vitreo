use super::frame::Frame;
use super::gpu::{Gpu, Metric};
use super::shader::Texture;
use vitreo_core::render::{Error, PresentMode, Size, Status};
use vitreo_core::Rect;
use wgpu::TextureFormat as Pixel;

pub(crate) enum PresentStatus {
    Presented,
    RetryLater,
    Outdated,
}

// Consecutive surface failures before escalating to DeviceLost, since wgpu only recreates a dead surface with a new device.
const MAX_SURFACE_FAILURES: u32 = 10;

pub(crate) struct Screen {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    blit_format: Pixel,
    can_copy_scene: bool,
    supports_immediate: bool,
    needs_full_present: bool,
    needs_configure: bool,
    configured: bool,
    failures: u32,
    damage: Vec<wgpu::Rect<u32>>,
}

impl Screen {
    pub fn new(gpu: &Gpu, adapter: &wgpu::Adapter, surface: wgpu::Surface<'static>) -> Result<Self, Error> {
        let caps = surface.get_capabilities(adapter);
        let first = *caps
            .formats
            .first()
            .ok_or(Error::Driver { operation: "finding a format for the window", code: 0 })?;
        let offered = |format: &Pixel| caps.formats.contains(format);
        let (format, blit_format) = match [gpu.format, Pixel::Bgra8Unorm, Pixel::Rgba8Unorm].into_iter().find(offered) {
            Some(format) => (format, format),
            None => {
                let format = [Pixel::Bgra8UnormSrgb, Pixel::Rgba8UnormSrgb].into_iter().find(offered).unwrap_or(first);
                let flags = adapter.get_downlevel_capabilities().flags;
                let viewable = flags.contains(wgpu::DownlevelFlags::SURFACE_VIEW_FORMATS);
                (format, if viewable { format.remove_srgb_suffix() } else { format })
            }
        };
        let can_copy_scene = format == gpu.format && caps.usages.contains(wgpu::TextureUsages::COPY_DST);
        let mut usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
        if can_copy_scene {
            usage |= wgpu::TextureUsages::COPY_DST;
        }
        let opaque = caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque);
        let config = wgpu::SurfaceConfiguration {
            usage,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: 1,
            height: 1,
            present_mode: wgpu::PresentMode::Fifo,
            // One frame in flight lowers latency and saves a full swapchain image in memory.
            desired_maximum_frame_latency: 1,
            alpha_mode: if opaque { wgpu::CompositeAlphaMode::Opaque } else { wgpu::CompositeAlphaMode::Auto },
            view_formats: if blit_format == format { Vec::new() } else { vec![blit_format] },
        };
        Ok(Self {
            surface,
            config,
            blit_format,
            can_copy_scene,
            supports_immediate: caps.present_modes.contains(&wgpu::PresentMode::Immediate),
            needs_full_present: true,
            needs_configure: true,
            configured: false,
            failures: 0,
            damage: Vec::new(),
        })
    }

    pub fn supports_immediate(&self) -> bool {
        self.supports_immediate
    }

    pub fn configure(&mut self, gpu: &Gpu, size: Size, mode: PresentMode) -> Result<(), Error> {
        [self.config.width, self.config.height] = size;
        self.config.present_mode = match mode {
            PresentMode::Vsync => wgpu::PresentMode::Fifo,
            PresentMode::Immediate => wgpu::PresentMode::Immediate,
        };
        self.needs_full_present = true;
        self.reconfigure(gpu).map(drop)
    }

    fn reconfigure(&mut self, gpu: &Gpu) -> Result<bool, Error> {
        self.needs_configure = true;
        match gpu.guard(|| self.surface.configure(&gpu.device, &self.config)) {
            Ok(()) => {
                self.needs_configure = false;
                self.configured = true;
                Ok(true)
            }
            Err(error @ (Error::OutOfMemory | Error::DeviceLost)) => Err(error),
            Err(error) if !self.configured => Err(error),
            // Once configured, transient failures during rapid resize defer until the next present/configure.
            Err(_) => self.record_failure(gpu, 1).map(|()| false),
        }
    }

    fn record_failure(&mut self, gpu: &Gpu, weight: u32) -> Status {
        self.failures += weight;
        if self.failures < MAX_SURFACE_FAILURES {
            return Ok(());
        }
        gpu.errors.latch.note(Error::DeviceLost);
        Err(Error::DeviceLost)
    }

    pub fn show(
        &mut self,
        gpu: &Gpu,
        frame: &mut Frame,
        scene: &Texture,
        damage: &[Rect],
    ) -> Result<PresentStatus, Error> {
        self.damage.clear();
        if !self.needs_full_present {
            self.fill_clamped_damage(damage);
            if self.damage.is_empty() {
                frame.submit(gpu)?;
                return Ok(PresentStatus::Presented);
            }
        }
        // Mark full present upfront so any early exit below forces a full repaint on recovery.
        self.needs_full_present = true;
        if self.needs_configure && !self.reconfigure(gpu)? {
            frame.submit(gpu)?;
            return Ok(PresentStatus::Outdated);
        }
        let surface_texture = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(texture) | wgpu::CurrentSurfaceTexture::Suboptimal(texture) => texture,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                frame.submit(gpu)?;
                return Ok(PresentStatus::RetryLater);
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.needs_configure = true;
                frame.submit(gpu)?;
                return Ok(PresentStatus::Outdated);
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                self.needs_configure = true;
                frame.submit(gpu)?;
                self.record_failure(gpu, MAX_SURFACE_FAILURES / 2)?;
                return Err(Error::SurfaceLost);
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                frame.discard();
                gpu.errors.latch.check()?;
                return Err(Error::Driver { operation: "taking the window's next texture", code: 0 });
            }
        };
        gpu.recycle();
        let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        let encoded = {
            let _timed = gpu.tally.time(Metric::DrawTime);
            frame.encode_into(gpu, &mut encoder)
        };
        if encoded.is_ok() {
            if self.can_copy_scene {
                gpu.tally.add(Metric::Copies, 1);
                encoder.copy_texture_to_texture(
                    scene.raw.as_image_copy(),
                    surface_texture.texture.as_image_copy(),
                    wgpu::Extent3d { width: self.config.width, height: self.config.height, depth_or_array_layers: 1 },
                );
            } else {
                let view = surface_texture.texture.create_view(&wgpu::TextureViewDescriptor {
                    format: Some(self.blit_format),
                    ..Default::default()
                });
                gpu.blit(&mut encoder, scene, &view, self.blit_format);
            }
            gpu.queue.submit([encoder.finish()]);
            let _timed = gpu.tally.time(Metric::FlipTime);
            gpu.queue.present_with_damage(surface_texture, &self.damage);
        }
        frame.finish_submit(gpu, encoded)?;
        self.needs_full_present = false;
        self.failures = 0;
        Ok(PresentStatus::Presented)
    }

    fn fill_clamped_damage(&mut self, damage: &[Rect]) {
        let bounds = Rect { x: 0, y: 0, w: self.config.width as i32, h: self.config.height as i32 };
        for rect in damage {
            let clamped = rect.intersect(bounds);
            if clamped.w > 0 && clamped.h > 0 {
                self.damage.push(wgpu::Rect {
                    x: clamped.x as u32,
                    y: clamped.y as u32,
                    w: clamped.w as u32,
                    h: clamped.h as u32,
                });
            }
        }
    }
}
