use super::frame::begin_render_pass;
use super::shader::{Instance, Sampling, Shader, Texture, TextureKind, INSTANCE_ATTRIBUTES, LOOSE_SLOTS};
use std::cell::{Cell, OnceCell, RefCell};
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::Instant;
use vitreo_core::render::{Error, Status};
use vitreo_core::stats::{self, work};
use wgpu::rwh;

const MAX_SIDE: u32 = 16384;
// Smallest block size wgpu allows; the default allocates far more memory than a UI window needs.
const MEMORY_BLOCK: u64 = 4 * 1024 * 1024;

const BATCH_SOURCE: &str = concat!(include_str!("shaders/quad.wgsl"), include_str!("shaders/main.wgsl"));
const EFFECT_SOURCE: &str = concat!(include_str!("shaders/quad.wgsl"), include_str!("shaders/effect.wgsl"));
const BLIT_SOURCE: &str = include_str!("shaders/blit.wgsl");

#[derive(Default)]
pub(crate) struct Health {
    held: Mutex<Option<Error>>,
    logged: AtomicBool,
}

impl Health {
    pub fn note(&self, error: Error) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if held.is_none() || error == Error::DeviceLost {
            *held = Some(error);
        }
    }

    pub fn check(&self) -> Status {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        match *held {
            Some(Error::DeviceLost) => Err(Error::DeviceLost),
            _ => held.take().map_or(Ok(()), Err),
        }
    }

    fn is_lost(&self) -> bool {
        *self.held.lock().unwrap_or_else(PoisonError::into_inner) == Some(Error::DeviceLost)
    }

    fn translate(&self, error: wgpu::Error) -> Error {
        let operation = match &error {
            wgpu::Error::OutOfMemory { .. } => return Error::OutOfMemory,
            wgpu::Error::Validation { .. } => "wgpu validation",
            wgpu::Error::Internal { .. } => "wgpu internal",
        };
        // Log only the first error so repeated frames do not flood stderr.
        if !self.logged.swap(true, Ordering::Relaxed) {
            eprintln!("vitreo-wgpu: {error}");
        }
        Error::Driver { operation, code: 0 }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Metric {
    DrawCalls = 0,
    PageSwitches = 1,
    Copies = 2,
    RenderPasses = 3,
    DrawTime = 4,
    FlipTime = 5,
    UploadTime = 6,
}

impl Metric {
    const COUNT: usize = 7;
    const WORK_INDEX: [usize; Self::COUNT] = [
        work::DRAW_CALLS,
        work::PAGE_SWITCHES,
        work::COPIES,
        work::RENDER_PASSES,
        work::T_DRAW,
        work::T_FLIP,
        work::T_UPLOAD,
    ];
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Counts([u64; Metric::COUNT]);

impl Counts {
    pub fn merge(&mut self, other: Self) {
        for (total, count) in self.0.iter_mut().zip(other.0) {
            *total += count;
        }
    }

    pub fn report(self) {
        for (count, index) in self.0.into_iter().zip(Metric::WORK_INDEX) {
            if count != 0 {
                work::add(index, count);
            }
        }
    }

    #[cfg(test)]
    pub fn get(self, metric: Metric) -> u64 {
        self.0[metric as usize]
    }
}

// Per-thread counters forwarded to `vitreo_core::stats::work`, which only the UI thread may touch.
#[derive(Default)]
pub(crate) struct Tally([Cell<u64>; Metric::COUNT]);

impl Tally {
    pub fn add(&self, metric: Metric, amount: u64) {
        let cell = &self.0[metric as usize];
        cell.set(cell.get().wrapping_add(amount));
    }

    pub fn time(&self, metric: Metric) -> Timed<'_> {
        Timed(stats::enabled().then(|| (self, metric, Instant::now())))
    }

    pub fn take(&self) -> Counts {
        Counts(std::array::from_fn(|index| self.0[index].take()))
    }
}

pub(crate) struct Timed<'a>(Option<(&'a Tally, Metric, Instant)>);

impl Drop for Timed<'_> {
    fn drop(&mut self) {
        if let Some((tally, metric, start)) = self.0 {
            tally.add(metric, start.elapsed().as_nanos() as u64);
        }
    }
}

struct BlitCache {
    format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    group: Option<(u64, wgpu::BindGroup)>,
}

