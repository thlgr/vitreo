use super::device::{BindFlags, Device, DeviceOptions, Driver, GpuTexture, Native};
use super::draw::{render_color, Draw as NativeDraw, Group};
use super::present::{Presenter, Work};
use vitreo_core::raster::blur_support;
use vitreo_core::Rect as NativeRect;
use vitreo_core::render::{
    self, Acquire, Backend, Config, Contents, Draw, Error, Format, Init, Limits, Load,
    Pacing, Pass, Pixels, PresentMode, Resource, ResourceTable, Status, Target, Usage,
};
use vitreo_core::idhash::IdMap;
use vitreo_core::win;
use vitreo_core::PixelSurface;
use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Instant;

thread_local! {
    static BRIDGES: RefCell<HashMap<isize, Rc<RefCell<Option<Bridge>>>>> = RefCell::new(HashMap::new());
}

fn with_bridge<R>(hwnd: isize, f: impl FnOnce(&RefCell<Option<Bridge>>) -> R) -> R {
    let cell = BRIDGES.with(|bridges| bridges.borrow_mut().entry(hwnd).or_default().clone());
    f(&cell)
}

fn with_frames<R>(hwnd: isize, f: impl FnOnce(Option<&HashMap<render::Id, Shown>>) -> R) -> R {
    with_bridge(hwnd, |bridge| {
        let bridge = bridge.borrow();
        f(bridge.as_ref().map(|bridge| &bridge.frames))
    })
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn WaitForMultipleObjects(count: u32, handles: *const isize, all: i32, milliseconds: u32) -> u32;
    fn WaitForSingleObject(handle: isize, milliseconds: u32) -> u32;
    fn CreateEventW(attributes: *const c_void, manual: i32, initial: i32, name: *const u16) -> isize;
    fn SetEvent(handle: isize) -> i32;
    fn GetCurrentProcess() -> *mut c_void;
    fn DuplicateHandle(
        source_process: *mut c_void,
        source: isize,
        target_process: *mut c_void,
        target: *mut isize,
        access: u32,
        inherit: i32,
        options: u32,
    ) -> i32;
    fn CloseHandle(handle: isize) -> i32;
    fn GetCurrentThreadId() -> u32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetGUIThreadInfo(thread: u32, info: *mut GuiThreadInfo) -> i32;
}

#[repr(C)]
#[allow(dead_code)]
struct GuiThreadInfo {
    size: u32,
    flags: u32,
    windows: [isize; 6],
    caret: [i32; 4],
}

const GUI_INMOVESIZE: u32 = 0x2;
const WAIT_IDLE: u8 = 0;
const WAIT_ACTIVE: u8 = 1;
const WAIT_READY: u8 = 2;
const FRAME_WAIT_MS: u32 = 50;
const OCCLUDED_POLL_MS: u32 = 250;
const INFINITE: u32 = u32::MAX;
const DUPLICATE_SAME_ACCESS: u32 = 0x2;
const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 0x102;
const E_INVALIDARG: i64 = 0x8007_0057u32 as i32 as i64;
const E_UNEXPECTED: i64 = 0x8000_ffffu32 as i32 as i64;

// Native frames stay on the GPU; lent frames are sampled in place while `hold` lives, others are copied.
struct Bridge {
    owner: usize,
    native: Native,
    presenter: Option<Rc<Presenter<Gpu>>>,
    frames: HashMap<render::Id, Shown>,
    // Cached SRVs for lent capture-pool textures, tagged with last-used lend counter.
    views: Vec<(Rc<GpuTexture>, u64)>,
    lends: u64,
    unregistered: Vec<(render::Id, render::Size)>,
}

struct Shown {
    texture: Rc<GpuTexture>,
    hold: Option<Box<dyn Any>>,
}

const LENT_VIEWS_AGE: u64 = 8;

/// Borrows the current window's ID3D11Device, for native producers on the UI thread. From
/// then on all of the window's device work stays on the UI thread, so the producer may use the
/// device's immediate context between frames.
pub fn device() -> Option<*mut c_void> {
    let hwnd = win::handle();
    settle_native(hwnd);
    with_bridge(hwnd, |bridge| bridge.borrow().as_ref().map(|bridge| bridge.native.raw_device()))
}

// Drop bridge borrow before waiting: `presenter.wait()` may re-enter the window procedure.
fn settle_native(hwnd: isize) {
    let presenter = with_bridge(hwnd, |bridge| bridge.borrow().as_ref().and_then(|bridge| bridge.presenter.clone()));
    if let Some(presenter) = presenter {
        presenter.wait();
    }
}

/// Copies a native BGRA8 frame into `surface`, which then draws it.
///
/// # Safety
/// `source` must be a live ID3D11Texture2D from [`device`] on the UI thread. Its first
/// subresource must be single-sampled BGRA8, with exactly the supplied dimensions and
/// ready to read for the duration of the call.
pub unsafe fn copy_frame(
    surface: &mut PixelSurface,
    source: *mut c_void,
    width: u32,
    height: u32,
) -> std::io::Result<()> {
    settle_native(win::handle());
    surface.with_native_frame([width, height], |id| copy_native_frame(id, source, width, height))
}

/// Shows a native frame in `surface`, sampled in place where the device allows and
/// copied otherwise. `frame` keeps `source` checked out: it is dropped when a newer
/// frame replaces it, or before returning when the frame is copied.
///
/// # Safety
/// As for [`copy_frame`], and `source` must stay unchanged while `frame` lives.
pub unsafe fn show_frame(
    surface: &mut PixelSurface,
    source: *mut c_void,
    width: u32,
    height: u32,
    frame: Box<dyn Any>,
) -> std::io::Result<()> {
    settle_native(win::handle());
    surface.with_native_frame([width, height], |id| lend_native_frame(id, source, width, height, frame))
}

/// # Safety
/// `source` must be a live single-sampled BGRA8 texture of exactly `width`x`height`
/// on [`native_device`], readable for the duration of the call.
unsafe fn copy_native_frame(
    id: render::Id,
    source: *mut c_void,
    width: u32,
    height: u32,
) -> std::io::Result<()> {
    let released = with_bridge(win::handle(), |bridge| {
        let mut bridge = bridge.borrow_mut();
        let bridge = bridge
            .as_mut()
            .ok_or_else(|| std::io::Error::other("no generic D3D11 backend"))?;
        bridge.register(id, width, height)?;
        let mut released = None;
        if !bridge.frames.get(&id).is_some_and(|shown| shown.hold.is_none()) {
            let texture = bridge
                .native
                .create_texture(width, height)
                .map_err(std::io::Error::other)?;
            released = bridge.frames.insert(id, Shown { texture: Rc::new(texture), hold: None });
        }
        bridge.native.copy_level0(&bridge.frames[&id].texture, source);
        Ok::<_, std::io::Error>(released)
    })?;
    drop(released);
    Ok(())
}

/// # Safety
/// `source` must be a live single-sampled BGRA8 texture of exactly `width`x`height`
/// on [`native_device`], unchanged while `hold` lives.
unsafe fn lend_native_frame(
    id: render::Id,
    source: *mut c_void,
    width: u32,
    height: u32,
    hold: Box<dyn Any>,
) -> std::io::Result<()> {
    let released = with_bridge(win::handle(), |bridge| {
        let mut bridge = bridge.borrow_mut();
        let bridge = bridge
            .as_mut()
            .ok_or_else(|| std::io::Error::other("no generic D3D11 backend"))?;
        bridge.register(id, width, height)?;
        bridge.lends += 1;
        let lends = bridge.lends;
        let cached = bridge.views.iter_mut().find(|(view, _)| view.raw_texture() == source);
        let view = match cached {
            Some((view, used)) => {
                *used = lends;
                view.clone()
            }
            None => match bridge.native.view(source, width, height) {
                Ok(view) => {
                    let view = Rc::new(view);
                    bridge.views.push((view.clone(), lends));
                    view
                }
                // Not shader-readable: fall back to a copy.
                Err(_) => return Ok(None),
            },
        };
        let released = bridge.frames.insert(id, Shown { texture: view, hold: Some(hold) });
        bridge.views.retain(|(view, used)| Rc::strong_count(view) > 1 || lends - used < LENT_VIEWS_AGE);
        Ok::<_, std::io::Error>(Some(released))
    })?;
    match released {
        Some(released) => drop(released),
        None => copy_native_frame(id, source, width, height)?,
    }
    Ok(())
}

