use super::super::{clamp_window_size, external, validate_window, Build, Plugins, QUEUE, RUNNING};
use super::*;
use crate::com::IID_IUNKNOWN;
use crate::idhash::IdMap;
use crate::window::{enter, Scoped, State};
use crate::Window;
use std::io;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

const WM_CLOSE: u32 = 0x0010;
const WM_SIZING: u32 = 0x0214;
const WM_GETMINMAXINFO: u32 = 0x0024;
const WM_NCCALCSIZE: u32 = 0x0083;
const WM_NCHITTEST: u32 = 0x0084;
const WS_THICKFRAME: u32 = 0x0004_0000;
const WS_MAXIMIZEBOX: u32 = 0x0001_0000;
const WS_POPUP: u32 = 0x8000_0000;
const CS_DBLCLKS: u32 = 0x0008;

const HANDLE: Scoped<Cell<HWND>> = Scoped::new(|window| &window.host.hwnd);
const OPTIONS: Scoped<RefCell<Option<Window>>> = Scoped::new(|window| &window.host.options);

// High-res waitable timer avoids 15.6 ms MsgWait timeout rounding without raising global timer resolution.
struct FrameTimer(isize);

impl FrameTimer {
    fn new() -> Self {
        const CREATE_WAITABLE_TIMER_HIGH_RESOLUTION: u32 = 0x2;
        const TIMER_ALL_ACCESS: u32 = 0x1F_0003;
        let null = std::ptr::null();
        Self(unsafe { CreateWaitableTimerExW(null, null.cast(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS) })
    }

    fn arm(&self, after: Duration) -> Option<isize> {
        if self.0 == 0 {
            return None;
        }
        // A negative due time is relative, in 100 ns units.
        let due = -((after.as_nanos() / 100).clamp(1, i64::MAX as u128) as i64);
        let null = std::ptr::null();
        (unsafe { SetWaitableTimer(self.0, &due, 0, null, null, 0) } != 0).then_some(self.0)
    }
}

impl Drop for FrameTimer {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[repr(C)]
struct MinMaxInfo {
    reserved: POINT,
    max_size: POINT,
    max_position: POINT,
    min_track: POINT,
    max_track: POINT,
}

thread_local! {
    static DISPATCHING: Cell<bool> = const { Cell::new(false) };
    static WINDOWS: RefCell<IdMap<HWND, Rc<State>>> = RefCell::new(IdMap::default());
}

static WAKE_WINDOWS: Mutex<Vec<HWND>> = Mutex::new(Vec::new());
static WAKE_DIRTY: AtomicBool = AtomicBool::new(false);

pub(super) fn wake() {
    WAKE_DIRTY.store(true, Ordering::Release);
    for &hwnd in WAKE_WINDOWS.lock().unwrap().iter() {
        unsafe {
            PostMessageW(hwnd, WM_FRAME, 0, 0);
        }
    }
}

pub(super) fn all_windows() -> Vec<HWND> {
    WAKE_WINDOWS.lock().unwrap().clone()
}

pub(super) fn in_window<R>(hwnd: HWND, f: impl FnOnce() -> R) -> Option<R> {
    let state = WINDOWS.with(|windows| windows.try_borrow().ok()?.get(&hwnd).cloned())?;
    enter(&state, || crate::fault::caught(f))
}

pub(super) fn dispatching() -> bool {
    DISPATCHING.get()
}

pub(super) fn current_handle() -> HWND {
    HANDLE.get()
}

pub(crate) fn close_window(hwnd: HWND) {
    unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
}

pub(crate) fn fit_window(hwnd: HWND, aspect: f32) {
    let Some(state) = WINDOWS.with(|windows| windows.borrow().get(&hwnd).cloned()) else { return };
    let mut client: RECT = unsafe { zeroed() };
    let mut outer: RECT = unsafe { zeroed() };
    if unsafe { GetClientRect(hwnd, &mut client) == 0 || GetWindowRect(hwnd, &mut outer) == 0 } {
        return;
    }
    let now = [client.right.max(1) as u32, client.bottom.max(1) as u32];
    let min = enter(&state, || OPTIONS.with(|o| o.borrow().as_ref().and_then(|w| w.min_size))).unwrap_or([1, 1]);
    let next = crate::window::same_area(now, aspect, min);
    let (dw, dh) = (next[0] as i32 - client.right, next[1] as i32 - client.bottom);
    if (dw, dh) == (0, 0) {
        return;
    }
    let (w, h) = (outer.right - outer.left + dw, outer.bottom - outer.top + dh);
    unsafe { SetWindowPos(hwnd, 0, outer.left - dw / 2, outer.top - dh / 2, w, h, SWP_NOZORDER | SWP_NOACTIVATE) };
}

unsafe fn keep_aspect(hwnd: HWND, edge: usize, rect: &mut RECT, aspect: f32) {
    let (mut client, mut outer): (RECT, RECT) = (zeroed(), zeroed());
    if GetClientRect(hwnd, &mut client) == 0 || GetWindowRect(hwnd, &mut outer) == 0 {
        return;
    }
    let frame = (outer.right - outer.left - client.right, outer.bottom - outer.top - client.bottom);
    let (w, h) = (rect.right - rect.left - frame.0, rect.bottom - rect.top - frame.1);
    const TOP: usize = 3;
    const TOP_LEFT: usize = 4;
    const TOP_RIGHT: usize = 5;
    const BOTTOM: usize = 6;
    if matches!(edge, TOP | BOTTOM) {
        rect.right = rect.left + frame.0 + (h as f32 * aspect).round() as i32;
        return;
    }
    let height = frame.1 + (w as f32 / aspect).round() as i32;
    match edge {
        TOP_LEFT | TOP_RIGHT => rect.top = rect.bottom - height,
        _ => rect.bottom = rect.top + height,
    }
}

pub(crate) fn close() {
    let hwnd = current_handle();
    if hwnd != 0 {
        unsafe {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
    }
}

fn window_style(window: &Window) -> u32 {
    let frame = if window.decorations {
        WS_CAPTION
    } else {
        WS_POPUP
    };
    let resize = match (window.resizable, window.companion) {
        (true, false) => WS_THICKFRAME | WS_MAXIMIZEBOX,
        (true, true) => WS_THICKFRAME,
        _ => 0,
    };
    let minimize = if window.companion { 0 } else { WS_MINIMIZEBOX };
    frame | resize | WS_SYSMENU | minimize | 0x02000000
}

fn outer_size(window: &Window, size: [u32; 2]) -> POINT {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: size[0] as i32,
        bottom: size[1] as i32,
    };
    if window.decorations && !window.custom_titlebar {
        unsafe {
            AdjustWindowRect(&mut rect, window_style(window), 0);
        }
    }
    POINT {
        x: rect.right - rect.left,
        y: rect.bottom - rect.top,
    }
}

unsafe fn create(
    window: Window,
    build: Build,
    plugins: Plugins,
    class: *const u16,
    instance: isize,
) -> io::Result<Live> {
    let state = Rc::new(State::default());
    enter(&state, || {
        let size = clamp_window_size(&window);
        let outer = outer_size(&window, size);
        let title = wide(&window.title);
        let style = window_style(&window);
        let custom_titlebar = window.custom_titlebar;
        let (companion, control) = (window.companion, window.control.clone());
        OPTIONS.set(Some(window));
        // Hidden owner suppresses the companion's taskbar button without minimizing it alongside an owner.
        let owner = if companion {
            CreateWindowExW(0, class, title.as_ptr(), WS_POPUP, 0, 0, 0, 0, 0, 0, instance, std::ptr::null_mut())
        } else {
            0
        };
        const WS_EX_TOPMOST: u32 = 8;
        let hwnd = CreateWindowExW(
            if companion { WS_EX_TOPMOST } else { 0 },
            class,
            title.as_ptr(),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            outer.x,
            outer.y,
            owner,
            0,
            instance,
            std::ptr::null_mut(),
        );
        if hwnd == 0 {
            return Err(io::Error::last_os_error());
        }
        if custom_titlebar {
            const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
            let round: u32 = 2;
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&round as *const u32).cast(),
                size_of::<u32>() as u32,
            );
            let margins = MARGINS { left: 0, right: 0, top: 1, bottom: 0 };
            DwmExtendFrameIntoClientArea(hwnd, &margins);
            SetWindowPos(
                hwnd,
                0,
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        HANDLE.set(hwnd);
        if let Some(control) = &control {
            control.0.handle.set(hwnd);
        }
        if !drop_target::register(hwnd) {
            DragAcceptFiles(hwnd, 1);
        }
        WINDOWS.with(|windows| windows.borrow_mut().insert(hwnd, state.clone()));
        WAKE_WINDOWS.lock().unwrap().push(hwnd);
        let mut client: RECT = zeroed();
        let (w, h) = if GetClientRect(hwnd, &mut client) != 0 {
            (client.right - client.left, client.bottom - client.top)
        } else {
            (size[0] as i32, size[1] as i32)
        };
        let live = Live {
            hwnd,
            owner,
            companion,
            state: state.clone(),
            retrying: false,
            next: None,
        };
        let win = create_surface(hwnd, w, h, plugins.renderer, plugins.text)?;
        WIN.set(Some(win));
        follow_titlebar();
        crate::engine::take_fonts();
        DEBUG.set(std::env::args().any(|arg| arg == "--debug"));
        let root = crate::popup::wrap_root(build());
        TREE.set(Some(root));
        crate::engine::mount();
        const SW_SHOWNOACTIVATE: i32 = 4;
        ShowWindow(hwnd, if companion { SW_SHOWNOACTIVATE } else { SW_SHOWNORMAL });
        if control.is_some_and(|control| control.0.cancelled.get()) {
            CLOSING.set(true);
        }
        Ok(live)
    })
}

unsafe fn destroy(hwnd: HWND) {
    let state = WINDOWS.with(|windows| windows.borrow_mut().remove(&hwnd));
    if let Some(state) = state {
        enter(&state, || {
            WAKE_WINDOWS.lock().unwrap().retain(|&window| window != hwnd);
            drop_target::revoke(hwnd);
            crate::widget::detach();
            TREE.take();
            external::stop();
            WIN.take();
            if HANDLE.replace(0) != 0 {
                DestroyWindow(hwnd);
            }
            if let Some(control) = OPTIONS.take().and_then(|window| window.control) {
                control.0.handle.set(0);
                if let Some(told) = control.0.on_close.take() {
                    crate::win::defer(told);
                }
            }
        });
    }
}

// Start animation frames half a refresh before vblank so flips don't race DWM's vblank boundary.
const FRAME_LEAD: f64 = 0.5;

fn lead() -> f64 {
    FRAME_LEAD
}

struct Live {
    hwnd: HWND,
    owner: HWND,
    companion: bool,
    state: Rc<State>,
    retrying: bool,
    next: Option<(Instant, Duration)>,
}

impl Drop for Live {
    fn drop(&mut self) {
        unsafe {
            destroy(self.hwnd);
            if self.owner != 0 {
                DestroyWindow(self.owner);
            }
        }
    }
}

impl Live {
    fn frame(&mut self, woke: bool) -> io::Result<bool> {
        let _busy = crate::stats::busy();
        let state = self.state.clone();
        enter(&state, || crate::fault::caught(|| {
            if CLOSING.get() {
                return Ok(false);
            }
            if let Some(error) = RESIZE_ERROR.take() {
                return Err(error);
            }
            LOOP_BUSY.set(true);
            if woke {
                crate::engine::woke();
            }
            if !self.retrying && move_wait() == Some(Duration::ZERO) {
                apply_held_move();
            }
            let mut defer_present = false;
            if !MINIMIZED.get() && crate::engine::animating() {
                let (deadline, step) = self.next.get_or_insert_with(|| frame_clock(NativeWindow(self.hwnd)));
                let now = Instant::now();
                let due = now + step.mul_f64(lead()) >= *deadline;
                if self.retrying && due {
                    crate::stats::pace::mark(crate::stats::pace::SKIP, crate::stats::pace::micros(*deadline));
                }
                if !self.retrying && due {
                    crate::stats::pace::mark(crate::stats::pace::TICK, crate::stats::pace::micros(*deadline));
                    crate::engine::animate((*deadline).max(now), *step);
                    *deadline = frame_clock(NativeWindow(self.hwnd)).0.max(*deadline + *step);
                } else if !self.retrying && PENDING_SIZE.get().is_none() {
                    // Hold input-only damage until the next animation tick so mouse moves don't steal the VBlank flip slot.
                    defer_present = true;
                }
            } else {
                self.next = None;
            }
            crate::engine::update_frame();
            let result = if defer_present {
                Ok(())
            } else {
                finish_frame(self.hwnd, &mut self.retrying, false)
            };
            LOOP_BUSY.set(false);
            result?;
            if !self.retrying && move_wait() == Some(Duration::ZERO) {
                unsafe { PostMessageW(self.hwnd, WM_FRAME, 0, 0); }
            }
            if let Some(error) = RESIZE_ERROR.take() {
                return Err(error);
            }
            crate::fault::settled();
            Ok(true)
        }).unwrap_or(Ok(true)))
    }
}

// Time-cap message draining so continuous mouse moves cannot starve frame presentation.
const DRAIN_FOR: Duration = Duration::from_millis(4);

pub(crate) fn run(window: Window, plugins: Plugins, build: Build) -> io::Result<()> {
    validate_window(&window)?;
    if RUNNING.get() {
        return Err(io::Error::other("the vitreo event loop is already running"));
    }
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            RUNNING.set(false);
            QUEUE.with(|queue| queue.borrow_mut().clear());
            WAKE_DIRTY.store(false, Ordering::Release);
            drop_target::ole_stop();
            com_stop();
        }
    }
    RUNNING.set(true);
    com_start();
    drop_target::ole_start();
    let _reset = Reset;
    unsafe {
        let class = wide("vitreo_windows");
        let instance = GetModuleHandleW(std::ptr::null());
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(dispatch),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: 0,
            hCursor: LoadCursorW(0, IDC_ARROW),
            hbrBackground: 0,
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
            hIconSm: 0,
        };
        if RegisterClassExW(&wc) == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(1410) {
                return Err(error);
            }
        }
        let mut live = vec![create(window, build, plugins, class.as_ptr(), instance)?];
        let timer = FrameTimer::new();
        let mut msg: MSG = zeroed();
        loop {
            let pending = QUEUE.with(|queue| std::mem::take(&mut *queue.borrow_mut()));
            for (window, build) in pending {
                live.push(create(window, build, plugins, class.as_ptr(), instance)?);
            }

            let woke = WAKE_DIRTY.swap(false, Ordering::AcqRel);
            if let Some(first) = live.first().filter(|_| woke) {
                let _busy = crate::stats::busy();
                enter(&first.state, || crate::fault::caught(crate::win::run_wake_hooks));
            }
            let mut i = 0;
            while i < live.len() {
                if live[i].frame(woke)? {
                    i += 1;
                } else {
                    live.remove(i);
                }
            }
            if !QUEUE.with(|queue| queue.borrow().is_empty()) {
                continue;
            }
            if live.iter().all(|window| window.companion) {
                return Ok(());
            }

            let mut drained = 0;
            let started = Instant::now();
            DISPATCHING.set(true);
            while drained < 64 && started.elapsed() < DRAIN_FOR && PeekMessageW(&mut msg, 0, 0, 0, 1) != 0 {
                if msg.message == 0x0012 {
                    DISPATCHING.set(false);
                    return Ok(());
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
                drained += 1;
            }
            DISPATCHING.set(false);
            if drained > 0 {
                continue;
            }
            wait(&live, &timer)?;
        }
    }
}

