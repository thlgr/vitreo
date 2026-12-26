use super::NativeWindow;
use crate::damage::Damage;
use crate::render::{
    self, record, Backend, Config, Contents, Error, Factory, Frame, Init, Pacing, PresentMode,
};
use crate::Rect;
use std::cell::{Cell, RefCell};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use crate::clock::Instant;

use crate::window::Scoped;

pub(crate) struct WindowState {
    device: RefCell<Option<WindowBackend>>,
    damage: RefCell<Damage>,
    paint_error: RefCell<Option<Error>>,
    retained_layers: Cell<bool>,
    active: Cell<bool>,
}

impl Default for WindowState {
    fn default() -> Self {
        Self {
            device: RefCell::new(None),
            damage: RefCell::new(Damage::new()),
            paint_error: RefCell::new(None),
            retained_layers: Cell::new(true),
            active: Cell::new(false),
        }
    }
}

const DEVICE: Scoped<RefCell<Option<WindowBackend>>> = Scoped::new(|window| &window.external.device);
const DAMAGE: Scoped<RefCell<Damage>> = Scoped::new(|window| &window.external.damage);
const PAINT_ERROR: Scoped<RefCell<Option<Error>>> = Scoped::new(|window| &window.external.paint_error);
const RETAINED_LAYERS: Scoped<Cell<bool>> = Scoped::new(|window| &window.external.retained_layers);
const ACTIVE: Scoped<Cell<bool>> = Scoped::new(|window| &window.external.active);

struct Wake {
    window: Mutex<Option<NativeWindow>>,
    ready: AtomicBool,
}

struct Device {
    backend: Box<dyn Backend>,
    wake: Arc<Wake>,
    pacing: Pacing,
    #[cfg(target_os = "windows")]
    handle: Option<isize>,
}

impl Drop for Device {
    fn drop(&mut self) {
        *self.wake.window.lock().unwrap() = None;
    }
}

struct WindowBackend {
    window: NativeWindow,
    size: render::Size,
    factory: Factory<NativeWindow>,
    background: u32,
    live_resize: bool,
    device: Option<Device>,
    repaint: bool,
    retrying_oom: bool,
    pending: bool,
    next_present: Option<Instant>,
    timer_armed: bool,
    idle_armed: bool,
    present_damage: Vec<render::Pixels>,
}

fn create(window: NativeWindow, size: render::Size, factory: Factory<NativeWindow>, background: u32) -> Result<Device, Error> {
    let wake = Arc::new(Wake {
        window: Mutex::new(Some(window)),
        ready: AtomicBool::new(false),
    });
    let signal = wake.clone();
    let callback = Arc::new(move || {
        let target = signal.window.lock().unwrap();
        if let Some(win) = *target {
            signal.ready.store(true, Ordering::Release);
            super::wake_window(win);
        }
    });
    let backend = factory(Init {
        window,
        size,
        wake: callback,
    });
    #[allow(unused_mut)]
    let mut backend = match backend {
        Ok(backend) => backend,
        Err(error) => {
            *wake.window.lock().unwrap() = None;
            return Err(error);
        }
    };
    #[cfg(target_os = "windows")]
    let handle = backend.wait_handle();
    let mut device = Device {
        backend,
        wake,
        pacing: Pacing::MayBlock,
        #[cfg(target_os = "windows")]
        handle,
    };
    device.configure(size, background, false)?;
    Ok(device)
}

impl Device {
    fn configure(&mut self, size: render::Size, background: u32, live_resize: bool) -> render::Status {
        self.pacing = self.backend.configure(&Config {
            size,
            mode: PresentMode::Vsync,
            background,
            live_resize,
        })?;
        Ok(())
    }
}

pub(super) fn start(window: NativeWindow, w: i32, h: i32, factory: Factory<NativeWindow>, text: Option<crate::text::Factory>, background: u32) -> io::Result<()> {
    let size = [w as u32, h as u32];
    let device = create(window, size, factory, background).map_err(io::Error::other)?;
    record::start(device.backend.as_ref(), size, text)?;
    DEVICE.set(Some(WindowBackend {
        window,
        size,
        factory,
        background,
        live_resize: false,
        device: Some(device),
        repaint: false,
        retrying_oom: false,
        pending: false,
        next_present: None,
        timer_armed: false,
        idle_armed: false,
        present_damage: Vec::new(),
    }));
    ACTIVE.set(true);
    Ok(())
}

pub(super) fn stop() {
    if ACTIVE.replace(false) {
        record::stop();
        PAINT_ERROR.set(None);
        RETAINED_LAYERS.set(true);
        DEVICE.set(None);
        DAMAGE.with(|d| d.borrow_mut().rects.clear());
    }
}

pub(crate) fn active() -> bool {
    ACTIVE.get()
}

