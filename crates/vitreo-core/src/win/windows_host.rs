use std::cell::{Cell, RefCell};
use std::mem::{size_of, zeroed};
use std::os::raw::c_void;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use super::{
    external, ColorScheme, ALT_DOWN, CLOSING, CTRL_DOWN, DEBUG, HAND, IBEAM, KEY_REPEAT, LOOP_BUSY,
    PENDING_SIZE, RESIZE_CURSOR, SHIFT_DOWN, SUPER_DOWN, TREE,
};
use crate::com::{from_wide, method as vcall, wide, ComPtr, Guid as GUID};
use crate::element::Rect;
use crate::idhash::IdMap;
use crate::window::Scoped;

#[derive(Default)]
pub(crate) struct WindowState {
    pub(super) common: super::HostCommon,
    win: RefCell<Option<Win>>,
    hwnd: Cell<HWND>,
    options: RefCell<Option<crate::Window>>,
    leave_armed: Cell<bool>,
    cursor_override: Cell<Option<HCURSOR>>,
    timers: RefCell<IdMap<usize, Box<dyn FnOnce()>>>,
    repeaters: RefCell<IdMap<usize, std::rc::Rc<dyn Fn()>>>,
    resizing: Cell<bool>,
    resize_retry_armed: Cell<bool>,
    held_move: Cell<Option<(i32, i32)>>,
    next_move: Cell<Option<Instant>>,
    oversized: Cell<bool>,
    resize_error: Cell<Option<std::io::Error>>,
    minimized: Cell<bool>,
    own_titlebar: Cell<bool>,
}

const WIN: Scoped<RefCell<Option<Win>>> = Scoped::new(|window| &window.host.win);
const OWN_TITLEBAR: Scoped<Cell<bool>> = Scoped::new(|window| &window.host.own_titlebar);
const LEAVE_ARMED: Scoped<Cell<bool>> = Scoped::new(|window| &window.host.leave_armed);
const CURSOR_OVERRIDE: Scoped<Cell<Option<HCURSOR>>> = Scoped::new(|window| &window.host.cursor_override);
const TIMERS: Scoped<RefCell<IdMap<usize, Box<dyn FnOnce()>>>> = Scoped::new(|window| &window.host.timers);
const REPEATERS: Scoped<RefCell<IdMap<usize, std::rc::Rc<dyn Fn()>>>> = Scoped::new(|window| &window.host.repeaters);
const RESIZING: Scoped<Cell<bool>> = Scoped::new(|window| &window.host.resizing);
const RESIZE_RETRY_ARMED: Scoped<Cell<bool>> = Scoped::new(|window| &window.host.resize_retry_armed);
const HELD_MOVE: Scoped<Cell<Option<(i32, i32)>>> = Scoped::new(|window| &window.host.held_move);
const NEXT_MOVE: Scoped<Cell<Option<Instant>>> = Scoped::new(|window| &window.host.next_move);
const OVERSIZED: Scoped<Cell<bool>> = Scoped::new(|window| &window.host.oversized);
const RESIZE_ERROR: Scoped<Cell<Option<std::io::Error>>> = Scoped::new(|window| &window.host.resize_error);
const MINIMIZED: Scoped<Cell<bool>> = Scoped::new(|window| &window.host.minimized);

#[path = "win32.rs"]
mod win32;
#[path = "windows.rs"]
mod windows;
#[path = "shell.rs"]
mod shell;
#[path = "uia.rs"]
mod uia;
use win32::*;
pub use win32::HCURSOR;
pub(crate) use uia::{tell_focus, WindowState as AccessState};
pub use shell::{announce, set_badge};

/// Scales window rendering by `scale` while keeping layout coordinates unchanged.
pub fn set_text_scale(scale: f32) {
    crate::text::set_scale(scale);
}

/// `len` px of the layout in px of the screen: the size to make a picture that stays sharp.
pub fn screen_px(len: i32) -> i32 {
    ((len as f32 * crate::engine::scale()).round() as i32).max(len.min(1))
}

pub(crate) fn to_layout(r: Rect) -> Rect {
    let scale = crate::engine::scale();
    if scale == 1.0 {
        return r;
    }
    let from = |v: i32| (v as f32 / scale).floor() as i32;
    let to = |v: i32| (v as f32 / scale).ceil() as i32;
    let (x, y) = (from(r.x), from(r.y));
    Rect { x, y, w: to(r.x + r.w) - x, h: to(r.y + r.h) - y }
}

fn layout_point(x: i32, y: i32) -> (i32, i32) {
    let scale = crate::engine::scale();
    ((x as f32 / scale).floor() as i32, (y as f32 / scale).floor() as i32)
}
pub(crate) use windows::{close, close_window, fit_window, run as run_windows};

/// A client window that stays alive until its drawing backend is dropped.
#[derive(Clone, Copy)]
pub struct NativeWindow(HWND);

impl NativeWindow {
    /// Returns the HWND for use by the backend's native surface constructor.
    pub fn hwnd(&self) -> HWND { self.0 }
}

struct Win {
    debug_title: String,
    hwnd: HWND,
    w: i32,
    h: i32,
}

thread_local! {
    static COM_UNINIT: Cell<bool> = Cell::new(false);
    static WHEEL_LINES: Cell<Option<u32>> = const { Cell::new(None) };
    static CURSORS: RefCell<Vec<(HCURSOR, HCURSOR)>> = const { RefCell::new(Vec::new()) };
}

fn com_start() {
    let hr = unsafe { CoInitializeEx(std::ptr::null_mut(), 2) };
    COM_UNINIT.with(|uninit| uninit.set(hr >= 0));
}

fn com_stop() {
    if COM_UNINIT.with(|uninit| uninit.replace(false)) {
        unsafe { CoUninitialize() };
    }
}

pub(super) fn wake_window(window: NativeWindow) {
    unsafe {
        PostMessageW(window.0, WM_FRAME, 0, 0);
    }
}

