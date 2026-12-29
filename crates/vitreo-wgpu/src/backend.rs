use super::gpu::Window;
#[cfg(test)]
use super::worker::Counted;
use super::worker::{DeviceInfo, Message, Shared, Worker};
use std::sync::Arc;
use vitreo_core::render::support::{in_move_size_loop, scroll_fits, Presenter};
use vitreo_core::render::{
    validate_write, Acquire, Backend, Batch, Config, Contents, Draw, Error, Format, Id, Limits, Op, Pacing, Pass,
    Pixels, PresentMode, Resource, ResourceTable, Size, Span, Status, Step, Usage,
};
use vitreo_core::Rect;
#[cfg(any(target_os = "windows", target_os = "linux"))]
use vitreo_core::{render::Init, win::NativeWindow};

// Reserved, not committed: wgpu and the graphics driver compile shaders on this thread.
const WORKER_STACK: usize = 4 << 20;
const NO_ANSWER: Error = Error::Driver { operation: "asking the wgpu thread", code: -1 };

#[cfg(any(target_os = "windows", target_os = "linux"))]
pub fn backend(init: Init<NativeWindow>) -> Result<Box<dyn Backend>, Error> {
    let window = native_window(&init.window)?;
    let backend = WgpuBackend::open(Some(window), init.wake)?;
    Ok(Box::new(backend))
}

#[cfg(target_os = "windows")]
fn native_window(window: &NativeWindow) -> Result<Window, Error> {
    use std::num::NonZeroIsize;
    use wgpu::rwh::{RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> isize;
    }

    let hwnd = NonZeroIsize::new(window.hwnd()).ok_or(Error::InvalidArgument("the window has no handle"))?;
    let mut handle = Win32WindowHandle::new(hwnd);
    // SAFETY: a null name queries the current process module, which stays loaded for the process lifetime.
    handle.hinstance = NonZeroIsize::new(unsafe { GetModuleHandleW(std::ptr::null()) });
    Ok(Window {
        display: RawDisplayHandle::Windows(WindowsDisplayHandle::new()),
        window: RawWindowHandle::Win32(handle),
    })
}

#[cfg(target_os = "linux")]
fn native_window(window: &NativeWindow) -> Result<Window, Error> {
    use std::ptr::NonNull;
    use wgpu::rwh::{RawDisplayHandle, RawWindowHandle, XlibDisplayHandle, XlibWindowHandle};

    let display = NonNull::new(window.display()).ok_or(Error::InvalidArgument("the window has no display"))?;
    Ok(Window {
        display: RawDisplayHandle::Xlib(XlibDisplayHandle::new(Some(display), window.screen())),
        window: RawWindowHandle::Xlib(XlibWindowHandle::new(window.window() as _)),
    })
}

pub(crate) struct WgpuBackend {
    presenter: Presenter<Worker>,
    shared: Arc<Shared>,
    info: DeviceInfo,
    table: Option<ResourceTable>,
    size: Size,
    acquired: bool,
    drawn: bool,
    contents_unknown: bool,
}

impl WgpuBackend {
    fn open(window: Option<Window>, wake: Arc<dyn Fn() + Send + Sync>) -> Result<Self, Error> {
        let presenter = Presenter::new(wake, WORKER_STACK)
            .map_err(|_| Error::Driver { operation: "starting the wgpu thread", code: -1 })?;
        let shared = Arc::new(Shared::default());
        presenter.start(Box::new(Worker::new(shared.clone())), [Message::Open(window)]);
        presenter.wait();
        let info = shared.report().opened.take().unwrap_or(Err(NO_ANSWER))?;
        Ok(Self {
            presenter,
            shared,
            info,
            table: None,
            size: [0, 0],
            acquired: false,
            drawn: false,
            contents_unknown: true,
        })
    }

    #[cfg(test)]
    pub(crate) fn offscreen() -> Result<Self, Error> {
        Self::open(None, Arc::new(|| {}))
    }

