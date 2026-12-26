use std::cell::Cell;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use super::{Badge, ColorScheme, DialogMode, FileDialog, HostCommon, Plugins};
use crate::window::{enter, State};
use crate::Window;

pub type HCURSOR = isize;

#[derive(Clone, Copy, Default)]
pub struct NativeWindow(pub usize);

unsafe impl Send for NativeWindow {}
unsafe impl Sync for NativeWindow {}

#[derive(Default)]
pub(crate) struct WindowState {
    pub(super) common: HostCommon,
    pub(crate) width: Cell<i32>,
    pub(crate) height: Cell<i32>,
}

thread_local! {
    static NOW_US: Cell<fn() -> u64> = Cell::new(|| 0);
    static ON_FRAME: Cell<Option<fn()>> = const { Cell::new(None) };
    static ON_AFTER: Cell<Option<fn(u32, Box<dyn FnOnce()>)>> = const { Cell::new(None) };
    static ON_EVERY: Cell<Option<fn(u32, Box<dyn Fn()>) -> usize>> = const { Cell::new(None) };
    static ON_STOP: Cell<Option<fn(usize)>> = const { Cell::new(None) };
    static SCHEME: Cell<ColorScheme> = const { Cell::new(ColorScheme::Light) };
}

/// Registers browser clock, frame, and timer hooks from `vitreo-web`.
pub fn set_web_hooks(
    now_us: fn() -> u64,
    on_frame: fn(),
    on_after: fn(u32, Box<dyn FnOnce()>),
    on_every: fn(u32, Box<dyn Fn()>) -> usize,
    on_stop: fn(usize),
) {
    NOW_US.set(now_us);
    ON_FRAME.set(Some(on_frame));
    ON_AFTER.set(Some(on_after));
    ON_EVERY.set(Some(on_every));
    ON_STOP.set(Some(on_stop));
}

/// What the browser answers to `prefers-color-scheme`, now and whenever it changes.
pub fn set_web_color_scheme(scheme: ColorScheme) {
    SCHEME.set(scheme);
    super::scheme_changed();
}

pub(crate) fn now_micros() -> u64 {
    NOW_US.get()()
}

/// Creates a scoped window `State` for a web root without starting a native event loop.
pub struct WebWindow {
    state: Rc<State>,
}

impl WebWindow {
    pub fn new(w: i32, h: i32) -> Self {
        let state = Rc::new(State::default());
        state.host.width.set(w);
        state.host.height.set(h);
        Self { state }
    }

    pub fn set_size(&self, w: i32, h: i32) {
        self.state.host.width.set(w);
        self.state.host.height.set(h);
    }

    pub fn with<R>(&self, f: impl FnOnce() -> R) -> R {
        enter(&self.state, f)
    }

    pub fn mount(&self, root: crate::Element) {
        self.with(|| {
            super::TREE.with(|t| *t.borrow_mut() = Some(root));
            crate::engine::mount();
        });
    }

    pub fn tick(&self, step_ms: f64) -> bool {
        self.with(|| {
            let now = crate::clock::Instant::now();
            let step = Duration::from_secs_f64((step_ms / 1000.0).max(0.001));
            crate::motion::tick(now, step);
            crate::look::tick(step);
            crate::engine::update_frame();
            crate::engine::animating()
        })
    }
}

pub fn after(ms: u32, f: impl FnOnce() + 'static) {
    if let Some(hook) = ON_AFTER.get() {
        hook(ms.max(1), Box::new(f));
    }
}

pub fn every(ms: u32, f: impl Fn() + 'static) -> usize {
    ON_EVERY.get().map_or(0, |hook| hook(ms.max(1), Box::new(f)))
}

pub fn stop(id: usize) {
    if let Some(hook) = ON_STOP.get() {
        hook(id);
    }
}

pub fn wake() {
    request_frame();
}

pub(crate) fn request_frame() {
    if let Some(hook) = ON_FRAME.get() {
        hook();
    }
}

pub(crate) fn wake_window(_win: NativeWindow) {
    request_frame();
}