/// Whether a call into the backend is on the stack. A backend that waits inside one may let
/// messages sent to this thread through: what they reach must stay off the device and the
/// recorder, which that call holds.
#[cfg(target_os = "windows")]
pub(super) fn busy() -> bool {
    DEVICE.with(|device| device.try_borrow_mut().is_err())
}

pub(crate) fn retained_layers() -> bool {
    active() && RETAINED_LAYERS.get()
}

pub(super) fn resize(w: i32, h: i32, background: u32, live_resize: bool) -> io::Result<()> {
    DEVICE
        .with(|device| {
            let mut device = device.borrow_mut();
            let state = device.as_mut().unwrap();
            let size = [w as u32, h as u32];
            state.background = background;
            state.live_resize = live_resize;
            match state.device.as_mut().unwrap().configure(size, background, live_resize) {
                Err(Error::DeviceLost) => state.recreate(size)?,
                Err(error) => return Err(error),
                Ok(()) => {}
            }
            state.size = size;
            state.pending = false;
            record::resize(size);
            DAMAGE.with(|d| d.borrow_mut().rects.clear());
            Ok(())
        })
        .map_err(io::Error::other)
}

#[cfg(target_os = "windows")]
fn with_device<R>(f: impl FnOnce(&mut bool, &mut Device) -> R) -> Option<R> {
    DEVICE.with(|device| {
        let mut device = device.try_borrow_mut().ok()?;
        let state = device.as_mut()?;
        let backend = state.device.as_mut()?;
        Some(f(&mut state.pending, backend))
    })
}

/// The backend's frame handle, for the host's wait while a frame is pending.
#[cfg(target_os = "windows")]
pub(super) fn wait_handle() -> Option<isize> {
    DEVICE.with(|device| device.borrow().as_ref()?.device.as_ref()?.handle)
}

/// The host's wait consumed the frame handle.
#[cfg(target_os = "windows")]
pub(super) fn signaled() {
    with_device(|pending, device| {
        crate::stats::pace::mark(crate::stats::pace::SIGNALED, 0);
        device.backend.signaled();
        *pending = false;
    });
}

/// True when a queued flip has not been presented yet.
#[cfg(target_os = "windows")]
pub(super) fn flip_queued() -> bool {
    DEVICE.with(|device| device.borrow().as_ref()
        .and_then(|state| state.device.as_ref())
        .is_some_and(|device| device.backend.flip_queued()))
}

/// Polls the backend's frame gate (the backend keeps a consumed signal as "ready"), so
/// a synchronous resize frame can present on this VBlank instead of the next timer.
#[cfg(target_os = "windows")]
pub(super) fn present_ready() -> bool {
    with_device(|pending, device| {
        if matches!(device.backend.poll_ready(), Ok(true)) {
            *pending = false;
            true
        } else {
            false
        }
    }).unwrap_or(false)
}

pub(crate) fn paint_error(error: Error) {
    PAINT_ERROR.with(|stored| {
        stored.borrow_mut().get_or_insert(error);
    });
}

pub(super) fn expose(rect: Rect) {
    add_damage(&[super::to_layout(rect)]);
}

pub(super) fn queue(rects: &[Rect]) {
    record::seal(rects);
    add_damage(rects);
}

fn add_damage(rects: &[Rect]) {
    let (w, h) = super::size();
    let viewport = Rect { x: 0, y: 0, w, h };
    let wake = DAMAGE.with(|damage| {
        let mut damage = damage.borrow_mut();
        let empty = damage.rects.is_empty();
        for rect in rects {
            let rect = rect.intersect(viewport);
            if rect.w > 0 && rect.h > 0 {
                damage.add(rect);
            }
        }
        empty && !damage.rects.is_empty()
    });
    if wake {
        super::request_frame();
    }
}

pub(super) fn finish() -> io::Result<bool> {
    DEVICE
        .with(|device| {
            let mut device = device.borrow_mut();
            let state = device.as_mut().unwrap();
            if !state.repaint
                && DAMAGE.with(|d| d.borrow().rects.is_empty())
                && PAINT_ERROR.with(|error| error.borrow().is_none())
                && !state.device.as_ref().is_some_and(|device| device.backend.flip_queued())
            {
                return Ok(false);
            }
            let mut surface_recovered = false;
            let mut device_recreated = false;
            loop {
                match state.frame() {
                    Err(Error::OutOfMemory) if !state.retrying_oom => {
                        let device = state.device.as_mut().unwrap();
                        record::release_caches(device.backend.as_mut())?;
                        state.retrying_oom = true;
                        RETAINED_LAYERS.set(false);
                    }
                    Err(Error::SurfaceLost) if !surface_recovered => {
                        surface_recovered = true;
                        match state.device.as_mut().unwrap().configure(state.size, state.background, state.live_resize) {
                            Err(Error::DeviceLost) if !device_recreated => {
                                state.recreate(state.size)?;
                                device_recreated = true;
                            }
                            result => result?,
                        }
                    }
                    Err(Error::DeviceLost) if !device_recreated => {
                        state.recreate(state.size)?;
                        device_recreated = true;
                    }
                    result => return result,
                }
                state.repaint = true;
                state.pending = false;
                state.next_present = None;
            }
        })
        .map_err(io::Error::other)
}