pub(crate) struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub format: wgpu::TextureFormat,
    pub max_side: u32,
    pub max_layers: u32,
    pub is_cpu: bool,
    pub health: Arc<Health>,
    pub tally: Tally,
    next_serial: Cell<u64>,
    batch_shader: wgpu::ShaderModule,
    effect_shader: wgpu::ShaderModule,
    batch_layout: wgpu::BindGroupLayout,
    effect_layout: wgpu::BindGroupLayout,
    pipelines: [OnceCell<wgpu::RenderPipeline>; Shader::ALL.len()],
    blit: RefCell<Option<BlitCache>>,
    linear: wgpu::Sampler,
    nearest: wgpu::Sampler,
    mirror: wgpu::Sampler,
    blank: Texture,
}

pub(crate) struct Opened {
    pub gpu: Gpu,
    pub adapter: wgpu::Adapter,
    pub surface: Option<wgpu::Surface<'static>>,
}

pub(crate) fn open(window: Option<Window>) -> Result<Opened, Error> {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Instance::enabled_backend_features();
    // OpenGL can present to a window only when the instance itself was created for its display.
    if let Some(display) = window.and_then(Window::display) {
        descriptor = descriptor.with_display_handle(Box::new(display));
    }
    let instance = wgpu::Instance::new(descriptor.with_env());
    let surface = match window {
        Some(window) => {
            let target = wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: None,
                raw_window_handle: window.window,
            };
            // SAFETY: the window outlives the surface (see `Window`).
            let surface = unsafe { instance.create_surface_unsafe(target) };
            Some(surface.map_err(|_| Error::Driver { operation: "wgpu surface", code: 0 })?)
        }
        None => None,
    };
    let adapter =
        choose_adapter(&instance, surface.as_ref()).ok_or(Error::Driver { operation: "wgpu adapter", code: 0 })?;
    let gpu = Gpu::new(&adapter)?;
    Ok(Opened { gpu, adapter, surface })
}

fn choose_adapter(instance: &wgpu::Instance, surface: Option<&wgpu::Surface<'static>>) -> Option<wgpu::Adapter> {
    let request = |fallback| {
        block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: fallback,
            compatible_surface: surface,
            apply_limit_buckets: false,
        }))
        .ok()
    };
    // Left to itself, wgpu may pick CPU-emulated Vulkan over hardware OpenGL on Linux.
    let found = if cfg!(target_os = "linux") {
        block_on(instance.enumerate_adapters(wgpu::Backends::all()))
            .into_iter()
            .filter(|adapter| surface.map_or(true, |surface| adapter.is_surface_supported(surface)))
            .min_by_key(|adapter| {
                let info = adapter.get_info();
                rank_adapter(info.device_type, info.backend)
            })
    } else {
        request(false)
    };
    found.or_else(|| request(true))
}

fn rank_adapter(device: wgpu::DeviceType, backend: wgpu::Backend) -> (u8, bool, u8) {
    let (class, power) = match device {
        wgpu::DeviceType::IntegratedGpu => (0, 0),
        wgpu::DeviceType::DiscreteGpu => (0, 1),
        wgpu::DeviceType::Other => (0, 2),
        wgpu::DeviceType::VirtualGpu => (1, 0),
        wgpu::DeviceType::Cpu => (2, 0),
    };
    (class, backend == wgpu::Backend::Gl, power)
}

#[derive(Clone, Copy)]
pub(crate) struct Window {
    pub display: Option<rwh::RawDisplayHandle>,
    pub window: rwh::RawWindowHandle,
}

// SAFETY: plain handles; the window outlives the backend and the worker thread joins before Drop returns.
unsafe impl Send for Window {}

impl Window {
    fn display(self) -> Option<Display> {
        let windows = || cfg!(windows).then(|| rwh::RawDisplayHandle::Windows(rwh::WindowsDisplayHandle::new()));
        self.display.or_else(windows).map(Display)
    }
}

#[derive(Debug)]
struct Display(rwh::RawDisplayHandle);

// SAFETY: the display connection stays open longer than the worker thread, which alone uses it.
unsafe impl Send for Display {}
unsafe impl Sync for Display {}

impl rwh::HasDisplayHandle for Display {
    fn display_handle(&self) -> Result<rwh::DisplayHandle<'_>, rwh::HandleError> {
        // SAFETY: the display outlives the wgpu instance holding this handle.
        Ok(unsafe { rwh::DisplayHandle::borrow_raw(self.0) })
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
        std::thread::yield_now();
    }
}