impl Bridge {
    fn register(&mut self, id: render::Id, width: u32, height: u32) -> std::io::Result<()> {
        match self.frames.get(&id) {
            None if !self.unregistered.iter().any(|(pending, _)| *pending == id) => {
                self.unregistered.push((id, [width, height]));
                Ok(())
            }
            Some(shown) if (shown.texture.width(), shown.texture.height()) != (width, height) => {
                Err(std::io::Error::other("native frame size changed for its ID"))
            }
            _ => Ok(()),
        }
    }
}

// Frame work moves `Gpu` to the present thread; `home()` waits to take it back.
pub(crate) struct D3d11Backend {
    hwnd: isize,
    gpu: Option<Box<Gpu>>,
    presenter: Option<Rc<Presenter<Gpu>>>,
    context_shared: Arc<AtomicBool>,
    gate: Gate,
    table: Option<ResourceTable>,
    acquired: bool,
    unknown: bool,
    occluded: bool,
    // Lazily spawned on first wait (for host_waits, only needed for occlusion polls).
    waiter: Option<Waiter>,
    host_waits: bool,
    wake: Arc<dyn Fn() + Send + Sync>,
    queued: Vec<NativeRect>,
    spare_items: Vec<Item>,
    failed: Option<Error>,
    churn: u64,
    warmed: bool,
    trim_due: bool,
}

struct ClipFrame {
    prior: NativeRect,
    inside: bool,
    group: Option<Group>,
}

// Latches DXGI frame-latency signals separately from `Gpu` so polls work while a job is in flight.
struct Gate {
    waitable: isize,
    ready: bool,
}

impl Gate {
    fn poll(&mut self) -> Result<bool, Error> {
        if self.ready {
            return Ok(true);
        }
        match unsafe { WaitForSingleObject(self.waitable, 0) } {
            WAIT_OBJECT_0 => {
                self.ready = true;
                Ok(true)
            }
            WAIT_TIMEOUT => Ok(false),
            _ => Err(Error::Driver { operation: "waiting for the frame latency object", code: E_INVALIDARG }),
        }
    }
}

pub(crate) struct Gpu {
    device: Device,
    draw: NativeDraw,
    resources: IdMap<render::Id, GpuTexture>,
    opaque_targets: IdMap<render::Id, ()>,
    spare_targets: Vec<(GpuTexture, Instant)>,
    regions: Vec<NativeRect>,
    clips: Vec<ClipFrame>,
    items: Vec<Item>,
    handed: Handed,
    failure: Option<Error>,
    hidden: bool,
    // Frame-latency token taken for an unissued flip.
    unspent: bool,
    flipped: Vec<NativeRect>,
}

// SAFETY: a `Gpu` shares no memory with what stays on the UI thread. It holds no `Rc`, its `Cell`s
// are its own, the batches it was handed are its own plain arrays, and the flag it shares with
// the bridge is an `Arc<AtomicBool>`. Its raw pointers
// are COM references it owns, directly or through its textures, or point into its own textures
// (the draw target of a pass). D3D11 devices are free-threaded, and the immediate context and the
// swap chain may be used from any thread, one at a time: the job holds the `Gpu` alone, and the
// bridge's own references to the device and context are used only after `settle_native` waited
// for the job, with no job started after (see `apart`).
unsafe impl Send for Gpu {}

pub(crate) enum Item {
    Pass { batch: usize, target: Target, origin: [i32; 2], load: Load, damage: render::Span, draws: render::Span },
    Scroll { source: Pixels, dy: i32 },
    Present { flip: Option<Vec<NativeRect>> },
    Flip { rects: Vec<NativeRect>, restore: bool },
    Destroy(render::Id),
    // A draw nobody sees: the driver compiles the shaders while the app builds its window.
    Warm,
}

impl Item {
    fn flips(&self) -> bool {
        matches!(self, Item::Flip { .. } | Item::Present { flip: Some(_), .. })
    }
}

#[derive(Default)]
struct Handed {
    batches: Vec<render::Batch>,
    spare: Vec<render::Batch>,
}

impl Handed {
    fn take(&mut self, batch: &mut render::Batch, pending: bool) -> usize {
        if !pending {
            for mut read in self.batches.drain(..) {
                read.clear();
                self.spare.push(read);
            }
        }
        let back = self.spare.pop().unwrap_or_default();
        self.batches.push(std::mem::replace(batch, back));
        self.batches.len() - 1
    }
}

fn collect(items: &mut Vec<Item>, index: usize, batch: &render::Batch, scene: [u32; 2], unscrolled: &mut Vec<Pixels>) -> [u64; 3] {
    let mut counts = [0; 3];
    for step in &batch.steps {
        match *step {
            render::Step::Pass { target, origin, load, damage, draws } => {
                counts[0] += 1;
                counts[1] += u64::from(draws.len);
                items.push(Item::Pass { batch: index, target, origin, load, damage, draws });
            }
            render::Step::Scroll { source, dy } if scroll_fits(scene, source, dy) => {
                counts[2] += 1;
                items.push(Item::Scroll { source, dy });
            }
            render::Step::Scroll { source, .. } => unscrolled.push(source),
        }
    }
    counts
}

fn scroll_fits(scene: [u32; 2], source: Pixels, dy: i32) -> bool {
    let [width, height] = scene;
    !(source.x < 0
        || source.y < 0
        || source.w == 0
        || source.h == 0
        || source.w > width.saturating_sub(source.x as u32)
        || source.h > height.saturating_sub(source.y as u32)
        || dy == 0
        || dy.unsigned_abs() >= source.h)
}

#[derive(Clone, Copy)]
struct Drawn<'a> {
    target: Target,
    origin: [i32; 2],
    load: Load,
    damage: &'a [Pixels],
    draws: Draws<'a>,
}

impl<'a> Drawn<'a> {
    fn lent(pass: Pass<'a>) -> Self {
        Self { target: pass.target, origin: pass.origin, load: pass.load, damage: pass.damage, draws: Draws::Lent(pass.draws) }
    }
}

#[derive(Clone, Copy)]
enum Draws<'a> {
    Lent(&'a [Draw<'a>]),
    Handed(&'a render::Batch, &'a [render::Op]),
}

impl<'a> Draws<'a> {
    fn len(self) -> usize {
        match self {
            Draws::Lent(draws) => draws.len(),
            Draws::Handed(_, ops) => ops.len(),
        }
    }

    fn get(self, index: usize) -> Draw<'a> {
        match self {
            Draws::Lent(draws) => draws[index],
            Draws::Handed(batch, ops) => batch.draw(&ops[index]),
        }
    }

    fn after(self, index: usize) -> Self {
        match self {
            Draws::Lent(draws) => Draws::Lent(&draws[index..]),
            Draws::Handed(batch, ops) => Draws::Handed(batch, &ops[index..]),
        }
    }

    fn iter(self) -> impl Iterator<Item = Draw<'a>> {
        (0..self.len()).map(move |index| self.get(index))
    }
}