unsafe fn wait(live: &[Live], timer: &FrameTimer) -> io::Result<()> {
    let now = Instant::now();
    let mut timeout = u32::MAX;
    let mut due: Option<Duration> = None;
    let mut handles = [0isize; 63];
    let mut owners: [Option<&Rc<State>>; 63] = [None; 63];
    let mut handle_count = 0usize;
    let mut owner_count = 0usize;
    for window in live {
        if window.retrying {
            if let Some(handle) = enter(&window.state, external::wait_handle) {
                if handle_count < 63 {
                    handles[handle_count] = handle;
                    owners[owner_count] = Some(&window.state);
                    handle_count += 1;
                    owner_count += 1;
                } else {
                    // Win32 reserves one of its 64 wait slots for the message queue.
                    let ready = MsgWaitForMultipleObjectsEx(1, &handle, 0, 0, 0);
                    if ready == 0 {
                        enter(&window.state, external::signaled);
                        return Ok(());
                    }
                    timeout = timeout.min(16);
                }
            }
        } else if let Some((deadline, step)) = window.next {
            let remaining = (deadline - step.mul_f64(lead())).saturating_duration_since(now);
            timeout = timeout.min(remaining.as_millis().min((u32::MAX - 2) as u128) as u32 + 1);
            due = Some(due.map_or(remaining, |due| due.min(remaining)));
        }
        if let Some(remaining) = enter(&window.state, move_wait).filter(|_| !window.retrying) {
            timeout = timeout.min(remaining.as_millis() as u32 + 1);
            due = Some(due.map_or(remaining, |due| due.min(remaining)));
        }
    }
    if let Some(handle) = due.filter(|_| handle_count < 63).and_then(|due| timer.arm(due)) {
        handles[handle_count] = handle;
        handle_count += 1;
    }
    crate::stats::pace::mark(crate::stats::pace::WAIT, i64::from(owner_count > 0));
    let result =
        MsgWaitForMultipleObjectsEx(handle_count as u32, handles.as_ptr(), timeout, 0x04ff, 4);
    if result == u32::MAX {
        return Err(io::Error::last_os_error());
    }
    crate::stats::pace::mark(crate::stats::pace::WOKE, i64::from(result));
    if let Some(Some(owner)) = owners.get(result as usize) {
        enter(owner, external::signaled);
    }
    Ok(())
}