impl Gpu {
    fn new(adapter: &wgpu::Adapter) -> Result<Self, Error> {
        let supported = adapter.limits();
        let limits = wgpu::Limits {
            max_texture_dimension_2d: supported.max_texture_dimension_2d.min(MAX_SIDE),
            max_texture_array_layers: supported.max_texture_array_layers,
            ..wgpu::Limits::downlevel_defaults().or_worse_values_from(&supported)
        };
        let (max_side, max_layers) = (limits.max_texture_dimension_2d, limits.max_texture_array_layers);
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: limits,
            memory_hints: wgpu::MemoryHints::Manual {
                suballocated_device_memory_block_size: MEMORY_BLOCK..MEMORY_BLOCK,
            },
            ..Default::default()
        }))
        .map_err(|_| Error::Driver { operation: "wgpu device", code: 0 })?;

        let health = Arc::new(Health::default());
        install_error_callbacks(&device, &health);

        let batch_layout = create_batch_layout(&device);
        let effect_layout = create_effect_layout(&device);
        let info = adapter.get_info();
        let format = pick_color_format(adapter, info.backend);

        let gpu = Self {
            format,
            max_side,
            max_layers,
            is_cpu: info.device_type == wgpu::DeviceType::Cpu,
            tally: Tally::default(),
            next_serial: Cell::new(1),
            batch_shader: create_shader(&device, BATCH_SOURCE),
            effect_shader: create_shader(&device, EFFECT_SOURCE),
            batch_layout,
            effect_layout,
            pipelines: Default::default(),
            blit: RefCell::new(None),
            linear: create_sampler(&device, wgpu::FilterMode::Linear, wgpu::AddressMode::ClampToEdge),
            nearest: create_sampler(&device, wgpu::FilterMode::Nearest, wgpu::AddressMode::ClampToEdge),
            mirror: create_sampler(&device, wgpu::FilterMode::Linear, wgpu::AddressMode::MirrorRepeat),
            blank: create_texture(&device, format, (1, 1), None, TextureKind::Picture, 0),
            health,
            device,
            queue,
        };
        gpu.guard(|| {
            gpu.pipeline(Shader::Main);
        })?;
        gpu.health.check()?;
        Ok(gpu)
    }

    // Reclaim completed command buffers; Intel Vulkan retains 4 MB per new command list.
    pub fn recycle(&self) {
        let _ = self.device.poll(wgpu::PollType::Poll);
    }

    #[cfg(test)]
    pub fn allocated_textures(&self) -> u64 {
        self.next_serial.get() - 1
    }

    pub fn texture(&self, size: (u32, u32), kind: TextureKind) -> Result<Texture, Error> {
        self.allocate(size, None, kind)
    }

    pub fn array(&self, side: u32, layers: u32, kind: TextureKind) -> Result<Texture, Error> {
        self.allocate((side, side), Some(layers), kind)
    }

    fn allocate(&self, size: (u32, u32), layers: Option<u32>, kind: TextureKind) -> Result<Texture, Error> {
        let valid_side = 1..=self.max_side;
        if !valid_side.contains(&size.0) || !valid_side.contains(&size.1) {
            return Err(Error::InvalidArgument("texture size is outside the device's limits"));
        }
        if layers.is_some_and(|layers| layers == 0 || layers > self.max_layers) {
            return Err(Error::InvalidArgument("texture layers are outside the device's limits"));
        }
        let format = if kind == TextureKind::Mask { wgpu::TextureFormat::R8Unorm } else { self.format };
        let serial = self.next_serial.get();
        self.next_serial.set(serial + 1);
        self.guard(|| create_texture(&self.device, format, size, layers, kind, serial))
    }

    pub fn pipeline(&self, shader: Shader) -> &wgpu::RenderPipeline {
        self.pipelines[shader as usize].get_or_init(|| {
            let over = Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING);
            let (entry, blend) = match shader {
                Shader::Main => ("batched", over),
                Shader::Solid => ("solid", None),
                Shader::Composite => ("composite", None),
                Shader::CompositeOver => ("composite", over),
                Shader::BoxBlur => ("box_blur", None),
                Shader::Downsample => ("downsample", None),
                Shader::Picture => ("plain", over),
                Shader::Halve => ("plain", None),
                Shader::KernelBlur => ("kernel", None),
            };
            let (module, layout) = match shader {
                Shader::Main => (&self.batch_shader, Some(&self.batch_layout)),
                Shader::Solid => (&self.effect_shader, None),
                _ => (&self.effect_shader, Some(&self.effect_layout)),
            };
            let quads = wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<Instance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &INSTANCE_ATTRIBUTES,
            };
            self.make_pipeline(module, layout, ("quad", entry), Some(quads), self.format, blend)
        })
    }

    fn make_pipeline(
        &self,
        module: &wgpu::ShaderModule,
        layout: Option<&wgpu::BindGroupLayout>,
        entries: (&str, &str),
        quads: Option<wgpu::VertexBufferLayout<'_>>,
        format: wgpu::TextureFormat,
        blend: Option<wgpu::BlendState>,
    ) -> wgpu::RenderPipeline {
        let groups = [layout];
        let layout = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: if layout.is_some() { &groups } else { &[] },
            immediate_size: 0,
        });
        let topology = if quads.is_some() {
            wgpu::PrimitiveTopology::TriangleStrip
        } else {
            wgpu::PrimitiveTopology::TriangleList
        };
        let buffers = [quads];
        self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some(entries.0),
                compilation_options: Default::default(),
                buffers: if buffers[0].is_some() { &buffers } else { &[] },
            },
            primitive: wgpu::PrimitiveState { topology, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some(entries.1),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        })
    }

    pub fn batch_group(&self, glyphs: &Texture, pictures: &Texture, loose: &[Texture], nearest: bool) -> wgpu::BindGroup {
        debug_assert!(loose.len() <= LOOSE_SLOTS);
        let sampler = if nearest { &self.nearest } else { &self.linear };
        let entries: [wgpu::BindGroupEntry<'_>; LOOSE_SLOTS + 3] = std::array::from_fn(|binding| {
            let resource = match binding {
                0 => wgpu::BindingResource::TextureView(&glyphs.view),
                1 => wgpu::BindingResource::TextureView(&pictures.view),
                _ if binding == LOOSE_SLOTS + 2 => wgpu::BindingResource::Sampler(sampler),
                _ => wgpu::BindingResource::TextureView(&loose.get(binding - 2).unwrap_or(&self.blank).view),
            };
            wgpu::BindGroupEntry { binding: binding as u32, resource }
        });
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.batch_layout,
            entries: &entries,
        })
    }

    pub fn effect_group(&self, source: &Texture, auxiliary: Option<&Texture>, sampling: Sampling) -> wgpu::BindGroup {
        let sampler = match sampling {
            Sampling::Linear => &self.linear,
            Sampling::Nearest => &self.nearest,
            Sampling::Mirror => &self.mirror,
        };
        let auxiliary = auxiliary.unwrap_or(&self.blank);
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.effect_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&source.view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&auxiliary.view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            ],
        })
    }

    pub fn clear_blit_group(&self) {
        if let Some(cache) = self.blit.borrow_mut().as_mut() {
            cache.group = None;
        }
    }

    pub fn blit(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        scene: &Texture,
        target_view: &wgpu::TextureView,
        format: wgpu::TextureFormat,
    ) {
        let mut slot = self.blit.borrow_mut();
        if slot.as_ref().is_some_and(|cache| cache.format != format) {
            *slot = None;
        }
        let cache = slot.get_or_insert_with(|| BlitCache {
            format,
            pipeline: self.blit_pipeline(format),
            group: None,
        });
        if cache.group.as_ref().is_none_or(|(serial, _)| *serial != scene.serial) {
            cache.group = Some((scene.serial, self.effect_group(scene, None, Sampling::Nearest)));
        }
        let (_, group) = cache.group.as_ref().unwrap();
        // SAFETY: the fullscreen triangle covers every pixel with blending disabled.
        let load = wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() });
        let mut pass = begin_render_pass(encoder, target_view, load);
        pass.set_pipeline(&cache.pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..3, 0..1);
        self.tally.add(Metric::RenderPasses, 1);
        self.tally.add(Metric::DrawCalls, 1);
    }

    fn blit_pipeline(&self, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        let module = create_shader(&self.device, BLIT_SOURCE);
        let fragment = if format.remove_srgb_suffix() == format { "copied" } else { "decoded" };
        self.make_pipeline(&module, Some(&self.effect_layout), ("cover", fragment), None, format, None)
    }

    pub fn guard<T>(&self, f: impl FnOnce() -> T) -> Result<T, Error> {
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let internal = self.device.push_error_scope(wgpu::ErrorFilter::Internal);
        let memory = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let value = f();
        // Check OOM first: an allocation failure leaves an invalid object that triggers validation errors.
        let errors = [block_on(memory.pop()), block_on(internal.pop()), block_on(validation.pop())];
        // A lost device answers error scopes with None.
        if self.health.is_lost() {
            return Err(Error::DeviceLost);
        }
        match errors.into_iter().flatten().next() {
            Some(error) => Err(self.health.translate(error)),
            None => Ok(value),
        }
    }
}