    #[cfg(test)]
    pub(crate) fn read(&mut self) -> Result<Vec<[u8; 4]>, Error> {
        self.send(Message::Read);
        self.sync_worker();
        self.check_worker_error()?;
        self.shared.report().pixels.take().ok_or(NO_ANSWER)
    }

    #[cfg(test)]
    pub(crate) fn counted(&mut self) -> Result<Counted, Error> {
        self.send(Message::Count);
        self.sync_worker();
        self.check_worker_error()?;
        self.shared.report().counted.take().ok_or(NO_ANSWER)
    }

    fn send(&self, message: Message) {
        let _ = self.presenter.push(message);
    }

    fn sync_worker(&self) {
        self.shared.set_urgent(true);
        self.presenter.wait();
        self.shared.set_urgent(false);
    }

    fn check_worker_error(&mut self) -> Status {
        let status = self.shared.failure.check();
        if status.is_err() {
            self.contents_unknown = true;
            self.send(Message::Abort);
        }
        status
    }

    fn report_counts(&self) {
        std::mem::take(&mut self.shared.report().counts).report();
    }

    fn take_recycled_batch(&self) -> Batch {
        self.shared.report().recycled_batches.pop().unwrap_or_default()
    }

    fn validate(&self, check: impl FnOnce(&ResourceTable) -> Status) -> Status {
        match &self.table {
            Some(table) => check(table),
            None => check(&ResourceTable::new(0, 0, self.limits())),
        }
    }

    fn ensure_frame_active(&mut self) -> Status {
        if !self.acquired {
            return Err(Error::InvalidArgument("drawing requires an acquired frame"));
        }
        self.check_worker_error()
    }
}

impl Drop for WgpuBackend {
    fn drop(&mut self) {
        self.shared.set_urgent(true);
        self.send(Message::Close);
        self.presenter.stop();
    }
}

impl Backend for WgpuBackend {
    fn limits(&self) -> Limits {
        Limits { texture: [self.info.max_side; 2], render_target: [self.info.max_side; 2] }
    }

    fn configure(&mut self, config: &Config) -> Result<Pacing, Error> {
        self.sync_worker();
        // The host treats non-DeviceLost configure errors as fatal; keep other worker errors for the next frame.
        match self.shared.failure.check() {
            Err(Error::DeviceLost) => return Err(Error::DeviceLost),
            Err(Error::SurfaceLost) => {
                self.contents_unknown = true;
                self.send(Message::Abort);
            }
            Err(error) => self.shared.failure.note(error),
            Ok(()) => {}
        }
        if self.acquired {
            return Err(Error::InvalidArgument("cannot configure during a wgpu frame"));
        }
        if config.mode == PresentMode::Immediate && !self.info.supports_immediate {
            return Err(Error::InvalidArgument("the window offers no immediate presentation"));
        }
        if config.size[0] == 0 || config.size[1] == 0 {
            return Err(Error::InvalidArgument("surface size must be nonzero"));
        }
        if config.size[0] > self.info.max_side || config.size[1] > self.info.max_side {
            return Err(Error::InvalidArgument("surface exceeds the limits of the GPU"));
        }
        self.send(Message::Configure(*config));
        self.sync_worker();
        let configured = self.shared.report().configured.take().unwrap_or(Err(NO_ANSWER));
        if self.size != config.size || configured.is_err() {
            self.contents_unknown = true;
        }
        configured?;
        self.size = config.size;
        let may_block = config.mode == PresentMode::Vsync && !self.info.is_cpu;
        Ok(if may_block { Pacing::MayBlock } else { Pacing::HostTimed })
    }

    fn accepts(&self, format: Format, usage: Usage) -> bool {
        match usage {
            Usage::RenderAndSample => format == self.info.color_format,
            Usage::Sampled => format != Format::LcdRgb8,
        }
    }