struct Waiter {
    state: Arc<AtomicU8>,
    timeout: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    request: isize,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Waiter {
    fn new(frame: isize, wake: Arc<dyn Fn() + Send + Sync>) -> Result<Self, Error> {
        let driver = |operation| Error::Driver { operation, code: -1 };
        let process = unsafe { GetCurrentProcess() };
        let mut handle = 0;
        if unsafe { DuplicateHandle(process, frame, process, &mut handle, 0, 0, DUPLICATE_SAME_ACCESS) } == 0 {
            return Err(driver("duplicating the DXGI wait handle"));
        }
        let request = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if request == 0 {
            unsafe { CloseHandle(handle) };
            return Err(driver("creating the frame wait event"));
        }
        let state = Arc::new(AtomicU8::new(WAIT_IDLE));
        let timeout = Arc::new(AtomicU32::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (thread_state, thread_timeout, thread_stop) = (state.clone(), timeout.clone(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("vitreo-frame-wait".into())
            .stack_size(64 * 1024)
            .spawn(move || {
                loop {
                    unsafe { WaitForSingleObject(request, INFINITE) };
                    if thread_stop.load(Ordering::Acquire) {
                        break;
                    }
                    let sleep = thread_timeout.load(Ordering::Acquire);
                    let ready = if sleep == 0 {
                        let handles = [handle, request];
                        unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, FRAME_WAIT_MS) == 0 }
                    } else {
                        unsafe { WaitForSingleObject(request, sleep) };
                        false
                    };
                    if thread_stop.load(Ordering::Acquire) {
                        break;
                    }
                    thread_state.store(if ready { WAIT_READY } else { WAIT_IDLE }, Ordering::Release);
                    wake();
                }
                unsafe {
                    CloseHandle(handle);
                    CloseHandle(request);
                }
            })
            .map_err(|_| driver("starting the frame wait thread"))?;
        Ok(Self {
            state,
            timeout,
            stop,
            request,
            thread: Some(thread),
        })
    }

    fn arm(&self, sleep_ms: u32) {
        self.timeout.store(sleep_ms, Ordering::Release);
        self.state.store(WAIT_ACTIVE, Ordering::Release);
        unsafe { SetEvent(self.request) };
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        unsafe { SetEvent(self.request) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Creates the Direct3D 11 executor; pass it to `Plugins::renderer`.
pub fn backend(init: Init<win::NativeWindow>) -> Result<Box<dyn Backend>, Error> {
    let Init { window, size, wake } = init;
    let hwnd = window.hwnd();
    let options = DeviceOptions {
        debug_layer: false,
        driver: Driver::Hardware,
    };
    let device = Device::new(window.hwnd() as *mut _, size[0], size[1], options)
        .map_err(|error| error.render_error())?;
    let draw = NativeDraw::new(&device).map_err(draw_error)?;
    let native = device.native();
    let gate = Gate { waitable: device.present_handle(), ready: false };
    let context_shared = device.context_shared();
    let presenter = Presenter::<Gpu>::new(wake.clone()).ok().map(Rc::new);
    let gpu = Box::new(Gpu {
        device,
        draw,
        resources: IdMap::default(),
        opaque_targets: IdMap::default(),
        spare_targets: Vec::new(),
        regions: Vec::new(),
        clips: Vec::new(),
        items: Vec::new(),
        handed: Handed::default(),
        failure: None,
        hidden: false,
        unspent: false,
        flipped: Vec::new(),
    });
    let backend = Box::new(D3d11Backend {
        hwnd,
        gpu: Some(gpu),
        presenter: presenter.clone(),
        context_shared,
        gate,
        table: None,
        acquired: false,
        unknown: true,
        occluded: false,
        waiter: None,
        host_waits: false,
        wake,
        queued: Vec::new(),
        spare_items: Vec::new(),
        failed: None,
        churn: 0,
        warmed: false,
        trim_due: false,
    });
    let owner = &*backend as *const D3d11Backend as usize;
    with_bridge(hwnd, |bridge| {
        *bridge.borrow_mut() = Some(Bridge {
            owner,
            native,
            presenter,
            frames: HashMap::new(),
            views: Vec::new(),
            lends: 0,
            unregistered: Vec::new(),
        })
    });
    Ok(backend)
}

impl Drop for D3d11Backend {
    fn drop(&mut self) {
        if let Some(presenter) = &self.presenter {
            presenter.stop();
        }
        self.home();
        let owner = self as *const D3d11Backend as usize;
        let released = with_bridge(self.hwnd, |bridge| {
            let mut bridge = bridge.borrow_mut();
            if bridge.as_ref().is_some_and(|bridge| bridge.owner == owner) {
                bridge.take()
            } else {
                None
            }
        });
        BRIDGES.with(|bridges| {
            let mut bridges = bridges.borrow_mut();
            if bridges.get(&self.hwnd).is_some_and(|cell| cell.borrow().is_none()) {
                bridges.remove(&self.hwnd);
            }
        });
        drop(released);
    }
}

fn held(gpu: &mut Option<Box<Gpu>>) -> &mut Gpu {
    gpu.as_deref_mut().expect("the device is held by a job on the present thread")
}

fn in_flight<W: Work>(presenter: Option<&Presenter<W>>) -> bool {
    presenter.is_some_and(|presenter| presenter.wake_when_idle())
}

// Move/size loop ticks don't retry on wake, so frames there must block instead of returning Pending.
fn in_move_size_loop() -> bool {
    let mut info = GuiThreadInfo {
        size: std::mem::size_of::<GuiThreadInfo>() as u32,
        flags: 0,
        windows: [0; 6],
        caret: [0; 4],
    };
    // SAFETY: `info` is a GUITHREADINFO with its size set, borrowed for the call alone.
    let found = unsafe { GetGUIThreadInfo(GetCurrentThreadId(), &mut info) } != 0;
    found && info.flags & GUI_INMOVESIZE != 0
}

impl D3d11Backend {
    fn acquire_frame(&mut self) -> Result<Acquire, Error> {
        if let Some(waiter) = &self.waiter {
            match waiter.state.load(Ordering::Acquire) {
                WAIT_ACTIVE => return Ok(Acquire::Pending),
                WAIT_READY => {
                    waiter.state.store(WAIT_IDLE, Ordering::Release);
                    self.gate.ready = true;
                }
                _ => {}
            }
        }
        if self.occluded {
            if self.gpu().device.occluded().map_err(|error| error.render_error())? {
                self.wait(OCCLUDED_POLL_MS)?;
                return Ok(Acquire::Pending);
            }
            self.occluded = false;
            self.unknown = true;
        }
        // Hosts waiting on the frame handle draw now and defer the flip.
        if !self.gate.poll()? && !self.host_waits {
            self.wait(0)?;
            return Ok(Acquire::Pending);
        }
        self.acquired = true;
        Ok(Acquire::Ready(if self.unknown {
            Contents::Unknown
        } else {
            Contents::Previous
        }))
    }

    fn wait(&mut self, sleep_ms: u32) -> Status {
        if self.waiter.is_none() {
            self.waiter = Some(Waiter::new(self.gate.waitable, self.wake.clone())?);
        }
        self.waiter.as_ref().unwrap().arm(sleep_ms);
        Ok(())
    }

    // Keep work on the UI thread when a native producer shares the device or bridge frames exist.
    fn apart(&self) -> bool {
        self.presenter.is_some()
            && !self.context_shared.load(Ordering::Acquire)
            && with_bridge(self.hwnd, |bridge| {
                bridge.borrow().as_ref().is_none_or(|bridge| bridge.frames.is_empty() && bridge.unregistered.is_empty())
            })
    }

    fn gpu(&mut self) -> &mut Gpu {
        if self.gpu.is_none() {
            self.home();
        }
        held(&mut self.gpu)
    }

    fn home(&mut self) {
        if self.gpu.is_none() {
            self.gpu = self.presenter.as_ref().and_then(|presenter| presenter.finish());
        }
        self.absorb();
    }

    fn absorb(&mut self) {
        let Some(gpu) = self.gpu.as_deref_mut() else { return };
        gpu.device.tally().report();
        let failure = gpu.failure.take();
        let hidden = std::mem::take(&mut gpu.hidden);
        let unspent = std::mem::take(&mut gpu.unspent);
        let stale = gpu.device.take_stale();
        if unspent {
            self.gate.ready = true;
        }
        if hidden {
            self.unknown = true;
        }
        if stale {
            self.occluded = true;
            self.unknown = true;
            self.queued.clear();
        }
        if let Some(error) = failure {
            self.queued.clear();
            self.unknown = true;
            self.failed.get_or_insert(error);
        }
    }

    fn drain(&mut self) {
        let Some(gpu) = self.gpu.as_deref_mut() else { return };
        if gpu.items.is_empty() {
            return;
        }
        let mut items = std::mem::take(&mut gpu.items);
        with_frames(self.hwnd, |frames| {
            for item in items.drain(..) {
                gpu.run_item(item, frames);
            }
        });
        gpu.items = items;
        self.absorb();
    }

    fn settle(&mut self) -> Status {
        self.home();
        self.drain();
        self.deliver()
    }

    fn deliver(&mut self) -> Status {
        self.failed.take().map_or(Ok(()), Err)
    }

    fn peek(&mut self) -> Status {
        if self.failed.is_some() || self.presenter.as_ref().is_some_and(|presenter| presenter.failed()) {
            return self.settle();
        }
        Ok(())
    }

    fn hand(&mut self, item: Item) -> Status {
        let Some(presenter) = self.presenter.clone() else { return self.run_here(item) };
        match self.gpu.take() {
            Some(mut gpu) => {
                let mut items = std::mem::replace(&mut gpu.items, std::mem::take(&mut self.spare_items));
                items.push(item);
                presenter.start(gpu, items.drain(..));
                self.spare_items = items;
                Ok(())
            }
            None => match presenter.push(item) {
                Ok(()) => Ok(()),
                Err(item) => self.run_here(item),
            },
        }
    }

    fn run_here(&mut self, item: Item) -> Status {
        if let Err(error) = self.settle() {
            if item.flips() {
                // Never issued: the frame-latency token stays.
                self.gate.ready = true;
            }
            return Err(error);
        }
        let gpu = held(&mut self.gpu);
        with_frames(self.hwnd, |frames| gpu.run_item(item, frames));
        self.absorb();
        self.deliver()
    }

    fn discard(&mut self) {
        if let Some(gpu) = self.gpu.as_deref_mut() {
            gpu.items.retain(|item| matches!(item, Item::Destroy(_)));
            gpu.draw.discard_pending();
        }
    }

    fn take_flip(&mut self) -> Result<Option<Vec<NativeRect>>, Error> {
        if self.queued.is_empty() {
            return Ok(None);
        }
        if !self.gate.poll()? {
            if self.host_waits {
                return Ok(None);
            }
            return Err(Error::SurfaceLost);
        }
        self.gate.ready = false;
        let spare = self.gpu.as_deref_mut().map(|gpu| std::mem::take(&mut gpu.flipped)).unwrap_or_default();
        Ok(Some(std::mem::replace(&mut self.queued, spare)))
    }

    fn present_frame(&mut self, damage: &[Pixels]) -> Status {
        self.deliver()?;
        self.queued.extend(damage.iter().map(|pixels| NativeRect {
            x: pixels.x,
            y: pixels.y,
            w: pixels.w as i32,
            h: pixels.h as i32,
        }));
        if self.queued.is_empty() {
            let gpu = self.gpu();
            let (owed, (w, h)) = (gpu.device.owes_full_present(), gpu.device.scene_size());
            if owed {
                self.queued.push(NativeRect { x: 0, y: 0, w: w as i32, h: h as i32 });
            }
        }
        let flip = self.take_flip()?;
        if flip.is_some() {
            self.unknown = false;
        }
        let item = Item::Present { flip };
        if self.apart() {
            self.hand(item)
        } else {
            self.run_here(item)
        }
    }

    fn flip_later(&mut self) -> Status {
        let apart = self.apart();
        if apart {
            self.peek()?;
        } else {
            self.settle()?;
        }
        if self.occluded {
            self.queued.clear();
            return Ok(());
        }
        let Some(rects) = self.take_flip()? else { return Ok(()) };
        self.unknown = false;
        // Inline restore right after Present1 is cheaper; off-thread, defer so the next pass can skip overwritten regions.
        let item = Item::Flip { rects, restore: !apart };
        if apart {
            self.hand(item)
        } else {
            self.run_here(item)
        }
    }

    fn queue_destroy(&mut self, id: render::Id) -> Status {
        self.peek()?;
        self.register_native()?;
        let op = Resource::Destroy(id);
        self.table
            .as_mut()
            .ok_or(Error::InvalidArgument("resource ID is not initialized"))?
            .commit_resource(&op)?;
        match self.gpu.as_deref_mut() {
            Some(gpu) => {
                gpu.items.push(Item::Destroy(id));
                Ok(())
            }
            None => self.hand(Item::Destroy(id)),
        }
    }

    fn scene(&mut self) -> [u32; 2] {
        let (width, height) = self.gpu().device.scene_size();
        [width, height]
    }

    fn validate(&self, check: impl FnOnce(&ResourceTable) -> Status) -> Status {
        match &self.table {
            Some(table) => check(table),
            None => check(&ResourceTable::new(0, 0, self.limits())),
        }
    }

    fn run_pass(&mut self, pass: Drawn<'_>) -> Status {
        self.settle()?;
        let gpu = held(&mut self.gpu);
        with_frames(self.hwnd, |frames| gpu.pass(pass, frames))
    }

    fn run_batch(&mut self, batch: &render::Batch, unscrolled: &mut Vec<Pixels>) -> Status {
        self.deliver()?;
        for step in &batch.steps {
            match *step {
                render::Step::Pass { target, origin, load, damage, draws } => {
                    self.register_native()?;
                    let scene = self.scene();
                    self.validate(|table| table.validate_step(batch, step, scene))?;
                    let ops = Draws::Handed(batch, &batch.ops[draws.range()]);
                    self.run_pass(Drawn { target, origin, load, damage: &batch.damage[damage.range()], draws: ops })?;
                }
                render::Step::Scroll { source, dy } => {
                    if !scroll_fits(self.scene(), source, dy) {
                        unscrolled.push(source);
                        continue;
                    }
                    self.run_here(Item::Scroll { source, dy })?;
                }
            }
        }
        Ok(())
    }

    fn register_native(&mut self) -> Status {
        let pending = with_bridge(self.hwnd, |bridge| {
            bridge
                .borrow_mut()
                .as_mut()
                .map(|bridge| std::mem::take(&mut bridge.unregistered))
                .unwrap_or_default()
        });
        for (id, size) in pending {
            let limits = self.limits();
            let table = self
                .table
                .get_or_insert_with(|| ResourceTable::new(id.window(), id.generation(), limits));
            table.commit_resource(&Resource::Create {
                id,
                size,
                format: Format::Bgra8,
                usage: Usage::Sampled,
            })?;
        }
        Ok(())
    }
}

impl Backend for D3d11Backend {
    fn limits(&self) -> Limits {
        Limits {
            texture: [16_384, 16_384],
            render_target: [16_384, 16_384],
        }
    }

    fn configure(&mut self, config: &Config) -> Result<Pacing, Error> {
        self.home();
        self.drain();
        // Only surface DeviceLost here; other deferred errors recover on the next frame.
        if self.failed == Some(Error::DeviceLost) {
            self.failed = None;
            return Err(Error::DeviceLost);
        }
        if self.acquired {
            return Err(Error::InvalidArgument(
                "cannot configure during a D3D11 frame",
            ));
        }
        if config.mode != PresentMode::Vsync {
            return Err(Error::InvalidArgument(
                "D3D11 uses synchronized presentation",
            ));
        }
        if config.size[0] == 0 || config.size[1] == 0 {
            return Err(Error::InvalidArgument("surface size must be nonzero"));
        }
        if config.size[0] > self.limits().render_target[0]
            || config.size[1] > self.limits().render_target[1]
        {
            return Err(Error::InvalidArgument("surface exceeds D3D11 limits"));
        }
        let gpu = held(&mut self.gpu);
        let previous_logical = gpu.device.logical_size();
        gpu.draw.flush(&gpu.device).map_err(draw_error)?;
        gpu.device
            .set_background(config.background)
            .map_err(|error| error.render_error())?;
        let reallocated = gpu
            .device
            .resize(config.size[0], config.size[1], config.live_resize)
            .map_err(|error| error.render_error())?;
        if reallocated || previous_logical != (config.size[0], config.size[1]) {
            self.queued.clear();
            self.unknown = true;
        }
        if !std::mem::replace(&mut self.warmed, true) && self.apart() {
            self.hand(Item::Warm)?;
        }
        Ok(Pacing::MayBlock)
    }

    fn accepts(&self, format: Format, usage: Usage) -> bool {
        usage == Usage::Sampled || matches!(format, Format::Bgra8 | Format::Rgba8)
    }

    fn resource(&mut self, op: Resource<'_>) -> Status {
        if let Resource::Destroy(id) = op {
            if self.apart() {
                return self.queue_destroy(id);
            }
        }
        self.settle()?;
        self.register_native()?;
        if let Resource::Create { format, usage, .. } = op {
            if !self.accepts(format, usage) {
                return Err(Error::InvalidArgument(
                    "D3D11 texture format cannot be rendered to",
                ));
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
        table.validate_resource(&op)?;
        let gpu = held(&mut self.gpu);
        match op {
            Resource::Create {
                id, size, usage, ..
            } => {
                let flags = if usage == Usage::RenderAndSample {
                    BindFlags::RENDER_TARGET | BindFlags::SHADER_RESOURCE
                } else {
                    BindFlags::SHADER_RESOURCE
                };
                let generation = gpu.device.generation();
                let spare = (usage == Usage::RenderAndSample).then(|| gpu.spare_targets.iter().position(|(t, _)|
                    t.width() == size[0] && t.height() == size[1] && t.generation() == generation)).flatten();
                let texture = match spare {
                    Some(index) => gpu.spare_targets.swap_remove(index).0,
                    None => gpu
                        .device
                        .create_texture(size[0], size[1], flags)
                        .map_err(|error| error.render_error())?,
                };
                table.commit_resource(&op)?;
                gpu.resources.insert(id, texture);
            }
            Resource::Write {
                id,
                region,
                stride,
                bytes,
            } => {
                if region.w == 0 || region.h == 0 {
                    return Ok(());
                }
                let format = table.get(id).unwrap().format;
                let texture = gpu
                    .resources
                    .get(&id)
                    .ok_or(Error::InvalidArgument("write to unknown resource ID"))?;
                let (x, y) = (region.x as u32, region.y as u32);
                let result = if format == Format::Bgra8 {
                    gpu.device
                        .update_region_bytes(texture, x, y, region.w, region.h, bytes, stride)
                } else {
                    let pixels = convert_pixels(format, region, stride, bytes);
                    gpu.device
                        .update_region(texture, x, y, region.w, region.h, &pixels)
                };
                result.map_err(|error| error.render_error())?;
            }
            Resource::Destroy(id) => {
                if !gpu.destroy(id)? {
                    let released = with_bridge(self.hwnd, |bridge| {
                        let mut bridge = bridge.borrow_mut();
                        let bridge = bridge.as_mut()?;
                        let shown = bridge.frames.remove(&id)?;
                        let views = std::mem::take(&mut bridge.views);
                        Some((shown, views))
                    });
                    drop(released);
                }
                table.commit_resource(&op)?;
            }
        }
        Ok(())
    }

    fn create_sampled_with_data(
        &mut self, id: render::Id, size: render::Size, format: Format, stride: usize, bytes: &[u8],
    ) -> Result<bool, Error> {
        if format != Format::Bgra8 {
            return Ok(false);
        }
        self.settle()?;
        self.register_native()?;
        let stride = u32::try_from(stride)
            .map_err(|_| Error::InvalidArgument("texture row pitch is too large"))?;
        let limits = self.limits();
        let table = self.table
            .get_or_insert_with(|| ResourceTable::new(id.window(), id.generation(), limits));
        let create = Resource::Create { id, size, format, usage: Usage::Sampled };
        table.validate_resource(&create)?;
        let gpu = held(&mut self.gpu);
        let texture = gpu.device.create_texture_from_bgra(size[0], size[1], bytes, stride)
            .map_err(|error| error.render_error())?;
        table.commit_resource(&create)?;
        gpu.resources.insert(id, texture);
        Ok(true)
    }

    fn acquire(&mut self) -> Result<Acquire, Error> {
        if self.acquired {
            return Err(Error::InvalidArgument("D3D11 frame is already acquired"));
        }
        if in_flight(self.presenter.as_deref()) && !in_move_size_loop() {
            return Ok(Acquire::Pending);
        }
        self.settle()?;
        self.acquire_frame()
    }

    fn try_scroll(&mut self, source: Pixels, dy: i32) -> Result<bool, Error> {
        if !self.acquired {
            return Err(Error::InvalidArgument("scroll requires an acquired frame"));
        }
        self.deliver()?;
        if !scroll_fits(self.scene(), source, dy) {
            return Ok(false);
        }
        let item = Item::Scroll { source, dy };
        if self.apart() {
            self.gpu().items.push(item);
        } else {
            self.run_here(item)?;
        }
        Ok(true)
    }

    fn submit(&mut self, pass: Pass<'_>) -> Status {
        if !self.acquired {
            return Err(Error::InvalidArgument("submit requires an acquired frame"));
        }
        self.deliver()?;
        self.register_native()?;
        let scene = self.scene();
        self.validate(|table| table.validate_pass(&pass, scene))?;
        // Borrowed pass slices don't outlive this call, so execute inline.
        self.run_pass(Drawn::lent(pass))
    }

    fn submit_batch(&mut self, batch: &mut render::Batch, unscrolled: &mut Vec<Pixels>) -> Status {
        if !self.acquired {
            return Err(Error::InvalidArgument("submit requires an acquired frame"));
        }
        if !self.apart() {
            return self.run_batch(batch, unscrolled);
        }
        self.deliver()?;
        self.register_native()?;
        let scene = self.scene();
        let given: &render::Batch = batch;
        for step in &given.steps {
            self.validate(|table| table.validate_step(given, step, scene))?;
        }
        let gpu = self.gpu();
        let pending = gpu.items.iter().any(|item| matches!(item, Item::Pass { .. }));
        let index = gpu.handed.take(batch, pending);
        let _ = collect(&mut gpu.items, index, &gpu.handed.batches[index], scene, unscrolled);
        Ok(())
    }

    fn present(&mut self, damage: &[Pixels]) -> Status {
        if !self.acquired {
            return Err(Error::InvalidArgument("present requires an acquired frame"));
        }
        self.acquired = false;
        let result = self.present_frame(damage);
        if result.is_err() {
            self.discard();
            self.queued.clear();
            self.unknown = true;
        }
        result
    }

    fn abort(&mut self) {
        self.discard();
        self.acquired = false;
        self.unknown = true;
    }

    fn wait_handle(&mut self) -> Option<isize> {
        self.host_waits = true;
        Some(self.gate.waitable)
    }

    fn signaled(&mut self) {
        self.gate.ready = true;
    }

    fn poll_ready(&mut self) -> Result<bool, Error> {
        self.gate.poll()
    }

    fn flip_queued(&self) -> bool {
        !self.queued.is_empty()
    }

    fn flip(&mut self) -> Status {
        if self.acquired || self.queued.is_empty() {
            return Ok(());
        }
        let result = self.flip_later();
        if result.is_err() {
            self.queued.clear();
            self.unknown = true;
        }
        result
    }

    fn idle(&mut self) -> Result<bool, Error> {
        if self.acquired || self.presenter.as_ref().is_some_and(|presenter| presenter.busy()) {
            return Ok(true);
        }
        self.settle()?;
        let gpu = held(&mut self.gpu);
        gpu.draw.trim_idle_surfaces();
        gpu.spare_targets.retain(|(_, at)| at.elapsed() < SPARE_LIFETIME);
        let churn = super::device::churn();
        let changed = churn != self.churn;
        self.churn = churn;
        if std::mem::replace(&mut self.trim_due, changed) {
            gpu.draw.flush(&gpu.device).map_err(draw_error)?;
            gpu.device.trim();
            gpu.items = Vec::new();
            gpu.handed = Handed::default();
            self.spare_items = Vec::new();
        } else if changed {
            gpu.device.flush();
        }
        gpu.device.tally().report();
        Ok(changed || self.trim_due || gpu.draw.has_idle_surfaces() || !gpu.spare_targets.is_empty())
    }
}

impl Gpu {
    // After a failure only destroys run: the frame is drawn again, and the table let their IDs go.
    fn run_item(&mut self, item: Item, frames: Option<&HashMap<render::Id, Shown>>) -> bool {
        if self.failure.is_some() && !matches!(item, Item::Destroy(_)) {
            self.unspent |= item.flips();
            return false;
        }
        if let Err(error) = self.step(item, frames) {
            self.draw.discard_pending();
            self.failure.get_or_insert(error);
        }
        self.failure.is_none()
    }

    fn step(&mut self, item: Item, frames: Option<&HashMap<render::Id, Shown>>) -> Status {
        match item {
            Item::Pass { batch, target, origin, load, damage, draws } => {
                let handed = std::mem::take(&mut self.handed);
                let read = &handed.batches[batch];
                let draws = Draws::Handed(read, &read.ops[draws.range()]);
                let result = self.pass(Drawn { target, origin, load, damage: &read.damage[damage.range()], draws }, frames);
                self.handed = handed;
                result
            }
            Item::Scroll { source, dy } => self.scroll(source, dy),
            Item::Present { flip } => {
                self.device.restore_scene(|_| false);
                let flushed = self.draw.flush(&self.device).map_err(draw_error);
                match flip {
                    Some(rects) if flushed.is_ok() => self.flip_kept(rects, false),
                    Some(_) => {
                        self.unspent = true;
                        flushed
                    }
                    None => flushed,
                }
            }
            Item::Flip { rects, restore } => self.flip_kept(rects, restore),
            Item::Destroy(id) => self.destroy(id).map(drop),
            Item::Warm => self.draw.warm(&self.device).map_err(draw_error),
        }
    }

    fn pass(&mut self, pass: Drawn<'_>, frames: Option<&HashMap<render::Id, Shown>>) -> Status {
        self.device.restore_scene(|region| overwrites_region(&pass, region, &self.opaque_targets));
        let opaque = note_opaque(&mut self.opaque_targets, &self.resources, &pass);
        let target = match pass.target {
            Target::Scene => None,
            Target::Texture(id) => Some(
                self.resources
                    .get(&id)
                    .ok_or(Error::InvalidArgument("pass target texture is unavailable"))?,
            ),
        };
        let mut run = Run {
            draw: &mut self.draw,
            device: &self.device,
            resources: &self.resources,
            frames,
            regions: &mut self.regions,
            clips: &mut self.clips,
            opaque,
        };
        run.pass(target, pass)
    }

    fn scroll(&mut self, source: Pixels, dy: i32) -> Status {
        let rect = NativeRect {
            x: source.x,
            y: source.y,
            w: source.w as i32,
            h: source.h as i32,
        };
        // What was queued before the scroll is drawn before it, and is then no longer in the front buffer.
        self.draw.flush(&self.device).map_err(draw_error)?;
        if !self.device.scroll_from_front(rect, dy).map_err(|error| error.render_error())? {
            self.draw.scroll(&self.device, rect, dy).map_err(draw_error)?;
        }
        Ok(())
    }

    fn flip_kept(&mut self, mut rects: Vec<NativeRect>, restore: bool) -> Status {
        let result = self.flip(&rects, restore);
        rects.clear();
        self.flipped = rects;
        result
    }

    fn flip(&mut self, rects: &[NativeRect], restore: bool) -> Status {
        let Some(shown) = self.device.present(rects).map_err(|error| error.render_error())? else {
            self.unspent = true;
            return Err(Error::SurfaceLost);
        };
        self.hidden |= !shown;
        if shown && restore {
            self.device.restore_scene(|_| false);
        }
        Ok(())
    }

    fn destroy(&mut self, id: render::Id) -> Result<bool, Error> {
        let flushed = self.draw.flush(&self.device).map_err(draw_error);
        if flushed.is_err() {
            // The texture goes anyway: its ID went from the table when the destroy was queued.
            self.draw.discard_pending();
        }
        self.opaque_targets.remove(&id);
        if let Some(texture) = self.resources.get(&id) {
            // Should this fail, the texture may still be bound: it stays with the device.
            self.draw.release_page(&self.device, texture.raw_srv()).map_err(draw_error)?;
        }
        let Some(texture) = self.resources.remove(&id) else { return flushed.map(|()| false) };
        keep_spare(&mut self.spare_targets, self.device.generation(), texture);
        flushed.map(|()| true)
    }
}

impl Work for Gpu {
    type Item = Item;

    fn run(&mut self, item: Item) -> bool {
        self.run_item(item, None)
    }

    fn panicked(&mut self) {
        self.draw.discard_pending();
        self.failure.get_or_insert(Error::Driver { operation: "D3D11 frame job", code: E_UNEXPECTED });
    }
}

const SPARE_LIFETIME: std::time::Duration = std::time::Duration::from_secs(1);
const SPARE_BYTES: u64 = 48 << 20;

fn keep_spare(spares: &mut Vec<(GpuTexture, std::time::Instant)>, generation: u64, texture: GpuTexture) {
    if texture.raw_rtv().is_null() || texture.generation() != generation {
        return;
    }
    let bytes = |t: &GpuTexture| t.width() as u64 * t.height() as u64 * 4;
    let mut total = bytes(&texture);
    if total > SPARE_BYTES { return; }
    // The newest stay: they are the sizes the next frame asks for.
    spares.retain(|(t, _)| { total += bytes(t); total <= SPARE_BYTES });
    spares.insert(0, (texture, std::time::Instant::now()));
}

fn note_opaque(opaque: &mut IdMap<render::Id, ()>, resources: &IdMap<render::Id, GpuTexture>, pass: &Drawn<'_>) -> bool {
    let Target::Texture(id) = pass.target else { return false };
    if let Load::Clear(color) = pass.load {
        let whole = resources.get(&id).is_some_and(|texture| pass.damage.iter().any(|d|
            d.x == 0 && d.y == 0 && d.w >= texture.width() && d.h >= texture.height()));
        if color[3] == 255 && whole {
            opaque.insert(id, ());
        } else {
            opaque.remove(&id);
        }
    }
    opaque.contains_key(&id)
}

fn overwrites_region(pass: &Drawn<'_>, region: NativeRect, opaque_layers: &IdMap<render::Id, ()>) -> bool {
    if pass.target != Target::Scene || pass.origin != [0, 0] {
        return false;
    }
    if !pass.damage.iter().any(|damage| NativeRect {
        x: damage.x,
        y: damage.y,
        w: damage.w as i32,
        h: damage.h as i32,
    }.contains_rect(region)) {
        return false;
    }
    if matches!(pass.load, Load::Clear(_)) {
        return true;
    }
    // Backdrops sample outside their clip; stop on backdrops or rounded clips.
    let mut disjoint = 0usize;
    for op in pass.draws.iter().take(32) {
        match op {
            Draw::Backdrop { .. } => return false,
            Draw::PushClip { rect, radius: 0.0 } => {
                let rect = rect.to_pixel_rect();
                if disjoint > 0
                    || rect.x >= region.x + region.w || rect.x + rect.w <= region.x
                    || rect.y >= region.y + region.h || rect.y + rect.h <= region.y
                {
                    disjoint += 1;
                } else if !rect.contains_rect(region) {
                    return false;
                }
            }
            Draw::PushClip { .. } => return false,
            Draw::PopClip => disjoint = disjoint.saturating_sub(1),
            _ if disjoint > 0 => {}
            Draw::Fill { rect, radius: 0.0, color } if color[3] == 255 => {
                return rect.to_pixel_rect().contains_rect(region);
            }
            Draw::Image { id, dst, opacity, tint, .. }
                if opacity >= 1.0 && tint.is_none_or(|tint| tint[3] == 255) && opaque_layers.contains_key(&id) =>
            {
                return dst.to_pixel_rect().contains_rect(region);
            }
            _ => return false,
        }
    }
    false
}

struct Run<'a> {
    draw: &'a mut NativeDraw,
    device: &'a Device,
    resources: &'a IdMap<render::Id, GpuTexture>,
    frames: Option<&'a HashMap<render::Id, Shown>>,
    regions: &'a mut Vec<NativeRect>,
    clips: &'a mut Vec<ClipFrame>,
    opaque: bool,
}

impl Run<'_> {
    fn pass(&mut self, target: Option<&GpuTexture>, pass: Drawn<'_>) -> Status {
        let bounds = match target {
            Some(texture) => NativeRect {
                x: pass.origin[0],
                y: pass.origin[1],
                w: texture.width() as i32,
                h: texture.height() as i32,
            },
            None => self.draw.layer_bounds().unwrap_or_else(|| {
                let (w, h) = self.device.scene_size();
                NativeRect {
                    x: 0,
                    y: 0,
                    w: w as i32,
                    h: h as i32,
                }
            }),
        };
        self.regions.clear();
        for damage in pass.damage {
            let region = NativeRect {
                x: pass.origin[0].saturating_add(damage.x),
                y: pass.origin[1].saturating_add(damage.y),
                w: damage.w.min(i32::MAX as u32) as i32,
                h: damage.h.min(i32::MAX as u32) as i32,
            }
            .intersect(bounds);
            if region.w > 0 && region.h > 0 {
                self.regions.push(region);
            }
        }
        if self.regions.is_empty() {
            return Ok(());
        }
        self.clips.clear();
        let result = self.execute(target, bounds, pass);
        if result.is_err() {
            for frame in self.clips.drain(..) {
                if let Some(group) = frame.group {
                    self.draw.cancel_group(group);
                }
            }
            self.draw.discard_pending();
        }
        result
    }

    fn execute(&mut self, target: Option<&GpuTexture>, bounds: NativeRect, pass: Drawn<'_>) -> Status {
        if let Some(texture) = target {
            self.draw
                .set_target_override(self.device, Some((texture, bounds)), self.opaque)
                .map_err(draw_error)?;
        }
        if let Load::Clear(color) = pass.load {
            for region in self.regions.iter() {
                self.draw.clear_rect(self.device, *region, color).map_err(draw_error)?;
            }
        }
        let single = self.regions.len() == 1;
        let mut want = self.regions.iter().skip(1).fold(self.regions[0], |a, b| a.union(*b));
        let mut inside = true;
        for (index, op) in pass.draws.iter().enumerate() {
            match op {
                Draw::PushClip { rect, radius } => {
                    let rect = rect.to_pixel_rect();
                    let radius = native_scalar(radius);
                    let next = want.intersect(rect);
                    let group = if next.w > 0 && next.h > 0 && rounds(rect, radius, next)
                        && reaches_corner(pass.draws.after(index + 1), rect, radius, next)
                    {
                        self.draw.set_clip(want);
                        Some(self.draw.begin_group(self.device, rect, radius).map_err(draw_error)?)
                    } else {
                        None
                    };
                    self.clips.push(ClipFrame { prior: want, inside, group });
                    want = next;
                    inside = single || self.regions.iter().any(|region| region.contains_rect(want));
                }
                Draw::PopClip => {
                    let frame = self
                        .clips
                        .pop()
                        .ok_or(Error::InvalidArgument("unbalanced clip stack"))?;
                    if let Some(group) = frame.group {
                        self.draw.end_group(self.device, group).map_err(draw_error)?;
                    }
                    want = frame.prior;
                    inside = frame.inside;
                }
                ref draw => {
                    if want.w <= 0 || want.h <= 0 {
                        continue;
                    }
                    if inside {
                        self.paint(want, draw)?;
                    } else {
                        for i in 0..self.regions.len() {
                            let clip = want.intersect(self.regions[i]);
                            if clip.w > 0 && clip.h > 0 {
                                self.paint(clip, draw)?;
                            }
                        }
                    }
                }
            }
        }
        if target.is_some() {
            self.draw.flush(self.device).map_err(draw_error)?;
            self.draw
                .set_target_override(self.device, None, false)
                .map_err(draw_error)?;
        }
        Ok(())
    }

    fn paint(&mut self, clip: NativeRect, op: &Draw<'_>) -> Status {
        let resources = self.resources;
        let frames = self.frames;
        let (draw, device) = (&mut *self.draw, self.device);
        draw.set_clip(clip);
        let result = match *op {
            Draw::Fill { rect, radius, color } => {
                let (rgb, alpha) = render_color(color);
                draw.rounded(device, rect.to_pixel_rect(), rgb, alpha, native_scalar(radius))
            }
            Draw::Stroke { rect, radius, width, color } => {
                let (rgb, alpha) = render_color(color);
                draw.stroke_alpha(device, rect.to_pixel_rect(), rgb, native_scalar(radius), native_scalar(width), alpha)
            }
            Draw::Wedge { rect, start_rad, end_rad, color } => {
                let (rgb, alpha) = render_color(color);
                draw.wedge_alpha(device, rect.to_pixel_rect(), start_rad, end_rad, rgb, alpha)
            }
            Draw::Radial { rect, area, radius, stops } => draw.radial_stops(device, rect, area, radius, stops),
            Draw::Text { glyphs, color, lcd } => {
                let mut atlas: Option<(render::Id, &GpuTexture)> = None;
                for glyph in glyphs {
                    let texture = match atlas {
                        Some((id, texture)) if id == glyph.atlas => texture,
                        _ => {
                            let texture = resources
                                .get(&glyph.atlas)
                                .ok_or(Error::InvalidArgument("text atlas is unavailable"))?;
                            atlas = Some((glyph.atlas, texture));
                            texture
                        }
                    };
                    draw.text_glyph(device, texture, glyph.src, glyph.dst, glyph.kind, color, lcd.copied(), clip)
                        .map_err(draw_error)?;
                }
                Ok(())
            }
            Draw::Image { id, src, dst, filter, opacity, tint, invert } => {
                let (texture, owned) = match resources.get(&id) {
                    Some(texture) => (texture, true),
                    None => (
                        frames
                            .and_then(|frames| frames.get(&id))
                            .map(|shown| &*shown.texture)
                            .ok_or(Error::InvalidArgument("image texture is unavailable"))?,
                        false,
                    ),
                };
                draw.image_resource(device, texture, owned, src, dst, filter, opacity, tint, invert)
            }
            Draw::Shadow { rect, radius, offset, blur, spread, inset, color } => {
                let (rgb, alpha) = render_color(color);
                draw.shadow(
                    device,
                    rect.to_pixel_rect(),
                    rgb,
                    alpha,
                    native_scalar(blur),
                    native_scalar(radius),
                    [native_scalar(offset[0]), native_scalar(offset[1])],
                    native_scalar(spread),
                    inset,
                )
            }
            Draw::Backdrop { rect, radius, blur } => {
                draw.backdrop(device, rect.to_pixel_rect(), native_scalar(blur), native_scalar(radius))
            }
            Draw::PushClip { .. } | Draw::PopClip => Ok(()),
        };
        result.map_err(draw_error)
    }
}

// Skip offscreen rounded-clip group when no draw touches a visible corner square.
fn reaches_corner(draws: Draws<'_>, rect: NativeRect, radius: i32, visible: NativeRect) -> bool {
    let r = radius.clamp(0, (rect.w / 2).min(rect.h / 2).max(0));
    let corners = [
        NativeRect { x: rect.x, y: rect.y, w: r, h: r },
        NativeRect { x: rect.x + rect.w - r, y: rect.y, w: r, h: r },
        NativeRect { x: rect.x, y: rect.y + rect.h - r, w: r, h: r },
        NativeRect { x: rect.x + rect.w - r, y: rect.y + rect.h - r, w: r, h: r },
    ]
    .map(|corner| corner.intersect(visible));
    let touches = |bounds: NativeRect| {
        corners.iter().any(|corner| {
            let hit = corner.intersect(bounds);
            hit.w > 0 && hit.h > 0
        })
    };
    let mut clips = vec![visible];
    for op in draws.iter() {
        let clip = *clips.last().unwrap();
        let bounds = match op {
            Draw::PushClip { rect, .. } => {
                clips.push(clip.intersect(rect.to_pixel_rect()));
                continue;
            }
            Draw::PopClip => {
                clips.pop();
                if clips.is_empty() {
                    return false;
                }
                continue;
            }
            Draw::Text { glyphs, .. } => {
                if glyphs.iter().any(|glyph| touches(glyph.dst.to_pixel_rect().intersect(clip))) {
                    return true;
                }
                continue;
            }
            Draw::Fill { rect, .. }
            | Draw::Stroke { rect, .. }
            | Draw::Wedge { rect, .. }
            | Draw::Radial { rect, .. }
            | Draw::Backdrop { rect, .. } => rect.to_pixel_rect(),
            Draw::Image { dst, .. } => dst.to_pixel_rect(),
            Draw::Shadow { rect, inset: true, .. } => rect.to_pixel_rect(),
            Draw::Shadow { rect, offset, blur, spread, .. } => {
                let mut shadow = rect.to_pixel_rect();
                shadow.x += native_scalar(offset[0]);
                shadow.y += native_scalar(offset[1]);
                shadow.inflate(blur_support(native_scalar(blur)) + native_scalar(spread) + 1)
            }
        };
        if touches(bounds.intersect(clip)) {
            return true;
        }
    }
    true
}

fn rounds(rect: NativeRect, radius: i32, clip: NativeRect) -> bool {
    let r = radius.clamp(0, (rect.w / 2).min(rect.h / 2).max(0));
    if r == 0 {
        return false;
    }
    let inside_x = clip.x >= rect.x + r && clip.x + clip.w <= rect.x + rect.w - r;
    let inside_y = clip.y >= rect.y + r && clip.y + clip.h <= rect.y + rect.h - r;
    !(inside_x || inside_y)
}

fn convert_pixels(format: Format, region: Pixels, stride: usize, bytes: &[u8]) -> Vec<u32> {
    let (w, h) = (region.w as usize, region.h as usize);
    let row_bytes = w * format.bytes_per_pixel();
    let mut pixels = vec![0u32; w * h];
    for y in 0..h {
        format.decode_row_bgra(&bytes[y * stride..y * stride + row_bytes], &mut pixels[y * w..(y + 1) * w]);
    }
    pixels
}

fn native_scalar(value: f32) -> i32 {
    value.round().clamp(i32::MIN as f32, i32::MAX as f32) as i32
}

fn draw_error(error: String) -> Error {
    let code = error
        .split_once("HRESULT 0x")
        .and_then(|(_, value)| value.get(..8))
        .and_then(|value| u32::from_str_radix(value, 16).ok());
    match code {
        Some(0x8007_000e) => Error::OutOfMemory,
        Some(0x887a_0005 | 0x887a_0006 | 0x887a_0007) => Error::DeviceLost,
        _ => Error::Driver {
            operation: "D3D11 draw",
            code: code.map_or(-1, |code| i64::from(code as i32)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vitreo_core::render::{Glyph, LcdParams};

    fn collected<'a>(handed: &'a Handed, item: &Item) -> (Vec<Pixels>, Vec<Draw<'a>>) {
        let Item::Pass { batch, damage, draws, .. } = *item else { panic!("a pass was collected as another item") };
        let read = &handed.batches[batch];
        (read.damage[damage.range()].to_vec(), Draws::Handed(read, &read.ops[draws.range()]).iter().collect())
    }

    #[test]
    fn the_gate_keeps_a_signal_until_a_flip_spends_it() {
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        assert_ne!(event, 0);
        let mut gate = Gate { waitable: event, ready: false };
        assert_eq!(gate.poll(), Ok(false));
        unsafe { SetEvent(event) };
        assert_eq!(gate.poll(), Ok(true));
        assert_eq!(gate.poll(), Ok(true));
        gate.ready = false;
        assert_eq!(gate.poll(), Ok(false));
        unsafe { CloseHandle(event) };
    }

    struct Steps;

    type Step = Box<dyn FnOnce() -> bool + Send>;

    impl Work for Steps {
        type Item = Step;

        fn run(&mut self, item: Step) -> bool {
            item()
        }

        fn panicked(&mut self) {}
    }

    #[test]
    fn a_frame_waits_for_the_job_in_flight_in_the_host_and_keeps_the_latency_signal() {
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        assert_ne!(event, 0);
        let mut gate = Gate { waitable: event, ready: false };
        let (woke, wakes) = std::sync::mpsc::channel::<()>();
        let woke = std::sync::Mutex::new(woke);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let _ = woke.lock().unwrap_or_else(std::sync::PoisonError::into_inner).send(());
        });
        let presenter = Presenter::<Steps>::new(wake).unwrap();
        assert!(!in_flight::<Steps>(None));
        assert!(!in_flight(Some(&presenter)));
        let (release, hold) = std::sync::mpsc::channel::<()>();
        let step: Step = Box::new(move || hold.recv_timeout(std::time::Duration::from_secs(5)).is_ok());
        presenter.start(Box::new(Steps), [step]);
        assert!(in_flight(Some(&presenter)));
        unsafe { SetEvent(event) };
        assert_eq!(unsafe { WaitForSingleObject(event, 0) }, WAIT_OBJECT_0);
        gate.ready = true;
        assert!(in_flight(Some(&presenter)));
        assert!(wakes.try_recv().is_err());
        release.send(()).unwrap();
        assert_eq!(wakes.recv_timeout(std::time::Duration::from_secs(5)), Ok(()));
        assert!(!in_flight(Some(&presenter)));
        assert!(presenter.take().is_some());
        assert_eq!(gate.poll(), Ok(true));
        assert!(wakes.recv_timeout(std::time::Duration::from_millis(50)).is_err());
        unsafe { CloseHandle(event) };
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn IsGUIThread(convert: i32) -> i32;
    }

    // Verifies GuiThreadInfo size matches user32 expectations so in_move_size_loop() won't silently fail.
    #[test]
    fn the_move_size_query_is_answered_outside_the_loop() {
        assert_ne!(unsafe { IsGUIThread(1) }, 0);
        let mut info = GuiThreadInfo {
            size: std::mem::size_of::<GuiThreadInfo>() as u32,
            flags: 0,
            windows: [0; 6],
            caret: [0; 4],
        };
        assert_ne!(unsafe { GetGUIThreadInfo(GetCurrentThreadId(), &mut info) }, 0);
        assert_eq!(info.flags & GUI_INMOVESIZE, 0);
        assert!(!in_move_size_loop());
    }

    #[test]
    fn a_collected_pass_draws_what_was_submitted() {
        // SAFETY: an ID is three integers, for which zero is a value.
        let id: render::Id = unsafe { std::mem::zeroed() };
        let rect = render::Rect { x: 1.0, y: 2.0, w: 3.0, h: 4.0 };
        let glyph = Glyph { atlas: id, src: Pixels { x: 0, y: 0, w: 2, h: 2 }, dst: rect, kind: render::GlyphKind::Coverage };
        let glyphs = [glyph, Glyph { dst: render::Rect { x: 5.0, ..rect }, ..glyph }];
        let stops = [(0.0, [0, 0, 0, 255]), (1.0, [255, 255, 255, 255])];
        let lcd = LcdParams { gamma_ratios: [1.0; 4], contrast: 0.5, gray_contrast: 1.0, level: 0.25 };
        let draws = [
            Draw::PushClip { rect, radius: 2.0 },
            Draw::Fill { rect, radius: 0.0, color: [1, 2, 3, 4] },
            Draw::Text { glyphs: &glyphs, color: [9, 9, 9, 255], lcd: Some(&lcd) },
            Draw::Radial { rect, area: rect, radius: 1.0, stops: &stops },
            Draw::Image {
                id,
                src: Pixels { x: 0, y: 0, w: 1, h: 1 },
                dst: rect,
                filter: render::Filter::Nearest,
                opacity: 0.5,
                tint: Some([1, 1, 1, 1]),
                invert: 0.0,
            },
            Draw::PopClip,
        ];
        let damage = [Pixels { x: 0, y: 0, w: 8, h: 8 }];
        let lent = Drawn::lent(Pass { target: Target::Scene, origin: [0, 0], load: Load::Keep, damage: &damage, draws: &draws });
        assert_eq!(lent.draws.iter().collect::<Vec<_>>(), draws.to_vec());
        assert_eq!(lent.draws.after(2).iter().collect::<Vec<_>>(), draws[2..].to_vec());
        let span = |start, len| render::Span { start, len };
        let ops = [
            render::Op::PushClip { rect, radius: 2.0 },
            render::Op::Fill { rect, radius: 0.0, color: [1, 2, 3, 4] },
            render::Op::Text { glyphs: span(0, 2), color: [9, 9, 9, 255], lcd: true },
            render::Op::Radial { rect, area: rect, radius: 1.0, stops: span(0, 2) },
            render::Op::Image {
                id,
                src: Pixels { x: 0, y: 0, w: 1, h: 1 },
                dst: rect,
                filter: render::Filter::Nearest,
                opacity: 0.5,
                tint: Some([1, 1, 1, 1]),
                invert: 0.0,
            },
            render::Op::PopClip,
        ];
        let pass = |damage, draws| render::Step::Pass { target: Target::Scene, origin: [0, 0], load: Load::Keep, damage, draws };
        let moved = Pixels { x: 0, y: 2, w: 8, h: 4 };
        let mut batch = render::Batch {
            steps: vec![
                pass(span(0, 1), span(0, 6)),
                render::Step::Scroll { source: moved, dy: 1 },
                render::Step::Scroll { source: moved, dy: 0 },
                pass(span(1, 0), span(2, 2)),
            ],
            ops: ops.to_vec(),
            glyphs: glyphs.to_vec(),
            stops: stops.to_vec(),
            damage: damage.to_vec(),
            lcd,
        };
        let mut handed = Handed::default();
        assert_eq!(handed.take(&mut batch, false), 0);
        assert_eq!(batch, render::Batch::default());
        let (mut items, mut unscrolled) = (Vec::new(), Vec::new());
        let counts = collect(&mut items, 0, &handed.batches[0], [8, 8], &mut unscrolled);
        assert_eq!(counts, [2, 8, 1]);
        assert_eq!(unscrolled, [moved]);
        assert_eq!(items.len(), 3);
        assert!(matches!(items[1], Item::Scroll { source, dy: 1 } if source == moved));
        assert_eq!(collected(&handed, &items[0]), (damage.to_vec(), draws.to_vec()));
        assert_eq!(collected(&handed, &items[2]), (Vec::new(), draws[2..4].to_vec()));
        let read = &handed.batches[0];
        assert_eq!(Draws::Handed(read, &read.ops).after(2).iter().collect::<Vec<_>>(), draws[2..].to_vec());
        let mut second = render::Batch { glyphs: glyphs.to_vec(), ..render::Batch::default() };
        assert_eq!(handed.take(&mut second, true), 1);
        assert_eq!(second.glyphs.capacity(), 0);
        let mut third = render::Batch::default();
        assert_eq!(handed.take(&mut third, false), 0);
        assert_eq!((handed.batches.len(), handed.spare.len()), (1, 1));
        assert!(third.glyphs.is_empty() && third.glyphs.capacity() >= glyphs.len());
        let spare = &handed.spare[0];
        assert!(spare.steps.is_empty() && spare.ops.is_empty() && spare.glyphs.is_empty());
        assert!(spare.ops.capacity() >= ops.len() && spare.steps.capacity() >= 4);
    }
}