pub(super) fn frame_clock(window: NativeWindow) -> (Instant, Duration) {
    static QPC_FREQ: OnceLock<i64> = OnceLock::new();
    let frequency = *QPC_FREQ.get_or_init(|| {
        let mut f = 0;
        if unsafe { QueryPerformanceFrequency(&mut f) } != 0 { f } else { 0 }
    });
    let hwnd = window.0;
    unsafe {
        let mut timing: DwmTiming = zeroed();
        timing.cbSize = size_of::<DwmTiming>() as u32;
        let mut counter = 0;
        if frequency > 0 && DwmGetCompositionTimingInfo(0, &mut timing) == 0 && timing.qpcRefreshPeriod > 0 {
            let now = Instant::now();
            QueryPerformanceCounter(&mut counter);
            let period = timing.qpcRefreshPeriod;
            let phase = (counter as i128 - timing.qpcVBlank as i128).rem_euclid(period as i128) as u64;
            let wait = (period - phase) % period;
            return (now + Duration::from_secs_f64(wait as f64 / frequency as f64),
                Duration::from_secs_f64(period as f64 / frequency as f64));
        }
        let dc = GetDC(hwnd);
        let hz = GetDeviceCaps(dc, 116);
        ReleaseDC(hwnd, dc);
        (Instant::now(), Duration::from_secs_f64(1.0 / if hz > 1 { hz as f64 } else { 60.0 }))
    }
}

unsafe fn create_surface(
    hwnd: HWND, w: i32, h: i32,
    factory: Option<crate::render::Factory<NativeWindow>>,
    text: Option<crate::text::Factory>,
) -> std::io::Result<Win> {
    let factory = factory.ok_or_else(|| {
        std::io::Error::other(
            "no renderer: pass Plugins::renderer, for example vitreo_d3d11::backend",
        )
    })?;
    external::start(NativeWindow(hwnd), w, h, factory, text, crate::engine::host_root_bg())?;
    Ok(Win {
        debug_title: String::new(),
        hwnd,
        w,
        h,
    })
}

fn finish_frame(hwnd: HWND, retrying: &mut bool, live_resize: bool) -> std::io::Result<()> {
    if MINIMIZED.get() || handle() == 0 {
        *retrying = false;
        return Ok(());
    }
    let pending = PENDING_SIZE.take().filter(|&dimensions| dimensions != native_size());
    // A live resize pads the surface to size buckets; the first regular frame trims it.
    let trim = !live_resize && OVERSIZED.take();
    if let Some((w, h)) = pending.or(trim.then(native_size)) {
        resize_surface(w, h, live_resize)?;
        OVERSIZED.set(live_resize);
        crate::engine::resize_surface();
    }
    crate::widget::sync(hwnd);
    *retrying = external::finish()?;
    Ok(())
}

fn resize_surface(w: i32, h: i32, live_resize: bool) -> std::io::Result<()> {
    external::resize(w, h, crate::engine::host_root_bg(), live_resize)?;
    WIN.with(|state| {
        let mut state = state.borrow_mut();
        let win = state.as_mut().unwrap();
        win.w = w;
        win.h = h;
    });
    Ok(())
}

fn arm_resize_retry(hwnd: HWND) {
    if RESIZE_RETRY_ARMED.replace(true) {
        return;
    }
    after(8, move || {
        if RESIZE_RETRY_ARMED.replace(false) && RESIZING.get() {
            resize_tick(hwnd);
        }
    });
}

// Win32's modal sizing loop pauses the main loop; defer resize while a flip waits on VBlank
// so ResizeBuffers won't discard an unpresented frame.
fn resize_tick(hwnd: HWND) {
    if !RESIZING.get() || MINIMIZED.get() || handle() == 0 {
        return;
    }
    // Reached from a size message handled while the backend waits inside a call.
    if external::busy() {
        arm_resize_retry(hwnd);
        return;
    }
    if external::flip_queued() {
        if external::present_ready() {
            if let Err(error) = external::finish() {
                RESIZE_ERROR.set(Some(error));
                return;
            }
        }
        arm_resize_retry(hwnd);
        return;
    }
    if PENDING_SIZE.get().is_none() {
        return;
    }
    if !external::present_ready() {
        arm_resize_retry(hwnd);
        return;
    }
    crate::engine::update_frame();
    let mut retrying = false;
    if let Err(error) = finish_frame(hwnd, &mut retrying, true) {
        RESIZE_ERROR.set(Some(error));
        return;
    }
    if retrying || PENDING_SIZE.get().is_some() {
        arm_resize_retry(hwnd);
    }
}

// Coalesce high-rate drag moves to once per frame; `takes_turn` flushes before subsequent input.
fn hold_move(hwnd: HWND, x: i32, y: i32) {
    NEXT_MOVE.set(None);
    if HELD_MOVE.replace(Some((x, y))).is_none() {
        unsafe { PostMessageW(hwnd, WM_FRAME, 0, 0); }
    }
}

pub(super) fn apply_held_move() {
    if let Some((x, y)) = HELD_MOVE.take() {
        crate::engine::move_mouse(x, y);
    }
}

// Rate-limit hover moves to at most once per display refresh.
fn pointer_at(hwnd: HWND, x: i32, y: i32) {
    let now = Instant::now();
    if NEXT_MOVE.get().is_some_and(|at| now < at) {
        HELD_MOVE.set(Some((x, y)));
        return;
    }
    HELD_MOVE.set(None);
    NEXT_MOVE.set(Some(now + frame_clock(NativeWindow(hwnd)).1));
    crate::engine::move_mouse(x, y);
}

pub(super) fn move_wait() -> Option<Duration> {
    HELD_MOVE.get()?;
    Some(NEXT_MOVE.get().map_or(Duration::ZERO, |at| at.saturating_duration_since(Instant::now())))
}

// Key, button, wheel, or capture-lost messages must flush any coalesced mouse move first.
fn takes_turn(msg: u32) -> bool {
    matches!(msg, 0x0100..=0x0109 | 0x0201..=0x020E | 0x0215)
}