    fn resource(&mut self, op: Resource<'_>) -> Status {
        // The host destroys resources while recovering from an error; failing here would abort recovery.
        if !matches!(op, Resource::Destroy(_)) {
            self.check_worker_error()?;
        }
        if let Resource::Create { format, usage, .. } = op {
            if !self.accepts(format, usage) {
                return Err(Error::InvalidArgument("the texture format is not supported for this use"));
            }
        }
        let limits = self.limits();
        let table = match (&mut self.table, op) {
            (Some(table), _) => table,
            (table @ None, Resource::Create { id, .. }) => {
                table.insert(ResourceTable::new(id.window(), id.generation(), limits))
            }
            (None, _) => return Err(Error::InvalidArgument("resource ID is not initialized")),
        };
        table.commit_resource(&op)?;
        let message = match op {
            Resource::Create { id, size, format, usage } => Message::Create { id, size, format, usage, bytes: None },
            Resource::Write { region, .. } if region.w == 0 || region.h == 0 => return Ok(()),
            Resource::Write { id, region, stride, bytes } => {
                let format = table.get(id).ok_or(Error::InvalidArgument("write to unknown resource ID"))?.format;
                Message::Write { id, region, bytes: pack_upload(format, self.info.color_format, region, stride, bytes) }
            }
            Resource::Destroy(id) => Message::Destroy(id),
        };
        self.send(message);
        Ok(())
    }

    fn create_sampled_with_data(
        &mut self,
        id: Id,
        size: Size,
        format: Format,
        stride: usize,
        bytes: &[u8],
    ) -> Result<bool, Error> {
        if !self.accepts(format, Usage::Sampled) {
            return Ok(false);
        }
        self.check_worker_error()?;
        let limits = self.limits();
        let table = self.table.get_or_insert_with(|| ResourceTable::new(id.window(), id.generation(), limits));
        let create = Resource::Create { id, size, format, usage: Usage::Sampled };
        table.validate_resource(&create)?;
        let whole = Pixels { x: 0, y: 0, w: size[0], h: size[1] };
        validate_write(whole, size, format, stride, bytes.len())?;
        table.commit_resource(&create)?;
        let packed = pack_upload(format, self.info.color_format, whole, stride, bytes);
        self.send(Message::Create { id, size, format, usage: Usage::Sampled, bytes: Some(packed) });
        Ok(true)
    }

    fn acquire(&mut self) -> Result<Acquire, Error> {
        if self.acquired {
            return Err(Error::InvalidArgument("wgpu frame is already acquired"));
        }
        if in_move_size_loop() {
            self.sync_worker();
        } else if self.presenter.wake_when_idle() {
            return Ok(Acquire::Pending);
        }
        self.report_counts();
        self.check_worker_error()?;
        self.acquired = true;
        self.drawn = false;
        let contents = if self.contents_unknown { Contents::Unknown } else { Contents::Previous };
        Ok(Acquire::Ready(contents))
    }

    fn try_scroll(&mut self, source: Pixels, dy: i32) -> Result<bool, Error> {
        self.ensure_frame_active()?;
        if !scroll_fits(self.size, source, dy) {
            return Ok(false);
        }
        self.drawn = true;
        self.send(Message::Scroll { source, dy });
        Ok(true)
    }

    fn submit(&mut self, pass: Pass<'_>) -> Status {
        self.ensure_frame_active()?;
        self.validate(|table| table.validate_pass(&pass, self.size))?;
        let mut batch = self.take_recycled_batch();
        encode_pass(&pass, &mut batch)?;
        self.drawn = true;
        self.send(Message::Batch(batch));
        Ok(())
    }