impl WindowBackend {
    fn recreate(&mut self, size: render::Size) -> render::Status {
        self.device.take();
        let replacement = create(self.window, size, self.factory, self.background)?;
        record::rebind(replacement.backend.as_ref(), size)?;
        self.device = Some(replacement);
        Ok(())
    }

    fn frame(&mut self) -> Result<bool, Error> {
        if let Some(error) = PAINT_ERROR.take() {
            return Err(error);
        }
        let device = self.device.as_mut().unwrap();
        if let Some(deadline) = self.next_present {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if !remaining.is_zero() {
                if !self.timer_armed {
                    self.timer_armed = true;
                    super::after(remaining.as_millis() as u32 + 1, super::request_frame);
                }
                return Ok(true);
            }
        }
        self.timer_armed = false;
        let signaled = device.wake.ready.swap(false, Ordering::AcqRel);
        if device.backend.flip_queued() {
            device.backend.flip()?;
            let still_queued = device.backend.flip_queued();
            crate::stats::pace::mark(crate::stats::pace::FLIP, i64::from(still_queued));
            if !self.repaint && DAMAGE.with(|d| d.borrow().rects.is_empty()) {
                return Ok(still_queued);
            }
        }
        if self.pending && !signaled {
            crate::stats::pace::mark(crate::stats::pace::PENDING, 0);
            return Ok(true);
        }
        let Some((contents, mut frame)) = Frame::acquire(device.backend.as_mut())? else {
            crate::stats::pace::mark(crate::stats::pace::PENDING, 1);
            self.pending = true;
            return Ok(true);
        };
        self.pending = false;
        if record::take_overflow() || self.repaint || (contents == Contents::Unknown
            && !record::with(|r| r.initializes_scene()).unwrap_or(false)) {
            record::discard();
            DAMAGE.with(|d| d.borrow_mut().rects.clear());
            crate::engine::repaint_all();
        }
        crate::engine::flush_deferred_damage();
        if let Some(error) = PAINT_ERROR.take() {
            return Err(error);
        }
        let submit = crate::stats::work::time(crate::stats::work::T_SUBMIT);
        let unscrolled = crate::memtag("submit", || record::submit(&mut frame))?;
        if !unscrolled.is_empty() {
            crate::engine::repaint_rects(&unscrolled);
            crate::engine::flush_deferred_damage();
            crate::memtag("submit", || record::submit(&mut frame))?;
        }
        drop(submit);
        self.present_damage.clear();
        DAMAGE.with(|d| {
            self.present_damage.extend(d.borrow().rects.iter().map(|r| {
                let r = record::on_screen(*r).intersect(Rect { x: 0, y: 0, w: self.size[0] as i32, h: self.size[1] as i32 });
                render::Pixels { x: r.x, y: r.y, w: r.w as u32, h: r.h as u32 }
            }));
        });
        {
            let _timed = crate::stats::work::time(crate::stats::work::T_PRESENT);
            crate::memtag("present", || frame.present(&self.present_damage))?;
        }
        crate::stats::count(crate::stats::PRESENTS);
        crate::stats::pace::mark(crate::stats::pace::PRESENT, i64::from(device.backend.flip_queued()));
        if crate::stats::enabled() {
            let px = self.present_damage.iter().map(|r| r.w as u64 * r.h as u64).sum();
            crate::stats::add(crate::stats::DAMAGE_PX, px);
        }
        record::presented(device.backend.as_mut())?;
        DAMAGE.with(|d| d.borrow_mut().rects.clear());
        self.repaint = false;
        self.retrying_oom = false;
        RETAINED_LAYERS.set(true);
        self.next_present =
            (device.pacing == Pacing::HostTimed).then(|| super::frame_clock(self.window).0);
        if !std::mem::replace(&mut self.idle_armed, true) {
            super::after(IDLE_MS, idle);
        }
        Ok(device.backend.flip_queued())
    }
}

// Matches the D3D11 renderer's settle step: work retires before transient memory is trimmed.
const IDLE_MS: u32 = 125;

fn idle() {
    let again = DEVICE.with(|device| {
        let Ok(mut device) = device.try_borrow_mut() else { return Ok(true) };
        let Some(state) = device.as_mut() else { return Ok(false) };
        let Some(backend) = state.device.as_mut() else { return Ok(false) };
        let again = backend.backend.idle();
        state.idle_armed = again != Ok(false);
        again
    });
    match again {
        Ok(true) => super::after(IDLE_MS, idle),
        Ok(false) => {}
        Err(error) => {
            paint_error(error);
            super::request_frame();
        }
    }
}