fn install_error_callbacks(device: &wgpu::Device, health: &Arc<Health>) {
    let uncaptured = health.clone();
    device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
        let error = uncaptured.translate(error);
        uncaptured.note(error);
    }));
    let lost = health.clone();
    device.set_device_lost_callback(move |reason, _| {
        // `Destroyed` is our own shutdown.
        if reason == wgpu::DeviceLostReason::Unknown {
            lost.note(Error::DeviceLost);
        }
    });
}

fn create_shader(device: &wgpu::Device, source: &'static str) -> wgpu::ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(source.into()),
    })
}

fn create_sampler(
    device: &wgpu::Device,
    filter: wgpu::FilterMode,
    address: wgpu::AddressMode,
) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        address_mode_u: address,
        address_mode_v: address,
        mag_filter: filter,
        min_filter: filter,
        ..Default::default()
    })
}

fn create_batch_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let mut entries = vec![
        texture_entry(0, wgpu::TextureViewDimension::D2Array),
        texture_entry(1, wgpu::TextureViewDimension::D2Array),
    ];
    entries.extend((0..LOOSE_SLOTS as u32).map(|slot| texture_entry(2 + slot, wgpu::TextureViewDimension::D2)));
    entries.push(sampler_entry(2 + LOOSE_SLOTS as u32));
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &entries })
}