unsafe extern "system" fn dispatch(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    let state = WINDOWS.with(|windows| windows.borrow().get(&hwnd).cloned());
    if msg == crate::stats::STATS_MESSAGE && crate::stats::enabled() {
        let query = || crate::stats::query(wp, lp != 0) as isize;
        return match &state { Some(state) => enter(state, query), None => query() };
    }
    let _busy = crate::stats::busy();
    match state {
        Some(state) => enter(&state, || crate::fault::caught(|| match msg {
            WM_CLOSE => {
                CLOSING.set(true);
                PostMessageW(hwnd, WM_FRAME, 0, 0);
                0
            }
            WM_DESTROY => {
                uia::forget(hwnd);
                HANDLE.set(0);
                CLOSING.set(true);
                0
            }
            WM_SIZING if aspect().is_some() => {
                keep_aspect(hwnd, wp, &mut *(lp as *mut RECT), aspect().unwrap_or(1.0));
                1
            }
            WM_GETMINMAXINFO | WM_NCCALCSIZE | WM_NCHITTEST => frame_message(hwnd, msg, wp, lp),
            // Re-post cross-thread input sent while the backend is busy so handling it won't re-entrantly paint.
            _ if external::busy() && matches!(msg, 0x0100..=0x0109 | 0x0200..=0x020E | 0x0233) => {
                PostMessageW(hwnd, msg, wp, lp);
                0
            }
            _ => wndproc(hwnd, msg, wp, lp),
        }).unwrap_or(0)),
        None if msg == WM_NCCALCSIZE => frame_message(hwnd, msg, wp, lp),
        None => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn aspect() -> Option<f32> {
    OPTIONS.with(|options| options.borrow().as_ref()?.control.as_ref()?.0.aspect.get())
}

unsafe fn frame_message(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    // Drop the options borrow before DefWindowProcW can dispatch another message.
    let options = OPTIONS.with(|options| {
        options.borrow().as_ref().map(|window| {
            (
                window.decorations,
                window.custom_titlebar,
                window.resizable,
                window.min_size.map(|size| outer_size(window, size)),
                window.max_size.map(|size| outer_size(window, size)),
            )
        })
    });
    let Some((decorations, custom_titlebar, resizable, min, max)) = options else {
        return DefWindowProcW(hwnd, msg, wp, lp);
    };
    let frameless = !decorations || custom_titlebar;
    match msg {
        WM_GETMINMAXINFO => {
            let result = DefWindowProcW(hwnd, msg, wp, lp);
            let info = &mut *(lp as *mut MinMaxInfo);
            if let Some(min) = min {
                info.min_track = min;
            }
            if let Some(outer) = max {
                info.max_track = POINT {
                    x: outer.x.max(info.min_track.x),
                    y: outer.y.max(info.min_track.y),
                };
                info.max_size.x = info.max_size.x.min(info.max_track.x);
                info.max_size.y = info.max_size.y.min(info.max_track.y);
            }
            result
        }
        WM_NCCALCSIZE if frameless => {
            if custom_titlebar && wp != 0 && IsZoomed(hwnd) != 0 {
                let params = &mut *(lp as *mut NCCALCSIZE_PARAMS);
                let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                if monitor != 0 {
                    let mut info: MONITORINFO = zeroed();
                    info.cbSize = size_of::<MONITORINFO>() as u32;
                    if GetMonitorInfoW(monitor, &mut info) != 0 {
                        params.rgrc[0] = info.rcWork;
                    }
                }
            }
            0
        }
        WM_NCHITTEST if frameless && resizable => {
            if IsZoomed(hwnd) != 0 {
                return HTCLIENT as isize;
            }
            let mut bounds: RECT = zeroed();
            if GetWindowRect(hwnd, &mut bounds) == 0 {
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            let (x, y) = lparam_xy(lp);
            let edge = 6;
            let horizontal = if x < bounds.left + edge {
                -1
            } else if x >= bounds.right - edge {
                1
            } else {
                0
            };
            let vertical = if y < bounds.top + edge {
                -1
            } else if y >= bounds.bottom - edge {
                1
            } else {
                0
            };
            match (horizontal, vertical) {
                (-1, -1) => 13,
                (1, -1) => 14,
                (-1, 1) => 16,
                (1, 1) => 17,
                (-1, 0) => 10,
                (1, 0) => 11,
                (0, -1) => 12,
                (0, 1) => 15,
                _ => HTCLIENT as isize,
            }
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// OLE IDropTarget reports drag enter/over/leave for hover highlights (unlike WM_DROPFILES).
mod drop_target {
    use super::*;
    use std::sync::atomic::AtomicU32;

    const IID_IDROP_TARGET: GUID = GUID::new(0x122, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
    const DROPEFFECT_NONE: u32 = 0;
    const DROPEFFECT_COPY: u32 = 1;

    thread_local! {
        static OLE: Cell<bool> = const { Cell::new(false) };
        static TARGETS: RefCell<IdMap<HWND, *mut Target>> = RefCell::new(IdMap::default());
    }

    #[repr(C)]
    struct Target {
        vtbl: *const Vtbl,
        refs: AtomicU32,
        hwnd: HWND,
        files: Cell<bool>,
    }

    #[repr(C)]
    struct Vtbl {
        query_interface: unsafe extern "system" fn(*mut Target, *const GUID, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut Target) -> u32,
        release: unsafe extern "system" fn(*mut Target) -> u32,
        drag_enter: unsafe extern "system" fn(*mut Target, *mut c_void, u32, POINT, *mut u32) -> i32,
        drag_over: unsafe extern "system" fn(*mut Target, u32, POINT, *mut u32) -> i32,
        drag_leave: unsafe extern "system" fn(*mut Target) -> i32,
        drop: unsafe extern "system" fn(*mut Target, *mut c_void, u32, POINT, *mut u32) -> i32,
    }

    static VTBL: Vtbl = Vtbl { query_interface, add_ref, release, drag_enter, drag_over, drag_leave, drop: on_drop };

    pub(super) fn ole_start() {
        let ok = unsafe { OleInitialize(std::ptr::null_mut()) } >= 0;
        OLE.with(|ole| ole.set(ok));
    }

    pub(super) fn ole_stop() {
        if OLE.with(|ole| ole.replace(false)) {
            unsafe { OleUninitialize() };
        }
    }

    pub(super) unsafe fn register(hwnd: HWND) -> bool {
        if !OLE.with(Cell::get) {
            return false;
        }
        let target = Box::into_raw(Box::new(Target {
            vtbl: &VTBL,
            refs: AtomicU32::new(1),
            hwnd,
            files: Cell::new(false),
        }));
        if RegisterDragDrop(hwnd, target.cast()) < 0 {
            release(target);
            return false;
        }
        TARGETS.with(|t| t.borrow_mut().insert(hwnd, target));
        true
    }

    pub(super) unsafe fn revoke(hwnd: HWND) {
        if let Some(target) = TARGETS.with(|t| t.borrow_mut().remove(&hwnd)) {
            RevokeDragDrop(hwnd);
            release(target);
        }
    }

    unsafe extern "system" fn query_interface(this: *mut Target, iid: *const GUID, out: *mut *mut c_void) -> i32 {
        if *iid == IID_IUNKNOWN || *iid == IID_IDROP_TARGET {
            add_ref(this);
            *out = this.cast();
            0
        } else {
            *out = std::ptr::null_mut();
            0x8000_4002u32 as i32
        }
    }

    unsafe extern "system" fn add_ref(this: *mut Target) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "system" fn release(this: *mut Target) -> u32 {
        let left = (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            std::mem::drop(Box::from_raw(this));
        }
        left
    }

    fn file_format() -> FORMATETC {
        FORMATETC { cf: CF_HDROP as u16, ptd: std::ptr::null_mut(), aspect: 1, lindex: -1, tymed: 1 }
    }

    unsafe fn in_window<R>(hwnd: HWND, pt: POINT, f: impl FnOnce(i32, i32) -> R) -> Option<R> {
        let state = WINDOWS.with(|windows| windows.borrow().get(&hwnd).cloned())?;
        let mut client = pt;
        ScreenToClient(hwnd, &mut client);
        Some(enter(&state, || {
            let (x, y) = layout_point(client.x, client.y);
            let out = f(x, y);
            crate::engine::update_frame();
            out
        }))
    }

    unsafe fn over(this: *mut Target, pt: POINT, effect: *mut u32) -> i32 {
        let accept = (*this).files.get()
            && in_window((*this).hwnd, pt, crate::dnd::file_drag).unwrap_or(false);
        *effect = if accept { DROPEFFECT_COPY } else { DROPEFFECT_NONE };
        0
    }

    unsafe extern "system" fn drag_enter(this: *mut Target, data: *mut c_void, _keys: u32, pt: POINT, effect: *mut u32) -> i32 {
        let query: unsafe extern "system" fn(*mut c_void, *const FORMATETC) -> i32 = vcall(data, 5);
        (*this).files.set(query(data, &file_format()) == 0);
        over(this, pt, effect)
    }

    unsafe extern "system" fn drag_over(this: *mut Target, _keys: u32, pt: POINT, effect: *mut u32) -> i32 {
        over(this, pt, effect)
    }

    unsafe extern "system" fn drag_leave(this: *mut Target) -> i32 {
        if let Some(state) = WINDOWS.with(|windows| windows.borrow().get(&(*this).hwnd).cloned()) {
            enter(&state, || {
                crate::dnd::file_leave();
                crate::engine::update_frame();
            });
        }
        0
    }

    unsafe extern "system" fn on_drop(this: *mut Target, data: *mut c_void, _keys: u32, pt: POINT, effect: *mut u32) -> i32 {
        let get: unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut STGMEDIUM) -> i32 = vcall(data, 3);
        let mut medium = STGMEDIUM { tymed: 0, handle: 0, release: std::ptr::null_mut() };
        let mut paths = Vec::new();
        if get(data, &file_format(), &mut medium) >= 0 {
            paths = drop_paths(medium.handle);
            ReleaseStgMedium(&mut medium);
        }
        *effect = if paths.is_empty() { DROPEFFECT_NONE } else { DROPEFFECT_COPY };
        in_window((*this).hwnd, pt, move |x, y| crate::dnd::file_drop(x, y, paths));
        0
    }
}