    fn submit_batch(&mut self, batch: &mut Batch, unscrolled: &mut Vec<Pixels>) -> Status {
        self.ensure_frame_active()?;
        let given: &Batch = batch;
        for step in &given.steps {
            self.validate(|table| table.validate_step(given, step, self.size))?;
        }
        unscrolled.extend(given.steps.iter().filter_map(|step| match *step {
            Step::Scroll { source, dy } if !scroll_fits(self.size, source, dy) => Some(source),
            _ => None,
        }));
        self.drawn = true;
        self.send(Message::Batch(std::mem::replace(batch, self.take_recycled_batch())));
        Ok(())
    }

    fn present(&mut self, damage: &[Pixels]) -> Status {
        if !self.acquired {
            return Err(Error::InvalidArgument("present requires an acquired frame"));
        }
        self.acquired = false;
        self.check_worker_error()?;
        let clamp_side = |length: u32| length.min(i32::MAX as u32) as i32;
        let damage = damage.iter().map(|d| Rect { x: d.x, y: d.y, w: clamp_side(d.w), h: clamp_side(d.h) }).collect();
        self.send(Message::Present(damage));
        self.contents_unknown = false;
        Ok(())
    }

    fn abort(&mut self) {
        self.acquired = false;
        if std::mem::take(&mut self.drawn) {
            self.contents_unknown = true;
            self.send(Message::Abort);
        }
    }

    fn idle(&mut self) -> Result<bool, Error> {
        if self.acquired || self.presenter.busy() {
            return Ok(true);
        }
        self.report_counts();
        self.check_worker_error()?;
        // Read the previous idle round's result so the UI thread never blocks on the GPU.
        if self.shared.report().idle_pending.take() == Some(false) {
            return Ok(false);
        }
        self.send(Message::Idle);
        Ok(true)
    }
}

fn pack_upload(format: Format, device_color: Format, region: Pixels, stride: usize, bytes: &[u8]) -> Vec<u8> {
    let row = region.w as usize * format.bytes_per_pixel();
    let height = region.h as usize;
    let swap_rb = format != Format::Mask8 && format != device_color;
    if !swap_rb && stride == row {
        return bytes[..row * height].to_vec();
    }
    let mut tight = Vec::with_capacity(row * height);
    if !swap_rb {
        for y in 0..height {
            tight.extend_from_slice(&bytes[y * stride..][..row]);
        }
    } else {
        for y in 0..height {
            for pixel in bytes[y * stride..][..row].chunks_exact(4) {
                tight.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
            }
        }
    }
    tight
}

fn append_span<T: Copy>(all: &mut Vec<T>, more: &[T]) -> Span {
    let start = all.len() as u32;
    all.extend_from_slice(more);
    Span { start, len: more.len() as u32 }
}