fn create_effect_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let entries = [
        texture_entry(0, wgpu::TextureViewDimension::D2),
        texture_entry(1, wgpu::TextureViewDimension::D2),
        sampler_entry(2),
    ];
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &entries })
}

fn create_texture(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    size: (u32, u32),
    layers: Option<u32>,
    kind: TextureKind,
    serial: u64,
) -> Texture {
    let mut usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC;
    if kind == TextureKind::Target {
        usage |= wgpu::TextureUsages::RENDER_ATTACHMENT;
    }
    let dimension = if layers.is_some() { wgpu::TextureViewDimension::D2Array } else { wgpu::TextureViewDimension::D2 };
    let raw = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: layers.unwrap_or(1) },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
        // OpenGL fixes the texture target at creation and would otherwise treat a 1-layer array as plain 2D.
        texture_binding_view_dimension: Some(dimension),
    });
    let view = raw.create_view(&wgpu::TextureViewDescriptor { dimension: Some(dimension), ..Default::default() });
    Texture { raw, view, size, serial, kind }
}

fn pick_color_format(adapter: &wgpu::Adapter, backend: wgpu::Backend) -> wgpu::TextureFormat {
    let features = adapter.get_texture_format_features(wgpu::TextureFormat::Bgra8Unorm);
    let usages = wgpu::TextureUsages::RENDER_ATTACHMENT
        | wgpu::TextureUsages::TEXTURE_BINDING
        | wgpu::TextureUsages::COPY_SRC
        | wgpu::TextureUsages::COPY_DST;
    let flags = wgpu::TextureFormatFeatureFlags::FILTERABLE | wgpu::TextureFormatFeatureFlags::BLENDABLE;
    if backend != wgpu::Backend::Gl && features.allowed_usages.contains(usages) && features.flags.contains(flags) {
        wgpu::TextureFormat::Bgra8Unorm
    } else {
        wgpu::TextureFormat::Rgba8Unorm
    }
}

fn texture_entry(binding: u32, view_dimension: wgpu::TextureViewDimension) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_real_gpu_goes_before_an_emulated_one() {
        use wgpu::{Backend, DeviceType};
        let order = [
            rank_adapter(DeviceType::IntegratedGpu, Backend::Vulkan),
            rank_adapter(DeviceType::DiscreteGpu, Backend::Vulkan),
            rank_adapter(DeviceType::Other, Backend::Gl),
            rank_adapter(DeviceType::VirtualGpu, Backend::Vulkan),
            rank_adapter(DeviceType::Cpu, Backend::Vulkan),
            rank_adapter(DeviceType::Cpu, Backend::Gl),
        ];
        assert!(order.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn every_pipeline_is_valid() {
        let gpu = match open(None) {
            Ok(opened) => opened.gpu,
            Err(Error::Driver { operation: "wgpu adapter", .. }) => return,
            Err(error) => panic!("{error}"),
        };
        for shader in Shader::ALL {
            let made = gpu.guard(|| {
                gpu.pipeline(shader);
            });
            assert_eq!(made, Ok(()), "{shader:?}");
        }
        for format in [gpu.format, gpu.format.add_srgb_suffix()] {
            assert!(gpu.guard(|| gpu.blit_pipeline(format)).is_ok(), "{format:?}");
        }
        assert_eq!(gpu.health.check(), Ok(()));
    }
}