const WIDTH: crate::window::Scoped<Cell<i32>> = crate::window::Scoped::new(|w| &w.host.width);
const HEIGHT: crate::window::Scoped<Cell<i32>> = crate::window::Scoped::new(|w| &w.host.height);

pub fn size() -> (i32, i32) {
    (WIDTH.with(|c| c.get()), HEIGHT.with(|c| c.get()))
}

pub fn screen_px(len: i32) -> i32 {
    len
}

pub fn set_text_scale(_scale: f32) {}
pub fn set_title(_s: &str) {}
pub fn set_dark_titlebar(_dark: bool) {}
pub(crate) fn follow_titlebar() {}
pub fn minimize() {}
pub fn toggle_maximize() {}
pub fn is_maximized() -> bool { false }
pub fn begin_drag_move() {}
pub fn quit() {}
pub fn handle() -> isize { 1 }
pub fn window_focused() -> bool { true }
pub(crate) fn color_scheme() -> ColorScheme { SCHEME.get() }
pub fn request_attention() {}
pub fn bring_to_front() {}
pub fn allow_foreground(_process: u32) {}
pub fn set_badge(_badge: Option<Badge<'_>>) {}
pub fn beep(_freq: u32, _dur: u32) {}
pub fn open_url(_url: &str) {}
pub fn announce(_text: &str, _polite: bool) {}
pub fn cursor() -> HCURSOR { 0 }

pub fn ctrl_down() -> bool { super::CTRL_DOWN.with(|c| c.get()) }
pub fn shift_down() -> bool { super::SHIFT_DOWN.with(|c| c.get()) }
pub fn alt_down() -> bool { super::ALT_DOWN.with(|c| c.get()) }
pub fn super_down() -> bool { super::SUPER_DOWN.with(|c| c.get()) }
pub fn key_repeat() -> bool { super::KEY_REPEAT.with(|c| c.get()) }
pub fn key_char(_vk: u32, _shift: bool) -> Option<char> { None }

pub fn clipboard_text() -> Option<String> { None }
pub fn set_clipboard_text(_s: &str) {}
pub fn set_clipboard(_text: &str, _html: Option<&str>) {}
pub fn clipboard_html() -> Option<String> { None }
pub fn clipboard_image() -> Option<super::ClipboardImage> { None }
pub fn set_clipboard_image(_w: u32, _h: u32, _rgba: &[u8]) {}
pub fn clipboard_files() -> Vec<PathBuf> { Vec::new() }

pub fn local_parts(_ms: i64) -> (i32, i32, i32, i32, i32, i32) { (2026, 1, 1, 0, 0, 0) }
pub fn month_day(_ms: i64) -> String { String::new() }
pub fn short_date(_ms: i64) -> String { String::new() }
pub fn hour12() -> bool { false }
pub fn locale_lang() -> String { String::from("en") }

pub(crate) fn close() {}
pub(crate) fn close_window(_handle: isize) {}
pub(crate) fn fit_window(_handle: isize, _aspect: f32) {}
pub(crate) fn double_click_time() -> Duration { Duration::from_millis(400) }
pub(crate) fn wheel_pixels(delta: i32, _view: i32) -> f64 { delta as f64 * (100.0 / 120.0) }
pub(crate) fn to_layout(r: crate::Rect) -> crate::Rect { r }
pub(crate) fn tell_focus() {}
pub(crate) fn apply_cursor() {}
pub(crate) fn set_timer(ms: u32, f: impl FnOnce() + 'static) -> usize {
    after(ms, f);
    0
}
pub(crate) fn file_dialog(_dialog: &FileDialog, _mode: DialogMode) -> Vec<PathBuf> {
    Vec::new()
}
pub(crate) fn frame_clock(_win: NativeWindow) -> (crate::clock::Instant, Duration) {
    let step = Duration::from_nanos(16_666_667);
    (crate::clock::Instant::now() + step, step)
}
pub(crate) fn run_windows(
    _window: Window,
    _plugins: Plugins,
    _build: super::Build,
) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "use vitreo_web::mount on wasm32",
    ))
}