/// Wakes all open windows from a background thread and schedules an update pass.
pub fn wake() {
    windows::wake();
}

pub(crate) fn request_frame() {
    // Main loop renders after dispatching; only the modal size-move loop needs WM_FRAME.
    if LOOP_BUSY.get() || (windows::dispatching() && !RESIZING.get()) {
        return;
    }
    let hwnd = handle();
    if hwnd != 0 {
        unsafe { PostMessageW(hwnd, WM_FRAME, 0, 0); }
    }
}

#[inline]
fn lparam_xy(lp: isize) -> (i32, i32) {
    (lp as i16 as i32, (lp >> 16) as i16 as i32)
}

unsafe fn place_ime(hwnd: HWND) {
    const CFS_FORCE_POSITION: u32 = 0x20;
    const CFS_EXCLUDE: u32 = 0x80;
    let Some(r) = crate::engine::ime_rect().map(crate::render::record::on_screen) else { return };
    let context = ImmGetContext(hwnd);
    if context == 0 {
        return;
    }
    let area = || RECT { left: r.x, top: r.y, right: r.x + r.w, bottom: r.y + r.h };
    ImmSetCompositionWindow(context, &CompositionForm { style: CFS_FORCE_POSITION, at: POINT { x: r.x, y: r.y }, area: area() });
    ImmSetCandidateWindow(context, &CandidateForm { index: 0, style: CFS_EXCLUDE, at: POINT { x: r.x, y: r.y + r.h }, area: area() });
    ImmReleaseContext(hwnd, context);
}

fn client_xy(lp: isize) -> (i32, i32) {
    let (x, y) = lparam_xy(lp);
    layout_point(x, y)
}