fn encode_pass(pass: &Pass<'_>, batch: &mut Batch) -> Status {
    debug_assert!(batch.steps.is_empty(), "`lcd` belongs to the whole batch, so another pass would change it");
    let mut params = None;
    for draw in pass.draws {
        let op = match *draw {
            Draw::Fill { rect, radius, color } => Op::Fill { rect, radius, color },
            Draw::Stroke { rect, radius, width, color } => Op::Stroke { rect, radius, width, color },
            Draw::Wedge { rect, start_rad, end_rad, color } => Op::Wedge { rect, start_rad, end_rad, color },
            Draw::Radial { rect, area, radius, stops } => {
                Op::Radial { rect, area, radius, stops: append_span(&mut batch.stops, stops) }
            }
            Draw::Text { glyphs, color, lcd } => {
                if let Some(lcd) = lcd {
                    if *params.get_or_insert(*lcd) != *lcd {
                        return Err(Error::InvalidArgument("a pass has one set of LCD parameters"));
                    }
                }
                Op::Text { glyphs: append_span(&mut batch.glyphs, glyphs), color, lcd: lcd.is_some() }
            }
            Draw::Image { id, src, dst, filter, opacity, tint, invert } => {
                Op::Image { id, src, dst, filter, opacity, tint, invert }
            }
            Draw::Shadow { rect, radius, offset, blur, spread, inset, color } => {
                Op::Shadow { rect, radius, offset, blur, spread, inset, color }
            }
            Draw::Backdrop { rect, radius, blur } => Op::Backdrop { rect, radius, blur },
            Draw::PushClip { rect, radius } => Op::PushClip { rect, radius },
            Draw::PopClip => Op::PopClip,
        };
        batch.ops.push(op);
    }
    batch.lcd = params.unwrap_or_default();
    let damage = append_span(&mut batch.damage, pass.damage);
    let draws = Span { start: 0, len: batch.ops.len() as u32 };
    batch.steps.push(Step::Pass { target: pass.target, origin: pass.origin, load: pass.load, damage, draws });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conformance::offscreen;
    use std::time::{Duration, Instant};
    use vitreo_core::render::{Filter, Load, Rect as Area, Target};

    const SIZE: Size = [64, 48];
    const WHOLE: Pixels = Pixels { x: 0, y: 0, w: 64, h: 48 };
    const RED: [u8; 4] = [255, 0, 0, 255];

    fn config(size: Size) -> Config {
        Config { size, mode: PresentMode::Vsync, background: 0x102030, live_resize: false }
    }

    fn configured_backend() -> Option<WgpuBackend> {
        let mut backend = offscreen()?;
        backend.configure(&config(SIZE)).unwrap();
        Some(backend)
    }

    fn wait_acquire(backend: &mut WgpuBackend) -> Result<Contents, Error> {
        let start = Instant::now();
        loop {
            match backend.acquire()? {
                Acquire::Ready(contents) => return Ok(contents),
                Acquire::Pending => assert!(start.elapsed() < Duration::from_secs(5), "no frame in 5 s"),
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn paint(backend: &mut WgpuBackend) -> Status {
        let rect = Area { x: 0.0, y: 0.0, w: 64.0, h: 48.0 };
        let draws = [Draw::Backdrop { rect, radius: 4.0, blur: 9.0 }, Draw::Fill { rect, radius: 0.0, color: RED }];
        backend.submit(Pass { target: Target::Scene, origin: [0, 0], load: Load::Keep, damage: &[WHOLE], draws: &draws })
    }

    #[test]
    fn a_new_scene_has_the_background_and_the_size_asked_for() {
        let Some(mut backend) = configured_backend() else { return };
        assert_eq!(backend.read().unwrap(), vec![[0x10, 0x20, 0x30, 255]; 64 * 48]);
        backend.configure(&config([20, 10])).unwrap();
        assert_eq!(backend.read().unwrap().len(), 200);
    }

    #[test]
    fn a_drop_with_work_pending_ends_the_thread() {
        let Some(mut backend) = configured_backend() else { return };
        wait_acquire(&mut backend).unwrap();
        for _ in 0..50 {
            paint(&mut backend).unwrap();
        }
        let shared = Arc::downgrade(&backend.shared);
        drop(backend);
        assert!(shared.upgrade().is_none(), "the worker outlived its backend");
    }

    #[test]
    fn a_late_error_reaches_the_next_frame_once() {
        let Some(mut backend) = configured_backend() else { return };
        wait_acquire(&mut backend).unwrap();
        paint(&mut backend).unwrap();
        backend.present(&[WHOLE]).unwrap();
        backend.send(Message::Fail(Error::OutOfMemory));
        assert_eq!(wait_acquire(&mut backend), Err(Error::OutOfMemory));
        assert_eq!(wait_acquire(&mut backend), Ok(Contents::Unknown));
        paint(&mut backend).unwrap();
        assert_eq!(backend.read().unwrap()[0], RED);
        backend.present(&[WHOLE]).unwrap();
        assert_eq!(wait_acquire(&mut backend), Ok(Contents::Previous));
    }

    #[test]
    fn configuring_mends_a_lost_surface_and_keeps_another_error_for_the_frame() {
        let Some(mut backend) = configured_backend() else { return };
        backend.send(Message::Fail(Error::SurfaceLost));
        backend.configure(&config(SIZE)).unwrap();
        assert_eq!(wait_acquire(&mut backend), Ok(Contents::Unknown));
        backend.abort();
        backend.send(Message::Fail(Error::OutOfMemory));
        backend.configure(&config(SIZE)).unwrap();
        assert_eq!(wait_acquire(&mut backend), Err(Error::OutOfMemory));
    }

    #[test]
    fn a_lost_device_stays_lost() {
        let Some(mut backend) = configured_backend() else { return };
        wait_acquire(&mut backend).unwrap();
        backend.send(Message::Fail(Error::DeviceLost));
        backend.sync_worker();
        assert_eq!(paint(&mut backend), Err(Error::DeviceLost));
        backend.abort();
        assert_eq!(backend.configure(&config(SIZE)), Err(Error::DeviceLost));
        assert_eq!(wait_acquire(&mut backend), Err(Error::DeviceLost));
        assert_eq!(backend.configure(&config([20, 10])), Err(Error::DeviceLost));
    }

    #[test]
    fn idle_rounds_come_to_an_end() {
        let Some(mut backend) = configured_backend() else { return };
        wait_acquire(&mut backend).unwrap();
        paint(&mut backend).unwrap();
        backend.present(&[WHOLE]).unwrap();
        let start = Instant::now();
        while backend.idle().unwrap() {
            assert!(start.elapsed() < Duration::from_secs(10), "there is always something left to free");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn create_layer(backend: &mut WgpuBackend, slot: u64) -> Id {
        let id = Id::from_parts(1, 1, slot);
        let (format, usage) = (backend.info.color_format, Usage::RenderAndSample);
        backend.resource(Resource::Create { id, size: SIZE, format, usage }).unwrap();
        id
    }

    fn draw_layer_to_scene(backend: &mut WgpuBackend, id: Id) {
        let dst = Area { x: 0.0, y: 0.0, w: 64.0, h: 48.0 };
        let filter = Filter::Linear;
        let draws = [Draw::Image { id, src: WHOLE, dst, filter, opacity: 1.0, tint: None, invert: 0.0 }];
        let load = Load::Clear(RED);
        backend.submit(Pass { target: Target::Scene, origin: [0, 0], load, damage: &[WHOLE], draws: &draws }).unwrap();
    }

    #[test]
    fn a_layer_made_from_a_spare_is_empty() {
        const GREEN: [u8; 4] = [0, 255, 0, 255];
        let Some(mut backend) = configured_backend() else { return };
        wait_acquire(&mut backend).unwrap();
        let fill = |backend: &mut WgpuBackend, id, damage: Pixels| {
            let (target, load) = (Target::Texture(id), Load::Clear(GREEN));
            let pass = Pass { target, origin: [0, 0], load, damage: &[damage], draws: &[] };
            backend.submit(pass).unwrap();
        };
        let first = create_layer(&mut backend, 1);
        fill(&mut backend, first, WHOLE);
        draw_layer_to_scene(&mut backend, first);
        assert_eq!(backend.read().unwrap(), vec![GREEN; 64 * 48]);
        backend.resource(Resource::Destroy(first)).unwrap();
        backend.counted().unwrap();

        let read = create_layer(&mut backend, 2);
        draw_layer_to_scene(&mut backend, read);
        assert_eq!(backend.read().unwrap(), vec![RED; 64 * 48], "read before anything was drawn");
        fill(&mut backend, read, WHOLE);
        backend.resource(Resource::Destroy(read)).unwrap();

        let cleared_in_part = create_layer(&mut backend, 3);
        fill(&mut backend, cleared_in_part, Pixels { w: 32, ..WHOLE });
        draw_layer_to_scene(&mut backend, cleared_in_part);
        let pixels = backend.read().unwrap();
        assert_eq!((pixels[31], pixels[32]), (GREEN, RED));
        assert_eq!(backend.counted().unwrap().textures, 0, "the spare was not used");
    }

    #[test]
    fn pictures_keep_their_textures_when_a_batch_is_cut() {
        let Some(mut backend) = configured_backend() else { return };
        wait_acquire(&mut backend).unwrap();
        let shade = |slot: usize| [slot as u8 * 25, slot as u8 * 25, slot as u8 * 25, 255];
        let ids: [Id; 10] = std::array::from_fn(|slot| {
            let id = Id::from_parts(1, 1, slot as u64 + 1);
            let format = backend.info.color_format;
            assert_eq!(backend.create_sampled_with_data(id, [2, 2], format, 8, &shade(slot).repeat(4)), Ok(true));
            id
        });
        // The first 2000 fill whole batches with 3 textures; the rest use more textures than one batch binds.
        let slot = |pixel: usize| if pixel < 2000 { pixel % 3 } else { pixel % ids.len() };
        let draws: Vec<_> = (0..64 * 48)
            .map(|pixel| Draw::Image {
                id: ids[slot(pixel)],
                src: Pixels { x: 0, y: 0, w: 2, h: 2 },
                dst: Area { x: (pixel % 64) as f32, y: (pixel / 64) as f32, w: 1.0, h: 1.0 },
                filter: if pixel < 2000 || pixel % 5 < 3 { Filter::Linear } else { Filter::Nearest },
                opacity: 1.0,
                tint: None,
                invert: 0.0,
            })
            .collect();
        let load = Load::Clear(RED);
        backend.submit(Pass { target: Target::Scene, origin: [0, 0], load, damage: &[WHOLE], draws: &draws }).unwrap();
        let expected: Vec<_> = (0..64 * 48).map(|pixel| shade(slot(pixel))).collect();
        assert!(backend.read().unwrap() == expected, "a picture was drawn with the texture of another");
    }

    #[test]
    fn pages_outlive_an_error_after_the_array_grew() {
        let Some(mut backend) = configured_backend() else { return };
        let [first, second] = [1, 2].map(|slot| Id::from_parts(1, 1, slot));
        let (size, format) = ([256; 2], Format::Mask8);
        assert_eq!(backend.create_sampled_with_data(first, size, format, 256, &[255; 256 * 256]), Ok(true));
        // Create without initial bytes so no upload flushes the array-growth copy.
        backend.resource(Resource::Create { id: second, size, format, usage: Usage::Sampled }).unwrap();
        backend.send(Message::Fail(Error::OutOfMemory));
        assert_eq!(wait_acquire(&mut backend), Err(Error::OutOfMemory));
        wait_acquire(&mut backend).unwrap();
        draw_layer_to_scene(&mut backend, first);
        assert_eq!(backend.read().unwrap(), vec![[255; 4]; 64 * 48]);
    }

    #[test]
    fn an_upload_is_packed_in_the_order_of_the_device() {
        let region = Pixels { x: 3, y: 5, w: 2, h: 2 };
        let bytes: Vec<u8> = (0..18).collect();
        let same = pack_upload(Format::Rgba8, Format::Rgba8, region, 10, &bytes);
        assert_eq!(same, [0, 1, 2, 3, 4, 5, 6, 7, 10, 11, 12, 13, 14, 15, 16, 17]);
        let swapped = pack_upload(Format::Bgra8, Format::Rgba8, region, 10, &bytes);
        assert_eq!(swapped, [2, 1, 0, 3, 6, 5, 4, 7, 12, 11, 10, 13, 16, 15, 14, 17]);
        assert_eq!(pack_upload(Format::Mask8, Format::Bgra8, region, 10, &bytes), [0, 1, 10, 11]);
        assert_eq!(pack_upload(Format::Rgba8, Format::Rgba8, region, 8, &bytes[..16]), &bytes[..16]);
        assert_eq!(pack_upload(Format::Mask8, Format::Bgra8, region, 2, &bytes[..4]), &bytes[..4]);
    }
}