fn set_modifier(wp: usize, down: bool) {
    match wp {
        0x11 => CTRL_DOWN.set(down),
        0x10 => SHIFT_DOWN.set(down),
        0x12 => ALT_DOWN.set(down),
        0x5B | 0x5C => SUPER_DOWN.set(down),
        _ => return,
    }
    super::note_modifiers();
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    if takes_turn(msg) {
        apply_held_move();
    }
    match msg {
        WM_FRAME => {
            if RESIZING.get() {
                resize_tick(hwnd);
            }
            0
        }
        WM_GETOBJECT => uia::automation(hwnd, wp, lp).unwrap_or_else(|| DefWindowProcW(hwnd, msg, wp, lp)),
        #[cfg(feature = "memtrace")]
        0x8077 => {
            crate::memtrace::report("report", None);
            0
        }
        WM_DESTROY => {
            uia::forget(hwnd);
            RESIZING.set(false);
            RESIZE_RETRY_ARMED.set(false);
            0
        }
        WM_ENTERSIZEMOVE => {
            if WIN.with(|state| state.borrow().is_some()) {
                RESIZING.set(true);
                if PENDING_SIZE.get().is_some() {
                    arm_resize_retry(hwnd);
                }
            }
            0
        }
        WM_SETTINGCHANGE => {
            WHEEL_LINES.set(None);
            if lp != 0 && from_wide(lp as *const u16) == "ImmersiveColorSet" {
                super::scheme_changed();
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_EXITSIZEMOVE => {
            RESIZING.set(false);
            RESIZE_RETRY_ARMED.set(false);
            request_frame();
            0
        }
        WM_SIZE => {
            let w = (lp & 0xffff) as i32;
            let h = ((lp >> 16) & 0xffff) as i32;
            let minimized = wp == 1 || w == 0 || h == 0;
            let restored = MINIMIZED.replace(minimized);
            if minimized {
                let (w, h) = super::size();
                crate::engine::defer_damage(Rect { x: 0, y: 0, w, h });
            }
            if !minimized {
                super::note_maximized();
                PENDING_SIZE.set(Some((w, h)));
                if restored {
                    let (w, h) = native_size();
                    external::expose(Rect { x: 0, y: 0, w, h });
                }
                if RESIZING.get() {
                    resize_tick(hwnd);
                } else {
                    request_frame();
                }
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PRINTCLIENT => 0,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            if hdc != 0 {
                let r = ps.rcPaint;
                external::expose(Rect {
                    x: r.left,
                    y: r.top,
                    w: r.right - r.left,
                    h: r.bottom - r.top,
                });
                EndPaint(hwnd, &ps);
                if RESIZING.get() {
                    resize_tick(hwnd);
                }
            }
            0
        }
        WM_SETCURSOR => {
            if (lp & 0xFFFF) as i32 == HTCLIENT {
                apply_cursor();
                1
            } else {
                DefWindowProcW(hwnd, msg, wp, lp)
            }
        }
        WM_TIMER => {
            crate::stats::count(crate::stats::TIMERS);
            let id = wp;
            let rep = REPEATERS.with(|t| t.borrow().get(&id).cloned());
            if let Some(f) = rep {
                f();
            } else {
                let f = TIMERS.with(|t| t.borrow_mut().remove(&id));
                unsafe { KillTimer(hwnd, id) };
                if let Some(f) = f {
                    f();
                }
            }
            crate::engine::update_frame();
            0
        }
        WM_LBUTTONDOWN => {
            let focus = GetFocus();
            if focus != 0 && IsChild(hwnd, focus) != 0 {
                SetFocus(hwnd);
            }
            SetCapture(hwnd);
            let (x, y) = client_xy(lp);
            crate::engine::click(x, y);
            crate::engine::update_frame();
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = client_xy(lp);
            crate::engine::release(x, y);
            ReleaseCapture();
            crate::engine::update_frame();
            0
        }
        WM_LBUTTONDBLCLK => {
            let (x, y) = client_xy(lp);
            crate::engine::double_click(x, y);
            crate::engine::update_frame();
            0
        }
        WM_MBUTTONDOWN | WM_MBUTTONDBLCLK => {
            let (x, y) = client_xy(lp);
            crate::engine::aux_down(crate::element::AuxButton::Middle, x, y);
            crate::engine::update_frame();
            0
        }
        WM_MBUTTONUP => {
            let (x, y) = client_xy(lp);
            crate::engine::aux_up(crate::element::AuxButton::Middle, x, y);
            crate::engine::update_frame();
            0
        }
        WM_XBUTTONDOWN | WM_XBUTTONDBLCLK | WM_XBUTTONUP => {
            let (x, y) = client_xy(lp);
            // HIWORD(wParam): XBUTTON1 is back, XBUTTON2 forward.
            let button = if (wp >> 16) & 0xFFFF == 2 { crate::element::AuxButton::Forward } else { crate::element::AuxButton::Back };
            if msg == WM_XBUTTONUP {
                crate::engine::aux_up(button, x, y);
            } else {
                crate::engine::aux_down(button, x, y);
            }
            crate::engine::update_frame();
            1
        }
        WM_RBUTTONDOWN => {
            let (x, y) = client_xy(lp);
            crate::engine::context_menu(x, y);
            crate::engine::update_frame();
            0
        }
        WM_DROPFILES => {
            let hdrop = wp as HDROP;
            let paths = drop_paths(hdrop);
            let mut pt = POINT { x: 0, y: 0 };
            DragQueryPoint(hdrop, &mut pt);
            DragFinish(hdrop);
            let (x, y) = layout_point(pt.x, pt.y);
            crate::dnd::file_drop(x, y, paths);
            crate::engine::update_frame();
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = client_xy(lp);
            arm_leave(hwnd);
            const MK_LBUTTON: usize = 1;
            if wp & MK_LBUTTON != 0 && !RESIZING.get() {
                hold_move(hwnd, x, y);
            } else if RESIZING.get() {
                HELD_MOVE.set(None);
                crate::engine::move_mouse(x, y);
            } else {
                pointer_at(hwnd, x, y);
            }
            0
        }
        0x0215 => {
            crate::engine::capture_lost();
            0
        }
        WM_MOUSELEAVE => {
            HELD_MOVE.set(None);
            LEAVE_ARMED.set(false);
            crate::engine::hover_left();
            0
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let delta = ((wp >> 16) as u16) as i16 as i32;
            let (sx, sy) = lparam_xy(lp);
            let mut pt = POINT { x: sx, y: sy };
            unsafe { ScreenToClient(hwnd, &mut pt) };
            let (x, y) = layout_point(pt.x, pt.y);
            match msg {
                WM_MOUSEHWHEEL => crate::engine::wheel_x(x, y, delta),
                _ => crate::engine::wheel(x, y, delta),
            }
            crate::engine::update_frame();
            0
        }
        WM_CHAR => {
            let c = char::from_u32(wp as u32);
            if let Some(c) = c {
                if crate::engine::char_input(c) {
                    crate::engine::update_frame();
                    return 0;
                }
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            KEY_REPEAT.set((lp & (1 << 30)) != 0);
            set_modifier(wp, true);
            if crate::engine::key(wp as u32, ctrl_down(), shift_down()) {
                drop_typed(hwnd, lp);
                crate::engine::update_frame();
                0
            } else {
                DefWindowProcW(hwnd, msg, wp, lp)
            }
        }
        WM_KEYUP | WM_SYSKEYUP => {
            set_modifier(wp, false);
            if crate::engine::key_up(wp as u32) {
                crate::engine::update_frame();
                return 0;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_IME_STARTCOMPOSITION | WM_IME_COMPOSITION => {
            place_ime(hwnd);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        // Not the keyboard focus, which a web view inside the window takes from it.
        WM_ACTIVATE => {
            super::note_focused(wp & 0xFFFF != 0);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_KILLFOCUS => {
            CTRL_DOWN.set(false);
            SHIFT_DOWN.set(false);
            ALT_DOWN.set(false);
            SUPER_DOWN.set(false);
            super::note_modifiers();
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// Drop the WM_CHAR/WM_SYSCHAR that TranslateMessage already queued for a handled keydown.
unsafe fn drop_typed(hwnd: HWND, key: isize) {
    const KEEP: u32 = 0;
    const REMOVE: u32 = 1;
    for kind in [WM_CHAR, WM_SYSCHAR] {
        let mut msg: MSG = std::mem::zeroed();
        // Its own only, which carry the same scan code and flags.
        while PeekMessageW(&mut msg, hwnd, kind, kind, KEEP) != 0 && msg.lParam == key {
            PeekMessageW(&mut msg, hwnd, kind, kind, REMOVE);
        }
    }
}

fn arm_leave(hwnd: HWND) {
    if LEAVE_ARMED.get() { return; }
    // Skip TrackMouseEvent for synthetic moves while the real cursor is outside, or WM_MOUSELEAVE fires immediately.
    let mut at = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut at) == 0 || WindowFromPoint(at) != hwnd } { return; }
    let mut t = TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    unsafe { TrackMouseEvent(&mut t) };
    LEAVE_ARMED.set(true);
}

/// Uses an externally owned cursor until the host clears the override.
pub fn set_cursor_override(cursor: Option<HCURSOR>) {
    if CURSOR_OVERRIDE.replace(cursor) != cursor {
        apply_cursor();
    }
}

pub(super) fn apply_cursor() {
    if let Some(cursor) = CURSOR_OVERRIDE.get() {
        unsafe { SetCursor(cursor) };
        return;
    }
    let cursor = match RESIZE_CURSOR.get() {
        Some(crate::Cursor::EwResize) => 32644,
        Some(crate::Cursor::NsResize) => 32645,
        Some(crate::Cursor::NwseResize) => 32642,
        Some(crate::Cursor::NeswResize) => 32643,
        _ if IBEAM.get() => IDC_IBEAM,
        _ if HAND.get() => IDC_HAND,
        _ => IDC_ARROW,
    };
    unsafe { SetCursor(system_cursor(cursor)) };
}

fn system_cursor(id: HCURSOR) -> HCURSOR {
    CURSORS.with(|cursors| {
        let mut cursors = cursors.borrow_mut();
        if let Some(&(_, handle)) = cursors.iter().find(|(at, _)| *at == id) { return handle; }
        let handle = unsafe { LoadCursorW(0, id) };
        if handle != 0 { cursors.push((id, handle)); }
        handle
    })
}

pub fn cursor() -> HCURSOR {
    unsafe { GetCursor() }
}

pub fn set_title(s: &str) {
    write_title(s);
}

fn write_title(s: &str) {
    WIN.with(|w| {
        let mut state = w.borrow_mut();
        if let Some(win) = state.as_mut() {
            if win.debug_title == s { return; }
            win.debug_title.clear();
            win.debug_title.push_str(s);
            let t = wide(s);
            unsafe { SetWindowTextW(win.hwnd, t.as_ptr()) };
        }
    });
}

pub fn quit() {
    unsafe { PostQuitMessage(0) };
}

/// The host window handle (`HWND`), or 0 before `run_with` creates it. For native interop.
pub fn handle() -> isize {
    if crate::window::current().is_some() {
        windows::current_handle()
    } else {
        0
    }
}

pub fn size() -> (i32, i32) {
    let (w, h) = native_size();
    let Rect { w, h, .. } = to_layout(Rect { x: 0, y: 0, w, h });
    (w, h)
}

fn native_size() -> (i32, i32) {
    WIN.with(|w| {
        let state = w.borrow();
        state.as_ref().map_or((0, 0), |win| (win.w, win.h))
    })
}

pub(crate) fn wheel_pixels(delta: i32, height: i32) -> f64 {
    let lines = WHEEL_LINES.get().unwrap_or_else(|| {
        let mut lines = 3u32;
        unsafe { SystemParametersInfoW(0x0068, 0, &mut lines as *mut _ as *mut c_void, 0); }
        WHEEL_LINES.set(Some(lines));
        lines
    });
    let step = if lines == u32::MAX { ((height as f64 * 0.875) as i32).max(1) as f64 } else { lines as f64 * (100.0 / 3.0) };
    delta as f64 / 120.0 * step
}

fn html_clipboard_format() -> u32 {
    static FORMAT: OnceLock<u32> = OnceLock::new();
    *FORMAT.get_or_init(|| unsafe { RegisterClipboardFormatW(wide("HTML Format").as_ptr()) })
}

fn with_clipboard_handle<T>(format: u32, read: impl FnOnce(isize) -> Option<T>) -> Option<T> {
    if format == 0 {
        return None;
    }
    unsafe {
        if IsClipboardFormatAvailable(format) == 0 || OpenClipboard(0) == 0 {
            return None;
        }
        let h = GetClipboardData(format);
        let out = if h != 0 { read(h) } else { None };
        CloseClipboard();
        out
    }
}

fn with_clipboard_bytes<T>(format: u32, read: impl FnOnce(&[u8]) -> Option<T>) -> Option<T> {
    with_clipboard_handle(format, |h| unsafe {
        let p = GlobalLock(h) as *const u8;
        if p.is_null() {
            return None;
        }
        let out = read(std::slice::from_raw_parts(p, GlobalSize(h)));
        GlobalUnlock(h);
        out
    })
}

pub fn clipboard_text() -> Option<String> {
    with_clipboard_handle(CF_UNICODETEXT, |h| unsafe {
        let p = GlobalLock(h) as *const u16;
        if p.is_null() {
            return None;
        }
        let slice = std::slice::from_raw_parts(p, GlobalSize(h) / 2);
        let len = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
        let out = String::from_utf16_lossy(&slice[..len]);
        GlobalUnlock(h);
        Some(out)
    })
}

/// Reads Windows "HTML Format" from the clipboard as UTF-8, if present.
pub fn clipboard_html() -> Option<String> {
    with_clipboard_bytes(html_clipboard_format(), |bytes| {
        let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        Some(String::from_utf8_lossy(&bytes[..len]).into_owned())
    })
}

pub fn set_clipboard_text(s: &str) {
    set_clipboard(s, None);
}

/// Copies text, and the same as HTML for what pastes with its formatting.
pub fn set_clipboard(text: &str, html: Option<&str>) {
    let wide_bytes: Vec<u8> = text.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect();
    unsafe {
        if OpenClipboard(0) == 0 {
            return;
        }
        EmptyClipboard();
        put_clipboard(CF_UNICODETEXT, &wide_bytes);
        if let Some(html) = html {
            let format = html_clipboard_format();
            if format != 0 {
                put_clipboard(format, &super::cf_html(html));
            }
        }
        CloseClipboard();
    }
}

/// Copies an image of straight RGBA pixels, as a PNG and as a bitmap.
pub fn set_clipboard_image(width: u32, height: u32, rgba: &[u8]) {
    static PNG: OnceLock<u32> = OnceLock::new();
    let png = *PNG.get_or_init(|| unsafe { RegisterClipboardFormatW(wide("PNG").as_ptr()) });
    unsafe {
        if OpenClipboard(0) == 0 {
            return;
        }
        EmptyClipboard();
        if png != 0 {
            put_clipboard(png, &super::encode_png(width, height, rgba));
        }
        put_clipboard(CF_DIB, &super::rgba_to_dib(width, height, rgba));
        CloseClipboard();
    }
}

unsafe fn put_clipboard(format: u32, data: &[u8]) {
    let h = GlobalAlloc(0x0002, data.len());
    if h == 0 {
        return;
    }
    let p = GlobalLock(h) as *mut u8;
    if !p.is_null() {
        std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
        GlobalUnlock(h);
        SetClipboardData(format, h);
    }
}

pub fn shift_down() -> bool {
    (unsafe { GetKeyState(0x10) < 0 }) || SHIFT_DOWN.get()
}

pub fn ctrl_down() -> bool {
    (unsafe { GetKeyState(0x11) < 0 }) || CTRL_DOWN.get()
}

pub fn alt_down() -> bool {
    (unsafe { GetKeyState(0x12) < 0 }) || ALT_DOWN.get()
}

/// Translates `vk` with `shift` under the active keyboard layout (ignoring Ctrl/Alt, like DOM
/// `event.key`). Returns `None` for non-printing and dead keys.
pub fn key_char(vk: u32, shift: bool) -> Option<char> {
    const VK_SHIFT: usize = 0x10;
    /// Leaves the dead key pressed before as it is.
    const KEEP_STATE: u32 = 0x4;
    let mut held = [0u8; 256];
    if shift { held[VK_SHIFT] = 0x80; }
    let mut out = [0u16; 4];
    let typed = unsafe {
        ToUnicodeEx(vk, MapVirtualKeyW(vk, 0), held.as_ptr(), out.as_mut_ptr(), out.len() as i32, KEEP_STATE, GetKeyboardLayout(0))
    };
    let typed = String::from_utf16_lossy(out.get(..usize::try_from(typed).ok()?)?);
    let mut chars = typed.chars();
    chars.next().filter(|c| chars.next().is_none() && !c.is_control())
}

pub fn key_repeat() -> bool {
    KEY_REPEAT.get()
}

pub fn super_down() -> bool {
    (unsafe { GetKeyState(0x5B) < 0 || GetKeyState(0x5C) < 0 }) || SUPER_DOWN.get()
}

pub fn open_url(url: &str) {
    let op = wide("open");
    let u = wide(url);
    unsafe {
        ShellExecuteW(0, op.as_ptr(), u.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
    }
}

pub(crate) unsafe fn drop_paths(hdrop: HDROP) -> Vec<std::path::PathBuf> {
    let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, std::ptr::null_mut(), 0);
    let mut paths = Vec::with_capacity(count as usize);
    for i in 0..count {
        let len = DragQueryFileW(hdrop, i, std::ptr::null_mut(), 0);
        let mut buf = vec![0u16; len as usize + 1];
        let copied = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), buf.len() as u32);
        if copied > 0 {
            paths.push(std::path::PathBuf::from(String::from_utf16_lossy(&buf[..copied as usize])));
        }
    }
    paths
}

/// An image on the clipboard (`CF_DIB`), as PNG.
pub fn clipboard_image() -> Option<super::ClipboardImage> {
    let (width, height, rgba) = with_clipboard_bytes(CF_DIB, super::dib_to_rgba)?;
    Some(super::ClipboardImage { width, height, png: super::encode_png(width, height, &rgba) })
}

/// Files copied in the shell (`CF_HDROP`).
pub fn clipboard_files() -> Vec<std::path::PathBuf> {
    with_clipboard_handle(CF_HDROP, |h| Some(unsafe { drop_paths(h) })).unwrap_or_default()
}

/// Flashes the taskbar entry until the window is activated (no-op when it already is).
pub fn request_attention() {
    let hwnd = handle();
    if hwnd == 0 || window_focused() {
        return;
    }
    let info = FLASHWINFO {
        cbSize: size_of::<FLASHWINFO>() as u32,
        hwnd,
        dwFlags: 0x3 | 0xC,
        uCount: 0,
        dwTimeout: 0,
    };
    unsafe { FlashWindowEx(&info) };
}

/// Restores the window when it is minimized and brings it to the front; when Windows keeps
/// another one in front (this process was not allowed to), its taskbar entry flashes instead.
pub fn bring_to_front() {
    const SW_RESTORE: i32 = 9;
    let hwnd = handle();
    if hwnd == 0 {
        return;
    }
    let raised = unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd) != 0
    };
    if !raised {
        request_attention();
    }
}

/// Lets another process bring its window to the front (`AllowSetForegroundWindow`): only the one
/// the user is with, as a program just started, can pass that on.
pub fn allow_foreground(process: u32) {
    unsafe { AllowSetForegroundWindow(process) };
}

/// Whether the current window is the foreground window.
pub fn window_focused() -> bool {
    let hwnd = handle();
    hwnd != 0 && unsafe { GetForegroundWindow() } == hwnd
}

unsafe fn shell_item_path(item: *mut c_void) -> Option<std::path::PathBuf> {
    let mut name: *mut u16 = std::ptr::null_mut();
    let display: unsafe extern "system" fn(*mut c_void, u32, *mut *mut u16) -> i32 = vcall(item, 5);
    if display(item, SIGDN_FILESYSPATH, &mut name) < 0 || name.is_null() {
        return None;
    }
    let path = from_wide(name);
    CoTaskMemFree(name.cast());
    Some(std::path::PathBuf::from(path))
}

unsafe fn configure_dialog(dialog: *mut c_void, d: &super::FileDialog, mode: super::DialogMode) {
    use super::DialogMode as Mode;
    let mut options = 0u32;
    let get_options: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32 = vcall(dialog, 10);
    get_options(dialog, &mut options);
    options |= FOS_FORCEFILESYSTEM
        | match mode {
            Mode::Folder => FOS_PICKFOLDERS,
            Mode::OpenMany => FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST,
            Mode::Open => FOS_FILEMUSTEXIST,
            Mode::Save => FOS_OVERWRITEPROMPT,
        };
    let set_options: unsafe extern "system" fn(*mut c_void, u32) -> i32 = vcall(dialog, 9);
    set_options(dialog, options);
    let set_text = |index: usize, text: &str| {
        let text = wide(text);
        let f: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 = vcall(dialog, index);
        f(dialog, text.as_ptr());
    };
    if let Some(title) = &d.title {
        set_text(17, title);
    }
    if mode != Mode::Folder && !d.filters.is_empty() {
        let mut owned: Vec<(Vec<u16>, Vec<u16>)> = d
            .filters
            .iter()
            .map(|(name, exts)| {
                let spec = exts.iter().map(|e| format!("*.{e}")).collect::<Vec<_>>().join(";");
                (wide(name), wide(&spec))
            })
            .collect();
        owned.push((wide("All files"), wide("*.*")));
        let specs: Vec<FilterSpec> = owned
            .iter()
            .map(|(name, spec)| FilterSpec { name: name.as_ptr(), spec: spec.as_ptr() })
            .collect();
        let set_types: unsafe extern "system" fn(*mut c_void, u32, *const FilterSpec) -> i32 = vcall(dialog, 4);
        set_types(dialog, specs.len() as u32, specs.as_ptr());
    }
    if mode == Mode::Save {
        if let Some(ext) = d.default_extension() {
            set_text(22, ext);
        }
    }
    if let Some(dir) = &d.directory {
        let path = wide(&dir.to_string_lossy().replace('/', "\\"));
        let mut item = std::ptr::null_mut();
        if SHCreateItemFromParsingName(path.as_ptr(), std::ptr::null_mut(), &IID_ISHELL_ITEM, &mut item) >= 0 {
            if let Some(item) = ComPtr::new(item) {
                let set_folder: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 = vcall(dialog, 12);
                set_folder(dialog, item.as_ptr());
            }
        }
    }
    if let Some(name) = &d.file_name {
        set_text(15, name);
    }
}

pub(crate) fn file_dialog(d: &super::FileDialog, mode: super::DialogMode) -> Vec<std::path::PathBuf> {
    use super::DialogMode as Mode;
    let (clsid, iid) = if mode == Mode::Save {
        (&CLSID_FILE_SAVE_DIALOG, &IID_IFILE_SAVE_DIALOG)
    } else {
        (&CLSID_FILE_OPEN_DIALOG, &IID_IFILE_OPEN_DIALOG)
    };
    unsafe {
        let mut raw = std::ptr::null_mut();
        if CoCreateInstance(clsid, std::ptr::null_mut(), CLSCTX_INPROC_SERVER, iid, &mut raw) < 0 {
            return legacy_dialog(d, mode);
        }
        let Some(dialog) = ComPtr::new(raw) else { return legacy_dialog(d, mode) };
        configure_dialog(dialog.as_ptr(), d, mode);
        let show: unsafe extern "system" fn(*mut c_void, HWND) -> i32 = vcall(dialog.as_ptr(), 3);
        let mut out = Vec::new();
        if show(dialog.as_ptr(), handle()) >= 0 {
            if mode == Mode::OpenMany {
                let mut items = std::ptr::null_mut();
                let results: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 = vcall(dialog.as_ptr(), 27);
                if results(dialog.as_ptr(), &mut items) >= 0 {
                    if let Some(items) = ComPtr::new(items) {
                        let mut count = 0u32;
                        let get_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32 = vcall(items.as_ptr(), 7);
                        get_count(items.as_ptr(), &mut count);
                        let item_at: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 = vcall(items.as_ptr(), 8);
                        for i in 0..count {
                            let mut item = std::ptr::null_mut();
                            if item_at(items.as_ptr(), i, &mut item) >= 0 {
                                if let Some(item) = ComPtr::new(item) {
                                    out.extend(shell_item_path(item.as_ptr()));
                                }
                            }
                        }
                    }
                }
            } else {
                let mut item = std::ptr::null_mut();
                let result: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 = vcall(dialog.as_ptr(), 20);
                if result(dialog.as_ptr(), &mut item) >= 0 {
                    if let Some(item) = ComPtr::new(item) {
                        out.extend(shell_item_path(item.as_ptr()));
                    }
                }
            }
        }
        out
    }
}

fn legacy_dialog(d: &super::FileDialog, mode: super::DialogMode) -> Vec<std::path::PathBuf> {
    match mode {
        super::DialogMode::Folder => legacy_folder_dialog(d.title.as_deref()).into_iter().collect(),
        _ => legacy_file_dialog(d.title.as_deref()).into_iter().collect(),
    }
}

fn legacy_file_dialog(title: Option<&str>) -> Option<std::path::PathBuf> {
    let mut buf = vec![0u16; 1024];
    let filter = wide("All files\0*.*\0\0");
    let title = wide(title.unwrap_or("Open file"));
    let mut ofn: OPENFILENAMEW = unsafe { zeroed() };
    ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = handle();
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_EXPLORER;
    if unsafe { GetOpenFileNameW(&mut ofn) } == 0 {
        return None;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(std::path::PathBuf::from(String::from_utf16_lossy(&buf[..n])))
}

fn legacy_folder_dialog(title: Option<&str>) -> Option<std::path::PathBuf> {
    let title = wide(title.unwrap_or("Select folder"));
    let mut display = [0u16; 260];
    let mut bi: BROWSEINFOW = unsafe { zeroed() };
    bi.hwndOwner = handle();
    bi.pszDisplayName = display.as_mut_ptr();
    bi.lpszTitle = title.as_ptr();
    bi.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;
    let pidl = unsafe { SHBrowseForFolderW(&mut bi) };
    if pidl.is_null() {
        return None;
    }
    let mut buf = [0u16; 260];
    let ok = unsafe { SHGetPathFromIDListW(pidl, buf.as_mut_ptr()) };
    unsafe { CoTaskMemFree(pidl) };
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    (ok != 0 && n > 0).then(|| std::path::PathBuf::from(String::from_utf16_lossy(&buf[..n])))
}

/// Runs `f` once in `ms`. [`crate::Timer`] is one that can be taken back.
pub fn after(ms: u32, f: impl FnOnce() + 'static) {
    set_timer(ms, f);
}

pub(crate) fn set_timer(ms: u32, f: impl FnOnce() + 'static) -> usize {
    let hwnd = handle();
    if hwnd == 0 {
        return 0;
    }
    let id = super::next_timer_id();
    TIMERS.with(|t| { t.borrow_mut().insert(id, Box::new(f)); });
    unsafe { SetTimer(hwnd, id, ms.max(1), None) };
    id
}

/// A repeating timer: it keeps firing every `ms` until `stop` is called.
/// Repeating timers fire far more evenly than a chain of one-shot timers.
pub fn every(ms: u32, f: impl Fn() + 'static) -> usize {
    let hwnd = handle();
    if hwnd == 0 {
        return 0;
    }
    let id = super::next_timer_id();
    REPEATERS.with(|t| { t.borrow_mut().insert(id, std::rc::Rc::new(f)); });
    unsafe { SetTimer(hwnd, id, ms.max(1), None) };
    id
}

pub fn stop(id: usize) {
    let hwnd = handle();
    // Taken out first: what a closure holds may stop timers of its own as it goes.
    let gone = (REPEATERS.with(|t| t.borrow_mut().remove(&id)), TIMERS.with(|t| t.borrow_mut().remove(&id)));
    drop(gone);
    if hwnd != 0 {
        unsafe { KillTimer(hwnd, id) };
    }
}

pub fn beep(freq: u32, dur: u32) {
    std::thread::spawn(move || unsafe { Beep(freq, dur) });
}

pub fn local_parts(ms: i64) -> (i32, i32, i32, i32, i32, i32) {
    let ft_ticks = (ms + 11_644_473_600_000) * 10_000;
    let ft = FILETIME {
        low: ft_ticks as u32,
        high: (ft_ticks >> 32) as u32,
    };
    let mut local = FILETIME { low: 0, high: 0 };
    let mut st: SYSTEMTIME = unsafe { zeroed() };
    unsafe {
        FileTimeToLocalFileTime(&ft, &mut local);
        FileTimeToSystemTime(&local, &mut st);
    }
    (
        st.year as i32,
        st.month as i32,
        st.day as i32,
        st.hour as i32,
        st.minute as i32,
        st.second as i32,
    )
}

pub fn locale_lang() -> String {
    let mut buf = [0u16; 64];
    let n = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 1 {
        return String::new();
    }
    let name = String::from_utf16_lossy(&buf[..(n - 1) as usize]);
    name.split(['-', '_']).next().unwrap_or("").to_string()
}

pub fn month_day(ms: i64) -> String {
    let mut pattern = [0u16; 128];
    let n = unsafe { GetLocaleInfoW(LOCALE_USER_DEFAULT, 0x78, pattern.as_mut_ptr(), pattern.len() as i32) };
    let format = if n > 1 { format!("dddd, {}", String::from_utf16_lossy(&pattern[..(n - 1) as usize])) }
        else { "dddd, MMMM d".to_string() };
    format_date(ms, Some(&format))
}

pub fn short_date(ms: i64) -> String {
    format_date(ms, None)
}

fn format_date(ms: i64, format: Option<&str>) -> String {
    let (y, m, d, _, _, _) = local_parts(ms);
    let st = SYSTEMTIME {
        year: y as u16,
        month: m as u16,
        day_of_week: 0,
        day: d as u16,
        hour: 0,
        minute: 0,
        second: 0,
        ms: 0,
    };
    let mut buf = [0u16; 64];
    let pattern = format.map(wide);
    let n = unsafe { GetDateFormatW(LOCALE_USER_DEFAULT, if format.is_some() { 0 } else { 0x1 }, &st,
        pattern.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()), buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 1 {
        return format!("{}/{:02}/{:02}", m, d, y);
    }
    String::from_utf16_lossy(&buf[..(n - 1) as usize])
}

pub fn hour12() -> bool {
    let mut buf = [0u16; 8];
    let n = unsafe { GetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_ITIME, buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 0 {
        return true;
    }
    buf[0] == b'0' as u16
}

pub(super) fn color_scheme() -> ColorScheme {
    let sub = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let val = wide("AppsUseLightTheme");
    let mut data: u32 = 1;
    let mut len = 4u32;
    let mut typ = 0u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            val.as_ptr(),
            RRF_RT_REG_DWORD,
            &mut typ,
            &mut data as *mut u32 as *mut c_void,
            &mut len,
        )
    };
    if r == 0 && data == 0 { ColorScheme::Dark } else { ColorScheme::Light }
}

pub fn minimize() {
    let hwnd = handle();
    if hwnd != 0 {
        unsafe { ShowWindow(hwnd, SW_MINIMIZE) };
    }
}

pub fn is_maximized() -> bool {
    let hwnd = handle();
    hwnd != 0 && unsafe { IsZoomed(hwnd) } != 0
}

pub fn toggle_maximize() {
    let hwnd = handle();
    if hwnd == 0 {
        return;
    }
    let cmd = if unsafe { IsZoomed(hwnd) } != 0 {
        SW_RESTORE
    } else {
        SW_MAXIMIZE
    };
    unsafe { ShowWindow(hwnd, cmd) };
}

pub(crate) fn double_click_time() -> Duration {
    Duration::from_millis(unsafe { GetDoubleClickTime() } as u64)
}

pub fn begin_drag_move() {
    if crate::engine::click_count() == 2 {
        toggle_maximize();
        return;
    }
    let hwnd = handle();
    if hwnd != 0 {
        unsafe {
            ReleaseCapture();
            SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION, 0);
        }
    }
}

pub fn set_dark_titlebar(dark: bool) {
    OWN_TITLEBAR.set(true);
    paint_titlebar(dark);
}

/// The title bar is as the system until the app says otherwise.
pub(crate) fn follow_titlebar() {
    if !OWN_TITLEBAR.get() {
        paint_titlebar(super::scheme().get_untracked() == ColorScheme::Dark);
    }
}

fn paint_titlebar(dark: bool) {
    let hwnd = handle();
    if hwnd == 0 {
        return;
    }
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    let val: u32 = if dark { 1 } else { 0 };
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&val as *const u32).cast(),
            size_of::<u32>() as u32,
        );
    }
}

#[cfg(test)]
mod key_tests {
    use super::key_char;

    /// Whatever the layout: letters and marks differ from one to the next.
    #[test]
    fn a_key_says_what_it_types() {
        assert_eq!(key_char(0x20, false), Some(' '));
        for silent in [0x0D, 0x09, 0x1B, 0x10, 0x25, 0x70] {
            assert_eq!(key_char(silent, false), None, "{silent:#x}");
        }
    }
}
