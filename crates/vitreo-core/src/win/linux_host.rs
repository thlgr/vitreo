use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void, CString};
use std::io::{self, BufRead, BufReader};
use std::path::PathBuf;
use std::mem::zeroed;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::dbus;
use super::util::portal_scheme;
use super::{external, ColorScheme, Plugins};
use crate::element::Rect;
use crate::window::{enter, Scoped, State};
use crate::Window;

#[path = "atspi.rs"]
mod atspi;
pub use atspi::announce;
pub(crate) use atspi::{tell_focus, WindowState as AccessState};

pub type HCURSOR = isize;
type Display = c_void;
type XWindow = c_ulong;
type Atom = c_ulong;
type XCursor = c_ulong;
type KeySym = c_ulong;

/// A client window that stays alive until its drawing backend is dropped. A backend gets it with
/// a connection the host reads no events from, open for as long.
#[derive(Clone, Copy)]
pub struct NativeWindow {
    display: *mut c_void,
    window: u64,
    screen: i32,
}

unsafe impl Send for NativeWindow {}
unsafe impl Sync for NativeWindow {}

impl NativeWindow {
    pub fn display(&self) -> *mut c_void {
        self.display
    }

    pub fn window(&self) -> u64 {
        self.window
    }

    pub fn screen(&self) -> i32 {
        self.screen
    }
}

const POLLIN: i16 = 1;
const O_NONBLOCK: c_int = 0x800;
const F_GETFL: c_int = 3;
const F_SETFL: c_int = 4;

const KEY_PRESS: c_int = 2;
const KEY_RELEASE: c_int = 3;
const BUTTON_PRESS: c_int = 4;
const BUTTON_RELEASE: c_int = 5;
const MOTION_NOTIFY: c_int = 6;
const LEAVE_NOTIFY: c_int = 8;
const FOCUS_IN: c_int = 9;
const FOCUS_OUT: c_int = 10;
const PROPERTY_NOTIFY: c_int = 28;
const SELECTION_CLEAR: c_int = 29;
const SELECTION_REQUEST: c_int = 30;
const SELECTION_NOTIFY: c_int = 31;
const XA_ATOM: Atom = 4;
const XA_CARDINAL: Atom = 6;
const XDND_VERSION: c_long = 5;
const EXPOSE: c_int = 12;
const UNMAP_NOTIFY: c_int = 18;
const MAP_NOTIFY: c_int = 19;
const CONFIGURE_NOTIFY: c_int = 22;
const CLIENT_MESSAGE: c_int = 33;

const EVENT_MASK: c_long = (1 << 0)
    | (1 << 1)
    | (1 << 2)
    | (1 << 3)
    | (1 << 5)
    | (1 << 6)
    | (1 << 15)
    | (1 << 17)
    | (1 << 21)
    | (1 << 22);

const SHIFT_MASK: c_uint = 1 << 0;
const CONTROL_MASK: c_uint = 1 << 2;
const MOD1_MASK: c_uint = 1 << 3;
const MOD4_MASK: c_uint = 1 << 6;
const BUTTON1_MASK: c_uint = 1 << 8;

const P_MIN_SIZE: c_long = 1 << 4;
const P_MAX_SIZE: c_long = 1 << 5;
const P_ASPECT: c_long = 1 << 7;

const NET_WM_STATE_TOGGLE: c_long = 2;
const NET_WM_MOVERESIZE_MOVE: c_long = 8;
const SUBSTRUCTURE_MASK: c_long = (1 << 19) | (1 << 20);

const LC_CTYPE: c_int = 0;
const LC_TIME_MASK: c_int = 1 << 2;
const XIM_PREEDIT_NOTHING: c_ulong = 0x0008;
const XIM_STATUS_NOTHING: c_ulong = 0x0400;
const X_BUFFER_OVERFLOW: c_int = -1;
const X_LOOKUP_CHARS: c_int = 2;
const X_LOOKUP_KEYSYM: c_int = 3;
const X_LOOKUP_BOTH: c_int = 4;

const CW_BIT_GRAVITY: c_ulong = 1 << 4;
const NORTH_WEST_GRAVITY: c_int = 1;

const BAD_WINDOW: u8 = 3;
const BAD_MATCH: u8 = 8;
const BAD_DRAWABLE: u8 = 9;
const SET_INPUT_FOCUS: u8 = 42;

const DEFAULT_HZ: i16 = 60;
// The backend wakes the loop when its frame can go on; this only bounds the wait for it.
const RETRY_WAIT: Duration = Duration::from_millis(250);

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

#[repr(C)]
#[derive(Clone, Copy)]
union XEvent {
    kind: c_int,
    any: XAnyEvent,
    key: XKeyEvent,
    button: XButtonEvent,
    motion: XMotionEvent,
    expose: XExposeEvent,
    configure: XConfigureEvent,
    property: XPropertyEvent,
    client: XClientMessageEvent,
    selection_clear: XSelectionClearEvent,
    selection_request: XSelectionRequestEvent,
    selection: XSelectionEvent,
    pad: [c_long; 24],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XSelectionClearEvent {
    kind: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut Display,
    window: XWindow,
    selection: Atom,
    time: c_ulong,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XSelectionRequestEvent {
    kind: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut Display,
    owner: XWindow,
    requestor: XWindow,
    selection: Atom,
    target: Atom,
    property: Atom,
    time: c_ulong,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XPropertyEvent {
    kind: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut Display,
    window: XWindow,
    atom: Atom,
    time: c_ulong,
    state: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XSelectionEvent {
    kind: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut Display,
    requestor: XWindow,
    selection: Atom,
    target: Atom,
    property: Atom,
    time: c_ulong,
}

#[derive(Clone, Copy, Default)]
struct Atoms {
    wm_protocols: Atom,
    aware: Atom,
    enter: Atom,
    position: Atom,
    status: Atom,
    leave: Atom,
    drop: Atom,
    finished: Atom,
    selection: Atom,
    action_copy: Atom,
    uri_list: Atom,
    property: Atom,
    wm_state: Atom,
    attention: Atom,
    max_vert: Atom,
    max_horz: Atom,
    above: Atom,
    skip_taskbar: Atom,
    skip_pager: Atom,
    active_window: Atom,
    moveresize: Atom,
    net_wm_name: Atom,
    utf8_string: Atom,
    gtk_theme_variant: Atom,
    user_time: Atom,
    clipboard: Atom,
    targets: Atom,
    incr: Atom,
    string: Atom,
    text_plain: Atom,
    text_plain_utf8: Atom,
    text_html: Atom,
    image_png: Atom,
    clip_prop: Atom,
    wm_icon: Atom,
}

#[derive(Clone, Copy, Default)]
struct Xdnd {
    source: XWindow,
    version: c_long,
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XAnyEvent {
    kind: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut Display,
    window: XWindow,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XKeyEvent {
    kind: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut Display,
    window: XWindow,
    root: XWindow,
    subwindow: XWindow,
    time: c_ulong,
    x: c_int,
    y: c_int,
    x_root: c_int,
    y_root: c_int,
    state: c_uint,
    keycode: c_uint,
    same_screen: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XButtonEvent {
    kind: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut Display,
    window: XWindow,
    root: XWindow,
    subwindow: XWindow,
    time: c_ulong,
    x: c_int,
    y: c_int,
    x_root: c_int,
    y_root: c_int,
    state: c_uint,
    button: c_uint,
    same_screen: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XMotionEvent {
    kind: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut Display,
    window: XWindow,
    root: XWindow,
    subwindow: XWindow,
    time: c_ulong,
    x: c_int,
    y: c_int,
    x_root: c_int,
    y_root: c_int,
    state: c_uint,
    is_hint: c_char,
    same_screen: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XExposeEvent {
    kind: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut Display,
    window: XWindow,
    x: c_int,
    y: c_int,
    width: c_int,
    height: c_int,
    count: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XConfigureEvent {
    kind: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut Display,
    event: XWindow,
    window: XWindow,
    x: c_int,
    y: c_int,
    width: c_int,
    height: c_int,
    border_width: c_int,
    above: XWindow,
    override_redirect: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XClientMessageEvent {
    kind: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut Display,
    window: XWindow,
    message_type: Atom,
    format: c_int,
    data: [c_long; 5],
}

#[repr(C)]
struct XSizeHints {
    flags: c_long,
    x: c_int,
    y: c_int,
    width: c_int,
    height: c_int,
    min_width: c_int,
    min_height: c_int,
    max_width: c_int,
    max_height: c_int,
    width_inc: c_int,
    height_inc: c_int,
    min_aspect_x: c_int,
    min_aspect_y: c_int,
    max_aspect_x: c_int,
    max_aspect_y: c_int,
    base_width: c_int,
    base_height: c_int,
    win_gravity: c_int,
}

#[repr(C)]
struct XSetWindowAttributes {
    background_pixmap: c_ulong,
    background_pixel: c_ulong,
    border_pixmap: c_ulong,
    border_pixel: c_ulong,
    bit_gravity: c_int,
    win_gravity: c_int,
    backing_store: c_int,
    backing_planes: c_ulong,
    backing_pixel: c_ulong,
    save_under: c_int,
    event_mask: c_long,
    do_not_propagate_mask: c_long,
    override_redirect: c_int,
    colormap: c_ulong,
    cursor: XCursor,
}

#[repr(C)]
struct XErrorEvent {
    kind: c_int,
    display: *mut Display,
    resource: c_ulong,
    serial: c_ulong,
    error_code: u8,
    request_code: u8,
    minor_code: u8,
}

type ErrorHandler = unsafe extern "C" fn(*mut Display, *mut XErrorEvent) -> c_int;

#[repr(C)]
struct MotifWmHints {
    flags: c_ulong,
    functions: c_ulong,
    decorations: c_ulong,
    input_mode: c_long,
    status: c_ulong,
}

#[repr(C)]
struct Tm {
    tm_sec: c_int,
    tm_min: c_int,
    tm_hour: c_int,
    tm_mday: c_int,
    tm_mon: c_int,
    tm_year: c_int,
    tm_wday: c_int,
    tm_yday: c_int,
    tm_isdst: c_int,
    tm_gmtoff: c_long,
    tm_zone: *const c_char,
}

extern "C" {
    fn pipe(fds: *mut c_int) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    #[link_name = "close"]
    fn close_fd(fd: c_int) -> c_int;
    fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
    fn localtime_r(timep: *const i64, result: *mut Tm) -> *mut Tm;
    fn setlocale(category: c_int, locale: *const c_char) -> *const c_char;
    fn newlocale(category_mask: c_int, locale: *const c_char, base: *mut c_void) -> *mut c_void;
    fn freelocale(loc: *mut c_void);
    fn strftime_l(
        s: *mut c_char,
        max: usize,
        format: *const c_char,
        tm: *const Tm,
        loc: *mut c_void,
    ) -> usize;
}

struct Xim {
    set_locale_modifiers: unsafe extern "C" fn(*const c_char) -> *mut c_char,
    open_im: unsafe extern "C" fn(*mut Display, *mut c_void, *mut c_char, *mut c_char) -> *mut c_void,
    close_im: unsafe extern "C" fn(*mut c_void) -> c_int,
    create_ic: unsafe extern "C" fn(*mut c_void, ...) -> *mut c_void,
    destroy_ic: unsafe extern "C" fn(*mut c_void),
    set_ic_focus: unsafe extern "C" fn(*mut c_void),
    unset_ic_focus: unsafe extern "C" fn(*mut c_void),
    filter_event: unsafe extern "C" fn(*mut XEvent, XWindow) -> c_int,
    utf8_lookup_string: unsafe extern "C" fn(
        *mut c_void,
        *mut XKeyEvent,
        *mut c_char,
        c_int,
        *mut KeySym,
        *mut c_int,
    ) -> c_int,
}

struct X11 {
    open_display: unsafe extern "C" fn(*const c_char) -> *mut Display,
    close_display: unsafe extern "C" fn(*mut Display) -> c_int,
    default_screen: unsafe extern "C" fn(*mut Display) -> c_int,
    root_window: unsafe extern "C" fn(*mut Display, c_int) -> XWindow,
    create_simple_window: unsafe extern "C" fn(
        *mut Display,
        XWindow,
        c_int,
        c_int,
        c_uint,
        c_uint,
        c_uint,
        c_ulong,
        c_ulong,
    ) -> XWindow,
    change_window_attributes:
        unsafe extern "C" fn(*mut Display, XWindow, c_ulong, *mut XSetWindowAttributes) -> c_int,
    set_window_background: unsafe extern "C" fn(*mut Display, XWindow, c_ulong) -> c_int,
    destroy_window: unsafe extern "C" fn(*mut Display, XWindow) -> c_int,
    select_input: unsafe extern "C" fn(*mut Display, XWindow, c_long) -> c_int,
    map_window: unsafe extern "C" fn(*mut Display, XWindow) -> c_int,
    map_raised: unsafe extern "C" fn(*mut Display, XWindow) -> c_int,
    iconify_window: unsafe extern "C" fn(*mut Display, XWindow, c_int) -> c_int,
    resize_window: unsafe extern "C" fn(*mut Display, XWindow, c_uint, c_uint) -> c_int,
    ungrab_pointer: unsafe extern "C" fn(*mut Display, c_ulong) -> c_int,
    store_name: unsafe extern "C" fn(*mut Display, XWindow, *const c_char) -> c_int,
    intern_atom: unsafe extern "C" fn(*mut Display, *const c_char, c_int) -> Atom,
    set_wm_protocols: unsafe extern "C" fn(*mut Display, XWindow, *mut Atom, c_int) -> c_int,
    alloc_size_hints: unsafe extern "C" fn() -> *mut XSizeHints,
    set_wm_normal_hints: unsafe extern "C" fn(*mut Display, XWindow, *mut XSizeHints),
    free: unsafe extern "C" fn(*mut c_void) -> c_int,
    change_property: unsafe extern "C" fn(
        *mut Display,
        XWindow,
        Atom,
        Atom,
        c_int,
        c_int,
        *const u8,
        c_int,
    ) -> c_int,
    delete_property: unsafe extern "C" fn(*mut Display, XWindow, Atom) -> c_int,
    flush: unsafe extern "C" fn(*mut Display) -> c_int,
    sync: unsafe extern "C" fn(*mut Display, c_int) -> c_int,
    pending: unsafe extern "C" fn(*mut Display) -> c_int,
    next_event: unsafe extern "C" fn(*mut Display, *mut XEvent) -> c_int,
    peek_event: unsafe extern "C" fn(*mut Display, *mut XEvent) -> c_int,
    check_typed_window_event: unsafe extern "C" fn(*mut Display, XWindow, c_int, *mut XEvent) -> c_int,
    connection_number: unsafe extern "C" fn(*mut Display) -> c_int,
    lookup_string: unsafe extern "C" fn(
        *mut XKeyEvent,
        *mut c_char,
        c_int,
        *mut KeySym,
        *mut c_void,
    ) -> c_int,
    set_detectable_auto_repeat: Option<unsafe extern "C" fn(*mut Display, c_int, *mut c_int) -> c_int>,
    xim: Option<Xim>,
    create_font_cursor: unsafe extern "C" fn(*mut Display, c_uint) -> XCursor,
    define_cursor: unsafe extern "C" fn(*mut Display, XWindow, XCursor) -> c_int,
    free_cursor: unsafe extern "C" fn(*mut Display, XCursor) -> c_int,
    send_event: unsafe extern "C" fn(*mut Display, XWindow, c_int, c_long, *mut XEvent) -> c_int,
    convert_selection: unsafe extern "C" fn(*mut Display, Atom, Atom, Atom, XWindow, c_ulong) -> c_int,
    set_selection_owner: unsafe extern "C" fn(*mut Display, Atom, XWindow, c_ulong) -> c_int,
    get_selection_owner: unsafe extern "C" fn(*mut Display, Atom) -> XWindow,
    bell: unsafe extern "C" fn(*mut Display, c_int) -> c_int,
    get_window_property: unsafe extern "C" fn(
        *mut Display,
        XWindow,
        Atom,
        c_long,
        c_long,
        c_int,
        Atom,
        *mut Atom,
        *mut c_int,
        *mut c_ulong,
        *mut c_ulong,
        *mut *mut u8,
    ) -> c_int,
    translate_coordinates: unsafe extern "C" fn(
        *mut Display,
        XWindow,
        XWindow,
        c_int,
        c_int,
        *mut c_int,
        *mut c_int,
        *mut XWindow,
    ) -> c_int,
    get_input_focus: unsafe extern "C" fn(*mut Display, *mut XWindow, *mut c_int) -> c_int,
    set_input_focus: unsafe extern "C" fn(*mut Display, XWindow, c_int, c_ulong) -> c_int,
    query_pointer: unsafe extern "C" fn(
        *mut Display,
        XWindow,
        *mut XWindow,
        *mut XWindow,
        *mut c_int,
        *mut c_int,
        *mut c_int,
        *mut c_int,
        *mut c_uint,
    ) -> c_int,
}

unsafe impl Send for X11 {}
unsafe impl Sync for X11 {}

static X11_LIB: OnceLock<Result<X11, String>> = OnceLock::new();
static OTHER_ERRORS: OnceLock<Option<ErrorHandler>> = OnceLock::new();

/// Xlib's own handler ends the process, also when a window went away before a request for it
/// arrived, or was hidden before it could take the focus.
unsafe extern "C" fn x_error(display: *mut Display, event: *mut XErrorEvent) -> c_int {
    match ((*event).error_code, (*event).request_code) {
        (BAD_WINDOW | BAD_DRAWABLE, _) | (BAD_MATCH, SET_INPUT_FOCUS) => 0,
        _ => match OTHER_ERRORS.get() {
            Some(Some(handler)) => handler(display, event),
            _ => 0,
        },
    }
}

fn x11() -> io::Result<&'static X11> {
    X11_LIB
        .get_or_init(|| unsafe {
            let handle = crate::dl::open("libX11.so.6", crate::dl::RTLD_LAZY)
                .ok_or_else(|| "could not load libX11.so.6".to_string())?;
            macro_rules! sym { ($n:literal) => { crate::dl::sym(handle, $n)? }; }
            // Before any other call: a backend draws from a thread of its own.
            let init_threads: unsafe extern "C" fn() -> c_int = sym!("XInitThreads");
            init_threads();
            let set_error_handler: unsafe extern "C" fn(ErrorHandler) -> Option<ErrorHandler> =
                sym!("XSetErrorHandler");
            let _ = OTHER_ERRORS.set(set_error_handler(x_error));
            Ok(X11 {
                open_display: sym!("XOpenDisplay"),
                close_display: sym!("XCloseDisplay"),
                default_screen: sym!("XDefaultScreen"),
                root_window: sym!("XRootWindow"),
                create_simple_window: sym!("XCreateSimpleWindow"),
                change_window_attributes: sym!("XChangeWindowAttributes"),
                set_window_background: sym!("XSetWindowBackground"),
                destroy_window: sym!("XDestroyWindow"),
                select_input: sym!("XSelectInput"),
                map_window: sym!("XMapWindow"),
                map_raised: sym!("XMapRaised"),
                iconify_window: sym!("XIconifyWindow"),
                resize_window: sym!("XResizeWindow"),
                ungrab_pointer: sym!("XUngrabPointer"),
                store_name: sym!("XStoreName"),
                intern_atom: sym!("XInternAtom"),
                set_wm_protocols: sym!("XSetWMProtocols"),
                alloc_size_hints: sym!("XAllocSizeHints"),
                set_wm_normal_hints: sym!("XSetWMNormalHints"),
                free: sym!("XFree"),
                change_property: sym!("XChangeProperty"),
                delete_property: sym!("XDeleteProperty"),
                flush: sym!("XFlush"),
                sync: sym!("XSync"),
                pending: sym!("XPending"),
                next_event: sym!("XNextEvent"),
                peek_event: sym!("XPeekEvent"),
                check_typed_window_event: sym!("XCheckTypedWindowEvent"),
                connection_number: sym!("XConnectionNumber"),
                lookup_string: sym!("XLookupString"),
                set_detectable_auto_repeat: crate::dl::sym(handle, "XkbSetDetectableAutoRepeat").ok(),
                xim: (|| {
                    Some(Xim {
                        set_locale_modifiers: crate::dl::sym(handle, "XSetLocaleModifiers").ok()?,
                        open_im: crate::dl::sym(handle, "XOpenIM").ok()?,
                        close_im: crate::dl::sym(handle, "XCloseIM").ok()?,
                        create_ic: crate::dl::sym(handle, "XCreateIC").ok()?,
                        destroy_ic: crate::dl::sym(handle, "XDestroyIC").ok()?,
                        set_ic_focus: crate::dl::sym(handle, "XSetICFocus").ok()?,
                        unset_ic_focus: crate::dl::sym(handle, "XUnsetICFocus").ok()?,
                        filter_event: crate::dl::sym(handle, "XFilterEvent").ok()?,
                        utf8_lookup_string: crate::dl::sym(handle, "Xutf8LookupString").ok()?,
                    })
                })(),
                create_font_cursor: sym!("XCreateFontCursor"),
                define_cursor: sym!("XDefineCursor"),
                free_cursor: sym!("XFreeCursor"),
                send_event: sym!("XSendEvent"),
                convert_selection: sym!("XConvertSelection"),
                set_selection_owner: sym!("XSetSelectionOwner"),
                get_selection_owner: sym!("XGetSelectionOwner"),
                bell: sym!("XBell"),
                get_window_property: sym!("XGetWindowProperty"),
                translate_coordinates: sym!("XTranslateCoordinates"),
                get_input_focus: sym!("XGetInputFocus"),
                set_input_focus: sym!("XSetInputFocus"),
                query_pointer: sym!("XQueryPointer"),
            })
        })
        .as_ref()
        .map_err(|e| io::Error::other(e.clone()))
}

struct Randr {
    screen_info: unsafe extern "C" fn(*mut Display, XWindow) -> *mut c_void,
    current_rate: unsafe extern "C" fn(*mut c_void) -> i16,
    free_info: unsafe extern "C" fn(*mut c_void),
}

fn randr() -> Option<&'static Randr> {
    static LIB: OnceLock<Option<Randr>> = OnceLock::new();
    LIB.get_or_init(|| unsafe {
        let handle = crate::dl::open("libXrandr.so.2", crate::dl::RTLD_LAZY)?;
        Some(Randr {
            screen_info: crate::dl::sym(handle, "XRRGetScreenInfo").ok()?,
            current_rate: crate::dl::sym(handle, "XRRConfigCurrentRate").ok()?,
            free_info: crate::dl::sym(handle, "XRRFreeScreenConfigInfo").ok()?,
        })
    })
    .as_ref()
}

fn step_of(hz: i16) -> Duration {
    Duration::from_secs_f64(1.0 / f64::from(hz))
}

/// The time between two frames of the window's screen. The question may make the X server look
/// at its monitors again, which is slow: once per window.
fn refresh_step(display: *mut Display, xwin: XWindow) -> Duration {
    let hz = randr().and_then(|lib| unsafe {
        let info = (lib.screen_info)(display, xwin);
        if info.is_null() {
            return None;
        }
        let hz = (lib.current_rate)(info);
        (lib.free_info)(info);
        (20..=1000).contains(&hz).then_some(hz)
    });
    step_of(hz.unwrap_or(DEFAULT_HZ))
}

struct TimerEntry {
    due: Instant,
    run: Box<dyn FnOnce()>,
}

struct RepeaterEntry {
    interval: Duration,
    due: Instant,
    run: Rc<dyn Fn()>,
}

#[derive(Default)]
struct KeyHold([u64; 4]);

impl KeyHold {
    fn press(&mut self, keycode: c_uint) -> bool {
        let Some(slot) = self.0.get_mut((keycode / 64) as usize) else { return false };
        let bit = 1u64 << (keycode % 64);
        let was = (*slot & bit) != 0;
        *slot |= bit;
        was
    }

    fn release(&mut self, keycode: c_uint) {
        if let Some(slot) = self.0.get_mut((keycode / 64) as usize) {
            *slot &= !(1u64 << (keycode % 64));
        }
    }

    fn clear(&mut self) {
        self.0 = [0; 4];
    }
}

struct Win {
    debug_title: String,
    native: NativeWindow,
    step: Duration,
    w: i32,
    h: i32,
    cursor: XCursor,
    cursors: Vec<(c_uint, XCursor)>,
    xdnd: Xdnd,
    focused: bool,
    maximized: bool,
    root_x: i32,
    root_y: i32,
    last_time: c_ulong,
    xic: *mut c_void,
    held_keys: KeyHold,
}

#[derive(Default)]
pub(crate) struct WindowState {
    pub(super) common: super::HostCommon,
    win: RefCell<Option<Win>>,
    options: RefCell<Option<Window>>,
    own_titlebar: Cell<bool>,
    hidden: Cell<bool>,
    timers: RefCell<crate::idhash::IdMap<usize, TimerEntry>>,
    repeaters: RefCell<crate::idhash::IdMap<usize, RepeaterEntry>>,
}

const WIN: Scoped<RefCell<Option<Win>>> = Scoped::new(|window| &window.host.win);
const OPTIONS: Scoped<RefCell<Option<Window>>> = Scoped::new(|window| &window.host.options);
const OWN_TITLEBAR: Scoped<Cell<bool>> = Scoped::new(|window| &window.host.own_titlebar);
const HIDDEN: Scoped<Cell<bool>> = Scoped::new(|window| &window.host.hidden);
const TIMERS: Scoped<RefCell<crate::idhash::IdMap<usize, TimerEntry>>> = Scoped::new(|window| &window.host.timers);
const REPEATERS: Scoped<RefCell<crate::idhash::IdMap<usize, RepeaterEntry>>> = Scoped::new(|window| &window.host.repeaters);

use super::{
    clamp_window_size, validate_window, Build, ALT_DOWN, CLOSING, CTRL_DOWN, DEBUG, HAND, IBEAM,
    KEY_REPEAT, LOOP_BUSY, PENDING_SIZE, QUEUE, RESIZE_CURSOR, RUNNING, SHIFT_DOWN, SUPER_DOWN, TREE,
};

#[derive(Default, Clone)]
struct ClipboardData {
    owner: XWindow,
    text: Option<String>,
    html: Option<String>,
    png: Option<Vec<u8>>,
}

thread_local! {
    static QUIT_REQUESTED: Cell<bool> = const { Cell::new(false) };
    static CLIPBOARD_DATA: RefCell<ClipboardData> = RefCell::new(ClipboardData::default());
    static ATOMS: Cell<Atoms> = Cell::new(Atoms::default());
    static WINDOWS: RefCell<crate::idhash::IdMap<isize, Rc<State>>> = RefCell::new(crate::idhash::IdMap::default());
}

static WAKE_WRITE_FD: AtomicI32 = AtomicI32::new(-1);
static WAKE_DIRTY: AtomicBool = AtomicBool::new(false);
static LAST_ACTIVE_XWIN: AtomicU64 = AtomicU64::new(0);
static PORTAL_SEQ: AtomicU64 = AtomicU64::new(1);

fn signal_pipe() {
    let fd = WAKE_WRITE_FD.load(Ordering::Acquire);
    if fd >= 0 {
        let byte: u8 = 1;
        unsafe {
            let _ = write(fd, &byte as *const u8 as *const c_void, 1);
        }
    }
}

/// Wakes all open windows from a background thread and schedules an update pass.
pub fn wake() {
    WAKE_DIRTY.store(true, Ordering::Release);
    signal_pipe();
}

pub(super) fn wake_window(_window: NativeWindow) {
    signal_pipe();
}

pub(super) fn frame_clock(_window: NativeWindow) -> (Instant, Duration) {
    let step = WIN.with(|slot| slot.borrow().as_ref().map(|win| win.step)).unwrap_or_else(|| step_of(DEFAULT_HZ));
    (Instant::now() + step, step)
}

pub(crate) fn request_frame() {
    if LOOP_BUSY.get() {
        return;
    }
    signal_pipe();
}

pub(crate) fn close() {
    CLOSING.set(true);
    signal_pipe();
}

struct Live {
    native: NativeWindow,
    companion: bool,
    state: Rc<State>,
    retrying: bool,
    next: Option<(Instant, Duration)>,
}

impl Live {
    fn fire_timers(&self, now: Instant) -> Option<Instant> {
        let _busy = crate::stats::busy();
        enter(&self.state, || {
            let due_oneshots: Vec<usize> = TIMERS.with(|t| {
                t.borrow()
                    .iter()
                    .filter(|(_, entry)| entry.due <= now)
                    .map(|(&id, _)| id)
                    .collect()
            });
            for id in due_oneshots {
                if let Some(entry) = TIMERS.with(|t| t.borrow_mut().remove(&id)) {
                    crate::stats::count(crate::stats::TIMERS);
                    crate::fault::caught(|| {
                        (entry.run)();
                        crate::engine::update_frame();
                    });
                }
            }
            let due_reps: Vec<(usize, Rc<dyn Fn()>)> = REPEATERS.with(|r| {
                let mut map = r.borrow_mut();
                let mut out = Vec::new();
                for (&id, entry) in map.iter_mut() {
                    if entry.due <= now {
                        entry.due = now + entry.interval;
                        out.push((id, entry.run.clone()));
                    }
                }
                out
            });
            for (_, f) in due_reps {
                crate::stats::count(crate::stats::TIMERS);
                crate::fault::caught(|| {
                    f();
                    crate::engine::update_frame();
                });
            }
            let mut next_due: Option<Instant> = None;
            TIMERS.with(|t| {
                for entry in t.borrow().values() {
                    next_due = Some(next_due.map_or(entry.due, |cur| cur.min(entry.due)));
                }
            });
            REPEATERS.with(|r| {
                for entry in r.borrow().values() {
                    next_due = Some(next_due.map_or(entry.due, |cur| cur.min(entry.due)));
                }
            });
            next_due
        })
    }

    fn frame(&mut self, woke: bool) -> io::Result<bool> {
        let _busy = crate::stats::busy();
        let state = self.state.clone();
        enter(&state, || crate::fault::caught(|| {
            if CLOSING.get() {
                return Ok(false);
            }
            LOOP_BUSY.set(true);
            if woke {
                crate::engine::woke();
                follow_titlebar();
            }
            let hidden = HIDDEN.get();
            if !hidden && crate::engine::animating() {
                let (deadline, step) = self.next.get_or_insert_with(|| frame_clock(self.native));
                let now = Instant::now();
                if !self.retrying && now + step.mul_f64(0.9) >= *deadline {
                    crate::engine::animate((*deadline).max(now), *step);
                    *deadline = (*deadline + *step).max(now + *step);
                }
            } else {
                self.next = None;
            }
            if hidden {
                crate::engine::update_frame();
                self.retrying = false;
                LOOP_BUSY.set(false);
                crate::fault::settled();
                return Ok(true);
            }
            if let Some((w, h)) = PENDING_SIZE.take().filter(|&dims| dims != native_size()) {
                let bg = crate::engine::host_root_bg();
                set_background(x11()?, self.native, bg);
                // X11 tells no end of a drag, so no resize is a live one, whose spare room would stay.
                external::resize(w, h, bg, false)?;
                WIN.with(|slot| {
                    if let Some(win) = slot.borrow_mut().as_mut() {
                        win.w = w;
                        win.h = h;
                    }
                });
                crate::engine::resize_surface();
            }
            crate::engine::update_frame();
            crate::widget::sync(self.native.window as isize);
            let result = external::finish();
            LOOP_BUSY.set(false);
            self.retrying = result?;
            // An animation this very frame began asked for the next one while the loop was busy.
            if self.next.is_none() && crate::engine::animating() {
                self.next = Some(frame_clock(self.native));
            }
            crate::fault::settled();
            Ok(true)
        }).unwrap_or(Ok(true)))
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        WINDOWS.with(|windows| windows.borrow_mut().remove(&(self.native.window as isize)));
        atspi::window_closed(self.native.window);
        enter(&self.state, || {
            crate::widget::detach();
            TREE.take();
            external::stop();
            let old = WIN.take();
            if let Ok(lib) = x11() {
                unsafe {
                    if let Some(win) = old {
                        if !win.xic.is_null() {
                            if let Some(xim) = &lib.xim {
                                (xim.destroy_ic)(win.xic);
                            }
                        }
                        for (_, cur) in win.cursors {
                            (lib.free_cursor)(self.native.display, cur);
                        }
                    }
                    (lib.destroy_window)(self.native.display, self.native.window);
                    (lib.flush)(self.native.display);
                }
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

/// What the server fills new parts of the window with until a frame covers them.
fn set_background(lib: &X11, native: NativeWindow, color: u32) {
    unsafe { (lib.set_window_background)(native.display, native.window, (color & 0xFF_FFFF) as c_ulong) };
}

fn aspect_ratio(aspect: f32) -> Option<(c_int, c_int)> {
    if !aspect.is_finite() || aspect <= 0.0 {
        return None;
    }
    const SCALE: f64 = 10_000.0;
    let mut num = ((aspect as f64) * SCALE).round().clamp(1.0, i32::MAX as f64) as u64;
    let mut den = SCALE as u64;
    let (mut a, mut b) = (num, den);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    if a > 1 {
        num /= a;
        den /= a;
    }
    Some((num as c_int, den as c_int))
}

unsafe fn apply_size_hints(lib: &X11, display: *mut Display, xwin: XWindow, window: &Window, w: i32, h: i32, aspect: Option<f32>) {
    let hints = (lib.alloc_size_hints)();
    if hints.is_null() {
        return;
    }
    if !window.resizable {
        (*hints).flags = P_MIN_SIZE | P_MAX_SIZE;
        (*hints).min_width = w;
        (*hints).min_height = h;
        (*hints).max_width = w;
        (*hints).max_height = h;
    } else {
        if let Some(min) = window.min_size {
            (*hints).flags |= P_MIN_SIZE;
            (*hints).min_width = min[0] as i32;
            (*hints).min_height = min[1] as i32;
        }
        if let Some(max) = window.max_size {
            (*hints).flags |= P_MAX_SIZE;
            (*hints).max_width = max[0] as i32;
            (*hints).max_height = max[1] as i32;
        }
        if let Some((ax, ay)) = aspect.and_then(aspect_ratio) {
            (*hints).flags |= P_ASPECT;
            (*hints).min_aspect_x = ax;
            (*hints).min_aspect_y = ay;
            (*hints).max_aspect_x = ax;
            (*hints).max_aspect_y = ay;
        }
    }
    if (*hints).flags != 0 {
        (lib.set_wm_normal_hints)(display, xwin, hints);
    }
    (lib.free)(hints.cast());
}

unsafe fn set_window_title(lib: &X11, display: *mut Display, xwin: XWindow, title: &str) {
    if let Ok(cstr) = CString::new(title) {
        (lib.store_name)(display, xwin, cstr.as_ptr());
    }
    let atoms = ATOMS.get();
    if atoms.net_wm_name != 0 && atoms.utf8_string != 0 {
        (lib.change_property)(
            display,
            xwin,
            atoms.net_wm_name,
            atoms.utf8_string,
            8,
            0,
            title.as_ptr(),
            title.len() as c_int,
        );
    }
}

fn resize_edge(x: i32, y: i32, w: i32, h: i32) -> Option<(c_long, crate::Cursor)> {
    const EDGE: i32 = 6;
    let horizontal = if x < EDGE { -1 } else if x >= w - EDGE { 1 } else { 0 };
    let vertical = if y < EDGE { -1 } else if y >= h - EDGE { 1 } else { 0 };
    match (horizontal, vertical) {
        (-1, -1) => Some((0, crate::Cursor::NwseResize)),
        (0, -1) => Some((1, crate::Cursor::NsResize)),
        (1, -1) => Some((2, crate::Cursor::NeswResize)),
        (1, 0) => Some((3, crate::Cursor::EwResize)),
        (1, 1) => Some((4, crate::Cursor::NwseResize)),
        (0, 1) => Some((5, crate::Cursor::NsResize)),
        (-1, 1) => Some((6, crate::Cursor::NeswResize)),
        (-1, 0) => Some((7, crate::Cursor::EwResize)),
        _ => None,
    }
}

fn is_frameless_resizable() -> bool {
    !is_maximized()
        && OPTIONS.with(|o| o.borrow().as_ref().is_some_and(|w| (!w.decorations || w.custom_titlebar) && w.resizable))
}

unsafe fn start_wm_moveresize(lib: &X11, display: *mut Display, screen: c_int, xwin: XWindow, root_x: i32, root_y: i32, direction: c_long) {
    let atoms = ATOMS.get();
    if atoms.moveresize == 0 {
        return;
    }
    // Release X11's implicit ButtonPress pointer grab so the WM can take over the drag.
    (lib.ungrab_pointer)(display, 0);
    let root = (lib.root_window)(display, screen);
    send_client(
        lib,
        display,
        root,
        xwin,
        atoms.moveresize,
        [root_x as c_long, root_y as c_long, direction, 1, 1],
        SUBSTRUCTURE_MASK,
    );
}

fn state_is_maximized(states: &[Atom], atoms: &Atoms) -> bool {
    atoms.max_vert != 0
        && atoms.max_horz != 0
        && states.contains(&atoms.max_vert)
        && states.contains(&atoms.max_horz)
}

unsafe fn sync_maximized(lib: &X11, display: *mut Display, xwin: XWindow, atoms: &Atoms) {
    if atoms.wm_state == 0 {
        return;
    }
    let (mut kind, mut format, mut items, mut after) = (0, 0, 0, 0);
    let mut data: *mut u8 = std::ptr::null_mut();
    let ok = (lib.get_window_property)(
        display,
        xwin,
        atoms.wm_state,
        0,
        1024,
        0,
        XA_ATOM,
        &mut kind,
        &mut format,
        &mut items,
        &mut after,
        &mut data,
    );
    let maximized = if ok == 0 && !data.is_null() {
        let result = format == 32 && {
            let slice = std::slice::from_raw_parts(data as *const Atom, items as usize);
            state_is_maximized(slice, atoms)
        };
        (lib.free)(data.cast());
        result
    } else {
        false
    };
    let changed = WIN.with(|slot| {
        slot.borrow_mut().as_mut().is_some_and(|w| {
            let prev = w.maximized;
            w.maximized = maximized;
            prev != maximized
        })
    });
    if changed {
        super::note_maximized();
    }
}

fn create_window(
    lib: &X11,
    display: *mut Display,
    drawing: *mut Display,
    xim_handle: *mut c_void,
    screen: c_int,
    wm_delete: Atom,
    window: Window,
    build: Build,
    plugins: Plugins,
) -> io::Result<Live> {
    let state = Rc::new(State::default());
    enter(&state, || {
        let sz = clamp_window_size(&window);
        let (w, h) = (sz[0] as i32, sz[1] as i32);
        let root = unsafe { (lib.root_window)(display, screen) };
        let xwin = unsafe {
            (lib.create_simple_window)(display, root, 0, 0, sz[0], sz[1], 0, 0, 0)
        };
        if xwin == 0 {
            return Err(io::Error::other("XCreateSimpleWindow failed"));
        }
        let native = NativeWindow { display, window: xwin, screen };
        let companion = window.companion;
        let control = window.control.clone();
        let aspect = control.as_ref().and_then(|c| c.0.aspect.get());
        // From here on an error drops this, which takes the window down after its backend.
        let live = Live { native, companion, state: state.clone(), retrying: false, next: None };
        WINDOWS.with(|windows| windows.borrow_mut().insert(xwin as isize, state.clone()));
        LAST_ACTIVE_XWIN.store(xwin, Ordering::Relaxed);
        if let Some(control) = &control {
            control.0.handle.set(xwin as isize);
        }
        HIDDEN.set(true);
        unsafe {
            // A resize keeps the pixels there are, and only what is new gets the background.
            let mut attributes: XSetWindowAttributes = zeroed();
            attributes.bit_gravity = NORTH_WEST_GRAVITY;
            (lib.change_window_attributes)(display, xwin, CW_BIT_GRAVITY, &mut attributes);
            (lib.select_input)(display, xwin, EVENT_MASK);
            set_window_title(lib, display, xwin, &window.title);
            let mut proto = wm_delete;
            (lib.set_wm_protocols)(display, xwin, &mut proto, 1);
            let atoms = ATOMS.get();
            if atoms.aware != 0 {
                let version = XDND_VERSION;
                (lib.change_property)(display, xwin, atoms.aware, XA_ATOM, 32, 0, (&version as *const c_long).cast(), 1);
            }

            apply_size_hints(lib, display, xwin, &window, w, h, aspect);

            if !window.decorations || window.custom_titlebar {
                let motif_name = CString::new("_MOTIF_WM_HINTS").unwrap();
                let atom = (lib.intern_atom)(display, motif_name.as_ptr(), 0);
                if atom != 0 {
                    let hints = MotifWmHints {
                        flags: 2,
                        functions: 0,
                        decorations: 0,
                        input_mode: 0,
                        status: 0,
                    };
                    (lib.change_property)(
                        display,
                        xwin,
                        atom,
                        atom,
                        32,
                        0,
                        (&hints as *const MotifWmHints).cast(),
                        5,
                    );
                }
            }

            if companion {
                let mut states = Vec::with_capacity(3);
                for atom in [atoms.above, atoms.skip_taskbar, atoms.skip_pager] {
                    if atom != 0 {
                        states.push(atom);
                    }
                }
                if atoms.wm_state != 0 && !states.is_empty() {
                    (lib.change_property)(
                        display,
                        xwin,
                        atoms.wm_state,
                        XA_ATOM,
                        32,
                        0,
                        states.as_ptr().cast(),
                        states.len() as c_int,
                    );
                }
                if atoms.user_time != 0 {
                    let zero: c_ulong = 0;
                    (lib.change_property)(
                        display,
                        xwin,
                        atoms.user_time,
                        XA_CARDINAL,
                        32,
                        0,
                        (&zero as *const c_ulong).cast(),
                        1,
                    );
                }
            }
        }
        OPTIONS.set(Some(window));
        let factory = plugins.renderer.ok_or_else(|| {
            io::Error::other("no renderer: pass Plugins::renderer")
        })?;
        // The other connection may name the window only once the server has made it.
        unsafe { (lib.sync)(display, 0) };
        let surface = NativeWindow { display: drawing, ..native };
        external::start(surface, w, h, factory, plugins.text, crate::engine::host_root_bg())?;
        let xic = if !xim_handle.is_null() {
            lib.xim.as_ref().map_or(std::ptr::null_mut(), |xim| unsafe {
                const INPUT_STYLE: &[u8] = b"inputStyle\0";
                const CLIENT_WINDOW: &[u8] = b"clientWindow\0";
                const FOCUS_WINDOW: &[u8] = b"focusWindow\0";
                (xim.create_ic)(
                    xim_handle,
                    INPUT_STYLE.as_ptr().cast::<c_char>(),
                    XIM_PREEDIT_NOTHING | XIM_STATUS_NOTHING,
                    CLIENT_WINDOW.as_ptr().cast::<c_char>(),
                    xwin,
                    FOCUS_WINDOW.as_ptr().cast::<c_char>(),
                    xwin,
                    std::ptr::null::<c_char>(),
                )
            })
        } else {
            std::ptr::null_mut()
        };
        WIN.set(Some(Win {
            debug_title: String::new(),
            native,
            step: refresh_step(display, xwin),
            w,
            h,
            cursor: 0,
            cursors: Vec::new(),
            xdnd: Xdnd::default(),
            focused: false,
            maximized: false,
            root_x: 0,
            root_y: 0,
            last_time: 0,
            xic,
            held_keys: KeyHold::default(),
        }));
        follow_titlebar();
        crate::engine::take_fonts();
        DEBUG.set(std::env::args().any(|a| a == "--debug"));
        let root_el = crate::popup::wrap_root(build());
        TREE.set(Some(root_el));
        crate::engine::mount();
        set_background(lib, native, crate::engine::host_root_bg());
        if control.is_some_and(|c| c.0.cancelled.get()) {
            CLOSING.set(true);
        } else {
            unsafe {
                (lib.map_window)(display, xwin);
                (lib.flush)(display);
            }
            atspi::window_opened(xwin);
        }
        Ok(live)
    })
}

fn keysym_to_vk(sym: KeySym) -> Option<u32> {
    match sym {
        0xFF08 => Some(0x08),                  // BackSpace
        0xFF09 | 0xFE20 => Some(0x09),         // Tab / ISO_Left_Tab
        0xFF0D | 0xFF8D => Some(0x0D),         // Return / KP_Enter
        0xFF1B => Some(0x1B),                  // Escape
        0x0020 | 0xFF80 => Some(0x20),         // Space / KP_Space
        0xFF55 => Some(0x21),                  // Page_Up / Prior
        0xFF56 => Some(0x22),                  // Page_Down / Next
        0xFF57 => Some(0x23),                  // End
        0xFF50 => Some(0x24),                  // Home
        0xFF51 => Some(0x25),                  // Left
        0xFF52 => Some(0x26),                  // Up
        0xFF53 => Some(0x27),                  // Right
        0xFF54 => Some(0x28),                  // Down
        0xFFFF => Some(0x2E),                  // Delete
        0x30..=0x39 => Some(sym as u32),       // 0..9
        // The marks over the digits of a US keyboard.
        0x21 | 0x23..=0x26 | 0x28..=0x2A | 0x40 | 0x5E => {
            b")!@#$%^&*(".iter().position(|&mark| KeySym::from(mark) == sym).map(|digit| 0x30 + digit as u32)
        }
        0xFFB0..=0xFFB9 => Some(0x60 + (sym as u32 - 0xFFB0)), // KP_0..KP_9
        0xFFAA..=0xFFAF => Some(0x6A + (sym as u32 - 0xFFAA)), // KP_Multiply..KP_Divide
        0x41..=0x5A => Some(sym as u32),       // A..Z
        0x61..=0x7A => Some((sym as u32) - 0x20), // a..z -> A..Z
        0xFFBE..=0xFFC9 => Some(0x70 + (sym as u32 - 0xFFBE)), // F1..F12
        0xFFE1 | 0xFFE2 => Some(0x10),         // Shift
        0xFFE3 | 0xFFE4 => Some(0x11),         // Control
        0xFFE9 | 0xFFEA => Some(0x12),         // Alt
        0xFFEB => Some(0x5B),                  // Super_L
        0xFFEC => Some(0x5C),                  // Super_R
        0x3B | 0x3A => Some(0xBA),             // ; / :
        0x3D | 0x2B => Some(0xBB),             // = / +
        0x2C | 0x3C => Some(0xBC),             // , / <
        0x2D | 0x5F => Some(0xBD),             // - / _
        0x2E | 0x3E => Some(0xBE),             // . / >
        0x2F | 0x3F => Some(0xBF),             // / / ?
        0x60 | 0x7E => Some(0xC0),             // ` / ~
        0x5B | 0x7B => Some(0xDB),             // [ / {
        0x5C | 0x7C => Some(0xDC),             // \ / |
        0x5D | 0x7D => Some(0xDD),             // ] / }
        0x27 | 0x22 => Some(0xDE),             // ' / "
        _ => None,
    }
}

fn sync_modifiers(state: c_uint) {
    SHIFT_DOWN.set(state & SHIFT_MASK != 0);
    CTRL_DOWN.set(state & CONTROL_MASK != 0);
    ALT_DOWN.set(state & MOD1_MASK != 0);
    SUPER_DOWN.set(state & MOD4_MASK != 0);
}

fn decode_latin1_or_keysym(bytes: &[u8], sym: KeySym) -> String {
    if !bytes.is_empty() {
        return bytes.iter().map(|&b| char::from(b)).collect();
    }
    if (0x0100_0000..=0x0110_FFFF).contains(&sym) {
        if let Some(ch) = char::from_u32((sym - 0x0100_0000) as u32) {
            return ch.to_string();
        }
    } else if (0x0020..=0x00FF).contains(&sym) {
        if let Some(ch) = char::from_u32(sym as u32) {
            return ch.to_string();
        }
    }
    String::new()
}

unsafe fn lookup_key_press(lib: &X11, xic: *mut c_void, key: &mut XKeyEvent) -> (KeySym, String) {
    if !xic.is_null() {
        if let Some(xim) = &lib.xim {
            let mut buf = vec![0u8; 32];
            let mut sym: KeySym = 0;
            let mut status: c_int = 0;
            let mut n = (xim.utf8_lookup_string)(
                xic,
                key,
                buf.as_mut_ptr().cast(),
                buf.len() as c_int,
                &mut sym,
                &mut status,
            );
            if status == X_BUFFER_OVERFLOW && n > 0 {
                buf.resize(n as usize, 0);
                n = (xim.utf8_lookup_string)(
                    xic,
                    key,
                    buf.as_mut_ptr().cast(),
                    buf.len() as c_int,
                    &mut sym,
                    &mut status,
                );
            }
            let out_sym = if status == X_LOOKUP_KEYSYM || status == X_LOOKUP_BOTH { sym } else { 0 };
            let text = if n > 0 && (status == X_LOOKUP_CHARS || status == X_LOOKUP_BOTH) {
                String::from_utf8_lossy(&buf[..n as usize]).into_owned()
            } else {
                String::new()
            };
            return (out_sym, text);
        }
    }
    let mut buf = [0u8; 32];
    let mut sym: KeySym = 0;
    let n = (lib.lookup_string)(key, buf.as_mut_ptr().cast(), buf.len() as c_int, &mut sym, std::ptr::null_mut());
    let text = decode_latin1_or_keysym(&buf[..n.max(0) as usize], sym);
    (sym, text)
}

fn handle_event(lib: &X11, live: &mut [Live], wm_delete: Atom, detectable_repeat: bool, mut ev: XEvent) {
    let _busy = crate::stats::busy();
    let target = unsafe { ev.any.window };
    let Some(win_entry) = live.iter().find(|l| l.native.window == target) else {
        return;
    };
    let NativeWindow { display, window: xwin, screen } = win_entry.native;
    enter(&win_entry.state, || {
        crate::fault::caught(|| unsafe {
            match ev.kind {
                CLIENT_MESSAGE => {
                    let atoms = ATOMS.get();
                    let kind = ev.client.message_type;
                    if kind == atoms.wm_protocols && ev.client.data[0] as Atom == wm_delete {
                        CLOSING.set(true);
                    } else if kind != 0 {
                        xdnd_message(lib, display, xwin, &atoms, kind, ev.client.data);
                    }
                }
                PROPERTY_NOTIFY => {
                    let atoms = ATOMS.get();
                    if ev.property.atom == atoms.wm_state {
                        sync_maximized(lib, display, xwin, &atoms);
                    }
                }
                SELECTION_CLEAR => {
                    let atoms = ATOMS.get();
                    if ev.selection_clear.selection == atoms.clipboard {
                        CLIPBOARD_DATA.with(|c| c.borrow_mut().owner = 0);
                    }
                }
                SELECTION_REQUEST => {
                    let atoms = ATOMS.get();
                    if ev.selection_request.selection == atoms.clipboard {
                        handle_selection_request(lib, &atoms, ev.selection_request);
                    }
                }
                SELECTION_NOTIFY => {
                    let atoms = ATOMS.get();
                    if ev.selection.selection == atoms.selection {
                        xdnd_receive(lib, display, xwin, &atoms, ev.selection.property);
                    }
                }
                FOCUS_IN => {
                    LAST_ACTIVE_XWIN.store(xwin, Ordering::Relaxed);
                    let xic = WIN.with(|slot| {
                        slot.borrow_mut().as_mut().map_or(std::ptr::null_mut(), |w| {
                            w.focused = true;
                            w.xic
                        })
                    });
                    if !xic.is_null() {
                        if let Some(xim) = &lib.xim {
                            (xim.set_ic_focus)(xic);
                        }
                    }
                    super::note_focused(true);
                    atspi::window_focused(xwin, true);
                }
                CONFIGURE_NOTIFY => {
                    let (w, h) = (ev.configure.width, ev.configure.height);
                    if w > 0 && h > 0 {
                        PENDING_SIZE.set(Some((w, h)));
                    }
                }
                UNMAP_NOTIFY => {
                    HIDDEN.set(true);
                    let (w, h) = size();
                    crate::engine::defer_damage(Rect { x: 0, y: 0, w, h });
                }
                MAP_NOTIFY => {
                    if HIDDEN.replace(false) {
                        let (w, h) = native_size();
                        external::expose(Rect { x: 0, y: 0, w, h });
                    }
                }
                EXPOSE => {
                    external::expose(Rect {
                        x: ev.expose.x,
                        y: ev.expose.y,
                        w: ev.expose.width,
                        h: ev.expose.height,
                    });
                }
                MOTION_NOTIFY => {
                    sync_modifiers(ev.motion.state);
                    let (win_w, win_h) = WIN.with(|slot| {
                        slot.borrow_mut().as_mut().map_or((0, 0), |w| {
                            w.root_x = ev.motion.x_root;
                            w.root_y = ev.motion.y_root;
                            w.last_time = ev.motion.time;
                            (w.w, w.h)
                        })
                    });
                    let (lx, ly) = layout_point(ev.motion.x, ev.motion.y);
                    crate::engine::move_mouse(lx, ly);
                    if ev.motion.state & BUTTON1_MASK == 0 && is_frameless_resizable() {
                        if let Some((_, cursor)) = resize_edge(ev.motion.x, ev.motion.y, win_w, win_h) {
                            crate::win::set_resize_cursor(cursor);
                        }
                    }
                }
                LEAVE_NOTIFY => {
                    crate::engine::hover_left();
                }
                BUTTON_PRESS => {
                    reclaim_focus(lib, display, xwin);
                    sync_modifiers(ev.button.state);
                    let (win_w, win_h) = WIN.with(|slot| {
                        slot.borrow_mut().as_mut().map_or((0, 0), |w| {
                            w.root_x = ev.button.x_root;
                            w.root_y = ev.button.y_root;
                            w.last_time = ev.button.time;
                            (w.w, w.h)
                        })
                    });
                    let (lx, ly) = layout_point(ev.button.x, ev.button.y);
                    match ev.button.button {
                        1 => {
                            if is_frameless_resizable() {
                                if let Some((dir, _)) = resize_edge(ev.button.x, ev.button.y, win_w, win_h) {
                                    start_wm_moveresize(lib, display, screen, xwin, ev.button.x_root, ev.button.y_root, dir);
                                    return;
                                }
                            }
                            crate::engine::click(lx, ly);
                            crate::engine::update_frame();
                        }
                        2 | 8 | 9 => {
                            let button = match ev.button.button {
                                2 => crate::element::AuxButton::Middle,
                                8 => crate::element::AuxButton::Back,
                                _ => crate::element::AuxButton::Forward,
                            };
                            crate::engine::aux_down(button, lx, ly);
                            crate::engine::update_frame();
                        }
                        3 => {
                            crate::engine::context_menu(lx, ly);
                            crate::engine::update_frame();
                        }
                        4 => {
                            crate::engine::wheel(lx, ly, 120);
                            crate::engine::update_frame();
                        }
                        5 => {
                            crate::engine::wheel(lx, ly, -120);
                            crate::engine::update_frame();
                        }
                        6 => {
                            crate::engine::wheel_x(lx, ly, -120);
                            crate::engine::update_frame();
                        }
                        7 => {
                            crate::engine::wheel_x(lx, ly, 120);
                            crate::engine::update_frame();
                        }
                        _ => {}
                    }
                }
                BUTTON_RELEASE => {
                    let (lx, ly) = layout_point(ev.button.x, ev.button.y);
                    if ev.button.button == 1 {
                        crate::engine::release(lx, ly);
                        crate::engine::update_frame();
                    }
                    let aux = match ev.button.button {
                        2 => Some(crate::element::AuxButton::Middle),
                        8 => Some(crate::element::AuxButton::Back),
                        9 => Some(crate::element::AuxButton::Forward),
                        _ => None,
                    };
                    if let Some(button) = aux {
                        crate::engine::aux_up(button, lx, ly);
                        crate::engine::update_frame();
                    }
                }
                KEY_PRESS => {
                    let (xic, repeat) = WIN.with(|slot| {
                        slot.borrow_mut().as_mut().map_or((std::ptr::null_mut(), false), |w| {
                            w.last_time = ev.key.time;
                            let repeat = w.held_keys.press(ev.key.keycode);
                            (w.xic, repeat)
                        })
                    });
                    KEY_REPEAT.set(repeat);
                    let (sym, text) = lookup_key_press(lib, xic, &mut ev.key);
                    let ctrl = ev.key.state & CONTROL_MASK != 0 || sym == 0xFFE3 || sym == 0xFFE4;
                    let shift = ev.key.state & SHIFT_MASK != 0 || sym == 0xFFE1 || sym == 0xFFE2;
                    let alt = ev.key.state & MOD1_MASK != 0 || sym == 0xFFE9 || sym == 0xFFEA;
                    let super_key = ev.key.state & MOD4_MASK != 0 || sym == 0xFFEB || sym == 0xFFEC;
                    CTRL_DOWN.set(ctrl);
                    SHIFT_DOWN.set(shift);
                    ALT_DOWN.set(alt);
                    SUPER_DOWN.set(super_key);
                    crate::win::note_modifiers();
                    let mut handled = false;
                    if let Some(vk) = keysym_to_vk(sym) {
                        handled = crate::engine::key(vk, ctrl, shift);
                    }
                    if !handled && !ctrl && !alt && !super_key && !text.is_empty() {
                        for c in text.chars() {
                            if !c.is_control() {
                                handled |= crate::engine::char_input(c);
                            }
                        }
                    }
                    if handled {
                        crate::engine::update_frame();
                    }
                }
                KEY_RELEASE => {
                    // Without detectable auto-repeat, X11 sends a KeyRelease paired with a same-time KeyPress.
                    if !detectable_repeat && (lib.pending)(display) > 0 {
                        let mut next: XEvent = zeroed();
                        (lib.peek_event)(display, &mut next);
                        if next.kind == KEY_PRESS
                            && next.key.keycode == ev.key.keycode
                            && next.key.time == ev.key.time
                        {
                            return;
                        }
                    }
                    WIN.with(|slot| {
                        if let Some(w) = slot.borrow_mut().as_mut() {
                            w.held_keys.release(ev.key.keycode);
                        }
                    });
                    let mut buf = [0u8; 4];
                    let mut sym: KeySym = 0;
                    let _ = (lib.lookup_string)(
                        &mut ev.key,
                        buf.as_mut_ptr().cast(),
                        buf.len() as c_int,
                        &mut sym,
                        std::ptr::null_mut(),
                    );
                    match sym {
                        0xFFE1 | 0xFFE2 => SHIFT_DOWN.set(false),
                        0xFFE3 | 0xFFE4 => CTRL_DOWN.set(false),
                        0xFFE9 | 0xFFEA => ALT_DOWN.set(false),
                        0xFFEB | 0xFFEC => SUPER_DOWN.set(false),
                        _ => {}
                    }
                    crate::win::note_modifiers();
                    if let Some(vk) = keysym_to_vk(sym) {
                        if crate::engine::key_up(vk) {
                            crate::engine::update_frame();
                        }
                    }
                }
                FOCUS_OUT => {
                    let xic = WIN.with(|slot| {
                        slot.borrow_mut().as_mut().map_or(std::ptr::null_mut(), |w| {
                            w.focused = false;
                            w.held_keys.clear();
                            w.xic
                        })
                    });
                    if !xic.is_null() {
                        if let Some(xim) = &lib.xim {
                            (xim.unset_ic_focus)(xic);
                        }
                    }
                    KEY_REPEAT.set(false);
                    super::note_focused(false);
                    atspi::window_focused(xwin, false);
                    sync_modifiers(0);
                    crate::win::note_modifiers();
                    crate::engine::capture_lost();
                }
                _ => {}
            }
        });
    });
}

fn intern_atoms(lib: &X11, display: *mut Display) -> Atoms {
    let atom = |name: &str| {
        let name = CString::new(name).unwrap();
        unsafe { (lib.intern_atom)(display, name.as_ptr(), 0) }
    };
    Atoms {
        wm_protocols: atom("WM_PROTOCOLS"),
        aware: atom("XdndAware"),
        enter: atom("XdndEnter"),
        position: atom("XdndPosition"),
        status: atom("XdndStatus"),
        leave: atom("XdndLeave"),
        drop: atom("XdndDrop"),
        finished: atom("XdndFinished"),
        selection: atom("XdndSelection"),
        action_copy: atom("XdndActionCopy"),
        uri_list: atom("text/uri-list"),
        property: atom("VITREO_XDND"),
        wm_state: atom("_NET_WM_STATE"),
        attention: atom("_NET_WM_STATE_DEMANDS_ATTENTION"),
        max_vert: atom("_NET_WM_STATE_MAXIMIZED_VERT"),
        max_horz: atom("_NET_WM_STATE_MAXIMIZED_HORZ"),
        above: atom("_NET_WM_STATE_ABOVE"),
        skip_taskbar: atom("_NET_WM_STATE_SKIP_TASKBAR"),
        skip_pager: atom("_NET_WM_STATE_SKIP_PAGER"),
        active_window: atom("_NET_ACTIVE_WINDOW"),
        moveresize: atom("_NET_WM_MOVERESIZE"),
        net_wm_name: atom("_NET_WM_NAME"),
        utf8_string: atom("UTF8_STRING"),
        gtk_theme_variant: atom("_GTK_THEME_VARIANT"),
        user_time: atom("_NET_WM_USER_TIME"),
        clipboard: atom("CLIPBOARD"),
        targets: atom("TARGETS"),
        incr: atom("INCR"),
        string: atom("STRING"),
        text_plain: atom("text/plain"),
        text_plain_utf8: atom("text/plain;charset=utf-8"),
        text_html: atom("text/html"),
        image_png: atom("image/png"),
        clip_prop: atom("VITREO_CLIP"),
        wm_icon: atom("_NET_WM_ICON"),
    }
}

unsafe fn send_client(
    lib: &X11,
    display: *mut Display,
    event_window: XWindow,
    target_window: XWindow,
    kind: Atom,
    data: [c_long; 5],
    mask: c_long,
) {
    let mut ev: XEvent = zeroed();
    ev.client = XClientMessageEvent {
        kind: CLIENT_MESSAGE,
        serial: 0,
        send_event: 1,
        display,
        window: target_window,
        message_type: kind,
        format: 32,
        data,
    };
    (lib.send_event)(display, event_window, 0, mask, &mut ev);
    (lib.flush)(display);
}

fn set_xdnd(f: impl FnOnce(&mut Xdnd)) -> Xdnd {
    WIN.with(|slot| {
        let mut slot = slot.borrow_mut();
        slot.as_mut().map_or_else(Xdnd::default, |w| {
            f(&mut w.xdnd);
            w.xdnd
        })
    })
}

unsafe fn xdnd_message(lib: &X11, display: *mut Display, xwin: XWindow, atoms: &Atoms, kind: Atom, data: [c_long; 5]) {
    let source = data[0] as XWindow;
    if kind == atoms.enter {
        set_xdnd(|x| *x = Xdnd { source, version: (data[1] >> 24) & 0xFF, x: 0, y: 0 });
    } else if kind == atoms.position {
        let (rx, ry) = (((data[2] >> 16) & 0xFFFF) as c_int, (data[2] & 0xFFFF) as c_int);
        let (mut x, mut y, mut child) = (0, 0, 0);
        let root = (lib.root_window)(display, (lib.default_screen)(display));
        (lib.translate_coordinates)(display, root, xwin, rx, ry, &mut x, &mut y, &mut child);
        let (lx, ly) = layout_point(x, y);
        set_xdnd(|d| {
            d.source = source;
            d.x = lx;
            d.y = ly;
        });
        let accept = crate::dnd::file_drag(lx, ly);
        crate::engine::update_frame();
        let action = if accept { atoms.action_copy as c_long } else { 0 };
        send_client(lib, display, source, source, atoms.status, [xwin as c_long, accept as c_long | 2, 0, 0, action], 0);
    } else if kind == atoms.leave {
        set_xdnd(|d| d.source = 0);
        crate::dnd::file_leave();
        crate::engine::update_frame();
    } else if kind == atoms.drop {
        set_xdnd(|d| d.source = source);
        (lib.convert_selection)(display, atoms.selection, atoms.uri_list, atoms.property, xwin, data[2] as c_ulong);
        (lib.flush)(display);
    }
}

unsafe fn xdnd_receive(lib: &X11, display: *mut Display, xwin: XWindow, atoms: &Atoms, property: Atom) {
    let mut text = String::new();
    if property != 0 {
        let (mut kind, mut format, mut items, mut after) = (0, 0, 0, 0);
        let mut data: *mut u8 = std::ptr::null_mut();
        (lib.get_window_property)(display, xwin, property, 0, 1 << 24, 1, 0, &mut kind, &mut format, &mut items, &mut after, &mut data);
        if !data.is_null() {
            if format == 8 {
                text = String::from_utf8_lossy(std::slice::from_raw_parts(data, items as usize)).into_owned();
            }
            (lib.free)(data.cast());
        }
    }
    let drag = set_xdnd(|_| {});
    crate::dnd::file_drop(drag.x, drag.y, super::parse_uri_list(&text));
    crate::engine::update_frame();
    if drag.source != 0 {
        let accepted = (!text.is_empty() && drag.version >= 5) as c_long;
        let action = if accepted != 0 { atoms.action_copy as c_long } else { 0 };
        send_client(lib, display, drag.source, drag.source, atoms.finished, [xwin as c_long, accepted, action, 0, 0], 0);
    }
    set_xdnd(|d| d.source = 0);
}

/// Takes keyboard focus back from an embedded child window on click.
unsafe fn reclaim_focus(lib: &X11, display: *mut Display, xwin: XWindow) {
    let (mut focus, mut revert) = (0, 0);
    (lib.get_input_focus)(display, &mut focus, &mut revert);
    if focus > 1 && focus != xwin {
        (lib.set_input_focus)(display, xwin, 2, 0);
    }
}

pub(crate) fn run_windows(window: Window, plugins: Plugins, build: Build) -> io::Result<()> {
    validate_window(&window)?;
    if RUNNING.get() {
        return Err(io::Error::other("the vitreo event loop is already running"));
    }
    let lib = x11()?;
    let display = unsafe { (lib.open_display)(std::ptr::null()) };
    if display.is_null() {
        return Err(io::Error::other("could not open X11 display (DISPLAY not set or X server unavailable)"));
    }
    // The backends' own connection: one that waits for a reply or a present on its thread takes
    // every event off the socket, and the loop, asleep in `poll`, would not hear of them.
    let drawing = unsafe { (lib.open_display)(std::ptr::null()) };
    if drawing.is_null() {
        unsafe { (lib.close_display)(display) };
        return Err(io::Error::other("could not open a second X11 connection to draw with"));
    }
    let mut fds = [-1i32; 2];
    if unsafe { pipe(fds.as_mut_ptr()) } != 0 {
        let error = io::Error::last_os_error();
        unsafe {
            (lib.close_display)(drawing);
            (lib.close_display)(display);
        }
        return Err(error);
    }
    unsafe {
        for fd in fds {
            let flags = fcntl(fd, F_GETFL);
            fcntl(fd, F_SETFL, flags | O_NONBLOCK);
        }
    }
    WAKE_WRITE_FD.store(fds[1], Ordering::Release);

    let mut detectable_repeat = false;
    if let Some(set_repeat) = lib.set_detectable_auto_repeat {
        let mut supported: c_int = 0;
        unsafe {
            set_repeat(display, 1, &mut supported);
        }
        detectable_repeat = supported != 0;
    }
    let xim_handle = lib.xim.as_ref().map_or(std::ptr::null_mut(), |xim| unsafe {
        setlocale(LC_CTYPE, b"\0".as_ptr().cast());
        (xim.set_locale_modifiers)(b"\0".as_ptr().cast());
        let mut im = (xim.open_im)(display, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        if im.is_null() {
            (xim.set_locale_modifiers)(b"@im=none\0".as_ptr().cast());
            im = (xim.open_im)(display, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        }
        im
    });

    struct Guard {
        displays: [*mut Display; 2],
        xim: *mut c_void,
        fds: [c_int; 2],
    }
    impl Drop for Guard {
        fn drop(&mut self) {
            atspi::shutdown();
            RUNNING.set(false);
            QUIT_REQUESTED.set(false);
            QUEUE.with(|q| q.borrow_mut().clear());
            WAKE_DIRTY.store(false, Ordering::Release);
            WAKE_WRITE_FD.store(-1, Ordering::Release);
            unsafe {
                close_fd(self.fds[0]);
                close_fd(self.fds[1]);
                if let Ok(lib) = x11() {
                    if !self.xim.is_null() {
                        if let Some(xim) = &lib.xim {
                            (xim.close_im)(self.xim);
                        }
                    }
                    for display in self.displays {
                        (lib.close_display)(display);
                    }
                }
            }
        }
    }
    RUNNING.set(true);
    QUIT_REQUESTED.set(false);
    let _guard = Guard { displays: [drawing, display], xim: xim_handle, fds };
    let _scheme = SchemeWatch::start();

    let screen = unsafe { (lib.default_screen)(display) };
    let wm_delete_name = CString::new("WM_DELETE_WINDOW").unwrap();
    let wm_delete = unsafe { (lib.intern_atom)(display, wm_delete_name.as_ptr(), 0) };
    ATOMS.set(intern_atoms(lib, display));
    let xfd = unsafe { (lib.connection_number)(display) };

    let mut live = vec![create_window(lib, display, drawing, xim_handle, screen, wm_delete, window, build, plugins)?];

    loop {
        if QUIT_REQUESTED.get() {
            return Ok(());
        }
        let pending = QUEUE.with(|q| std::mem::take(&mut *q.borrow_mut()));
        for (w, b) in pending {
            live.push(create_window(lib, display, drawing, xim_handle, screen, wm_delete, w, b, plugins)?);
        }

        let now = Instant::now();
        let mut next_deadline: Option<Instant> = None;
        for entry in &live {
            if let Some(due) = entry.fire_timers(now) {
                next_deadline = Some(next_deadline.map_or(due, |cur| cur.min(due)));
            }
        }

        let woke = WAKE_DIRTY.swap(false, Ordering::AcqRel);
        if let Some(first) = live.first().filter(|_| woke) {
            enter(&first.state, || {
                crate::fault::caught(|| {
                    super::scheme_changed();
                    crate::win::run_wake_hooks();
                });
            });
        }
        let mut i = 0;
        while i < live.len() {
            if live[i].frame(woke)? {
                if let Some((deadline, step)) = live[i].next.filter(|_| !live[i].retrying) {
                    let due = deadline - step.mul_f64(0.9);
                    next_deadline = Some(next_deadline.map_or(due, |cur| cur.min(due)));
                }
                i += 1;
            } else {
                live.remove(i);
            }
        }
        if QUIT_REQUESTED.get() || live.iter().all(|window| window.companion) {
            return Ok(());
        }
        if !QUEUE.with(|q| q.borrow().is_empty()) {
            continue;
        }

        atspi::dispatch();
        unsafe { (lib.flush)(display) };
        let mut had_events = false;
        while unsafe { (lib.pending)(display) } > 0 {
            let mut ev: XEvent = unsafe { zeroed() };
            unsafe { (lib.next_event)(display, &mut ev) };
            if !xim_handle.is_null() {
                if let Some(xim) = &lib.xim {
                    if unsafe { (xim.filter_event)(&mut ev, 0) } != 0 {
                        had_events = true;
                        continue;
                    }
                }
            }
            handle_event(lib, &mut live, wm_delete, detectable_repeat, ev);
            had_events = true;
        }
        if had_events {
            continue;
        }

        let now = Instant::now();
        let retry = live.iter().any(|l| l.retrying).then(|| now + RETRY_WAIT);
        let timeout_ms: c_int = match next_deadline.into_iter().chain(retry).min() {
            Some(due) => {
                let left = due.saturating_duration_since(now).as_nanos().div_ceil(1_000_000);
                left.min(c_int::MAX as u128) as c_int
            }
            None => -1,
        };

        let mut pfds = [
            PollFd { fd: xfd, events: POLLIN, revents: 0 },
            PollFd { fd: fds[0], events: POLLIN, revents: 0 },
            PollFd { fd: atspi::poll_fd().unwrap_or(-1), events: POLLIN, revents: 0 },
        ];
        let nfds = if pfds[2].fd >= 0 { 3 } else { 2 };
        unsafe { poll(pfds.as_mut_ptr(), nfds, timeout_ms) };
        if pfds[1].revents & POLLIN != 0 {
            let mut drain = [0u8; 64];
            while unsafe { read(fds[0], drain.as_mut_ptr().cast(), drain.len()) } > 0 {}
        }
        if nfds == 3 && pfds[2].revents & POLLIN != 0 {
            atspi::dispatch();
        }
    }
}

pub(super) fn apply_cursor() {
    let shape: c_uint = match RESIZE_CURSOR.get() {
        Some(crate::Cursor::EwResize) => 108,
        Some(crate::Cursor::NsResize) => 116,
        Some(crate::Cursor::NwseResize) => 134,
        Some(crate::Cursor::NeswResize) => 136,
        _ if IBEAM.get() => 152,
        _ if HAND.get() => 60,
        _ => 68,
    };
    let Ok(lib) = x11() else { return };
    WIN.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(win) = slot.as_mut() else { return };
        let cur = if let Some(&(_, cur)) = win.cursors.iter().find(|(s, _)| *s == shape) {
            cur
        } else {
            let cur = unsafe { (lib.create_font_cursor)(win.native.display, shape) };
            if cur == 0 {
                return;
            }
            win.cursors.push((shape, cur));
            cur
        };
        unsafe { (lib.define_cursor)(win.native.display, win.native.window, cur) };
        win.cursor = cur;
    });
}

pub fn cursor() -> HCURSOR {
    WIN.with(|slot| slot.borrow().as_ref().map_or(0, |w| w.cursor as HCURSOR))
}

pub fn set_title(s: &str) {
    let Ok(lib) = x11() else { return };
    WIN.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(win) = slot.as_mut() else { return };
        if win.debug_title == s {
            return;
        }
        win.debug_title.clear();
        win.debug_title.push_str(s);
        unsafe {
            set_window_title(lib, win.native.display, win.native.window, s);
            (lib.flush)(win.native.display);
        }
    });
}

pub fn quit() {
    QUIT_REQUESTED.set(true);
    signal_pipe();
}

pub fn handle() -> isize {
    if crate::window::current().is_some() {
        WIN.with(|slot| slot.borrow().as_ref().map_or(0, |w| w.native.window as isize))
    } else {
        0
    }
}

fn native_size() -> (i32, i32) {
    WIN.with(|slot| {
        let state = slot.borrow();
        state.as_ref().map_or((0, 0), |win| (win.w, win.h))
    })
}

pub fn size() -> (i32, i32) {
    let (w, h) = native_size();
    let Rect { w, h, .. } = to_layout(Rect { x: 0, y: 0, w, h });
    (w, h)
}

pub(crate) fn wheel_pixels(delta: i32, _height: i32) -> f64 {
    delta as f64 / 120.0 * 100.0
}

fn decode_html_bytes(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return Some(String::from_utf16_lossy(&units).trim_end_matches('\0').to_string());
    }
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        return Some(String::from_utf16_lossy(&units).trim_end_matches('\0').to_string());
    }
    let text = String::from_utf8(bytes.to_vec()).ok()?;
    Some(text.trim_end_matches('\0').to_string())
}

fn current_native() -> Option<NativeWindow> {
    WIN.with(|slot| slot.borrow().as_ref().map(|w| w.native))
}

unsafe fn handle_selection_request(lib: &X11, atoms: &Atoms, req: XSelectionRequestEvent) {
    let prop = if req.property != 0 { req.property } else { req.target };
    let data = CLIPBOARD_DATA.with(|c| c.borrow().clone());
    let mut reply_prop: Atom = 0;
    if req.target == atoms.targets {
        let mut offered = vec![atoms.targets];
        if data.text.is_some() {
            for atom in [atoms.utf8_string, atoms.text_plain_utf8, atoms.text_plain, atoms.string] {
                if atom != 0 {
                    offered.push(atom);
                }
            }
        }
        if data.html.is_some() && atoms.text_html != 0 {
            offered.push(atoms.text_html);
        }
        if data.png.is_some() && atoms.image_png != 0 {
            offered.push(atoms.image_png);
        }
        (lib.change_property)(
            req.display,
            req.requestor,
            prop,
            XA_ATOM,
            32,
            0,
            offered.as_ptr().cast(),
            offered.len() as c_int,
        );
        reply_prop = prop;
    } else if req.target == atoms.text_html {
        if let Some(html) = &data.html {
            (lib.change_property)(req.display, req.requestor, prop, req.target, 8, 0, html.as_ptr(), html.len() as c_int);
            reply_prop = prop;
        }
    } else if req.target == atoms.image_png {
        if let Some(png) = &data.png {
            (lib.change_property)(req.display, req.requestor, prop, req.target, 8, 0, png.as_ptr(), png.len() as c_int);
            reply_prop = prop;
        }
    } else if req.target == atoms.utf8_string
        || req.target == atoms.text_plain_utf8
        || req.target == atoms.text_plain
        || req.target == atoms.string
    {
        if let Some(text) = &data.text {
            (lib.change_property)(req.display, req.requestor, prop, req.target, 8, 0, text.as_ptr(), text.len() as c_int);
            reply_prop = prop;
        }
    }
    let mut notify: XEvent = zeroed();
    notify.selection = XSelectionEvent {
        kind: SELECTION_NOTIFY,
        serial: 0,
        send_event: 1,
        display: req.display,
        requestor: req.requestor,
        selection: req.selection,
        target: req.target,
        property: reply_prop,
        time: req.time,
    };
    (lib.send_event)(req.display, req.requestor, 0, 0, &mut notify);
    (lib.flush)(req.display);
}

fn owns_x11_clipboard() -> bool {
    let owner = CLIPBOARD_DATA.with(|c| c.borrow().owner);
    if owner == 0 {
        return false;
    }
    let (Ok(lib), Some(native)) = (x11(), current_native()) else { return false };
    let atoms = ATOMS.get();
    atoms.clipboard != 0 && unsafe { (lib.get_selection_owner)(native.display, atoms.clipboard) == owner }
}

fn x11_claim_clipboard() -> bool {
    let (Ok(lib), Some(native)) = (x11(), current_native()) else { return false };
    let atoms = ATOMS.get();
    if atoms.clipboard == 0 {
        return false;
    }
    unsafe {
        (lib.set_selection_owner)(native.display, atoms.clipboard, native.window, 0);
        (lib.flush)(native.display);
        let claimed = (lib.get_selection_owner)(native.display, atoms.clipboard) == native.window;
        CLIPBOARD_DATA.with(|c| c.borrow_mut().owner = if claimed { native.window } else { 0 });
        claimed
    }
}

fn x11_read_selection(targets: &[Atom]) -> Option<Vec<u8>> {
    let lib = x11().ok()?;
    let native = current_native()?;
    let atoms = ATOMS.get();
    if atoms.clipboard == 0 || atoms.clip_prop == 0 {
        return None;
    }
    unsafe {
        let owner = (lib.get_selection_owner)(native.display, atoms.clipboard);
        if owner == 0 || owner == native.window {
            return None;
        }
        let xfd = (lib.connection_number)(native.display);
        for &target in targets {
            if target == 0 {
                continue;
            }
            (lib.delete_property)(native.display, native.window, atoms.clip_prop);
            (lib.convert_selection)(native.display, atoms.clipboard, target, atoms.clip_prop, native.window, 0);
            (lib.flush)(native.display);
            let deadline = Instant::now() + Duration::from_millis(400);
            let mut prop: Atom = 0;
            loop {
                let mut ev: XEvent = zeroed();
                if (lib.check_typed_window_event)(native.display, native.window, SELECTION_NOTIFY, &mut ev) != 0 {
                    if ev.selection.selection == atoms.clipboard {
                        prop = ev.selection.property;
                        break;
                    }
                    continue;
                }
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    break;
                }
                let mut pfd = PollFd { fd: xfd, events: POLLIN, revents: 0 };
                poll(&mut pfd, 1, rem.as_millis().min(100) as c_int);
            }
            if prop == 0 {
                continue;
            }
            let (mut kind, mut format, mut items, mut after) = (0, 0, 0, 0);
            let mut data: *mut u8 = std::ptr::null_mut();
            let status = (lib.get_window_property)(
                native.display,
                native.window,
                prop,
                0,
                1 << 24,
                1,
                0,
                &mut kind,
                &mut format,
                &mut items,
                &mut after,
                &mut data,
            );
            if status != 0 || data.is_null() {
                continue;
            }
            if kind == atoms.incr {
                (lib.free)(data.cast());
                let mut out = Vec::new();
                let incr_deadline = Instant::now() + Duration::from_secs(2);
                loop {
                    let mut pev: XEvent = zeroed();
                    if (lib.check_typed_window_event)(native.display, native.window, PROPERTY_NOTIFY, &mut pev) != 0 {
                        if pev.property.atom != prop || pev.property.state != 0 {
                            continue;
                        }
                        let (mut ck, mut cf, mut ci, mut ca) = (0, 0, 0, 0);
                        let mut cdata: *mut u8 = std::ptr::null_mut();
                        if (lib.get_window_property)(
                            native.display,
                            native.window,
                            prop,
                            0,
                            1 << 24,
                            1,
                            0,
                            &mut ck,
                            &mut cf,
                            &mut ci,
                            &mut ca,
                            &mut cdata,
                        ) == 0
                            && !cdata.is_null()
                        {
                            let len = if cf == 8 { ci as usize } else { 0 };
                            if len == 0 {
                                (lib.free)(cdata.cast());
                                break;
                            }
                            out.extend_from_slice(std::slice::from_raw_parts(cdata, len));
                            (lib.free)(cdata.cast());
                        } else {
                            break;
                        }
                        continue;
                    }
                    let rem = incr_deadline.saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        break;
                    }
                    let mut pfd = PollFd { fd: xfd, events: POLLIN, revents: 0 };
                    poll(&mut pfd, 1, rem.as_millis().min(100) as c_int);
                }
                if !out.is_empty() {
                    return Some(out);
                }
                continue;
            }
            let bytes = if format == 8 {
                Some(std::slice::from_raw_parts(data, items as usize).to_vec())
            } else {
                None
            };
            (lib.free)(data.cast());
            if bytes.is_some() {
                return bytes;
            }
        }
    }
    None
}

fn write_clipboard_cli(mime: Option<&str>, data: &[u8]) {
    let wl: Vec<&str> = match mime {
        Some(m) => vec!["--type", m],
        None => Vec::new(),
    };
    let xc: Vec<&str> = match mime {
        Some(m) => vec!["-i", "-selection", "clipboard", "-t", m],
        None => vec!["-i", "-selection", "clipboard"],
    };
    for (cmd, args) in [("wl-copy", &wl), ("xclip", &xc)] {
        if let Ok(mut child) = Command::new(cmd)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                use std::io::Write;
                let _ = stdin.write_all(data);
            }
            let _ = child.wait();
            return;
        }
    }
}

pub fn clipboard_text() -> Option<String> {
    if owns_x11_clipboard() {
        return CLIPBOARD_DATA.with(|c| c.borrow().text.clone());
    }
    let atoms = ATOMS.get();
    if let Some(bytes) = x11_read_selection(&[atoms.utf8_string, atoms.text_plain_utf8, atoms.text_plain, atoms.string]) {
        if let Ok(text) = String::from_utf8(bytes) {
            return Some(text);
        }
    }
    if let Some(bytes) = clipboard_bytes(None) {
        if let Ok(text) = String::from_utf8(bytes) {
            return Some(text);
        }
    }
    CLIPBOARD_DATA.with(|c| c.borrow().text.clone().filter(|s| !s.is_empty()))
}

pub fn clipboard_html() -> Option<String> {
    if owns_x11_clipboard() {
        return CLIPBOARD_DATA.with(|c| c.borrow().html.clone());
    }
    let atoms = ATOMS.get();
    if let Some(bytes) = x11_read_selection(&[atoms.text_html]) {
        if let Some(html) = decode_html_bytes(&bytes) {
            return Some(html);
        }
    }
    if let Some(bytes) = clipboard_bytes(Some("text/html")) {
        if let Some(html) = decode_html_bytes(&bytes) {
            return Some(html);
        }
    }
    CLIPBOARD_DATA.with(|c| c.borrow().html.clone())
}

pub fn set_clipboard(text: &str, html: Option<&str>) {
    CLIPBOARD_DATA.with(|c| {
        let mut data = c.borrow_mut();
        data.text = Some(text.to_string());
        data.html = html.map(str::to_string);
        data.png = None;
    });
    if !x11_claim_clipboard() {
        write_clipboard_cli(None, text.as_bytes());
    }
}

pub fn set_clipboard_image(width: u32, height: u32, rgba: &[u8]) {
    let png = super::encode_png(width, height, rgba);
    CLIPBOARD_DATA.with(|c| {
        let mut data = c.borrow_mut();
        data.text = None;
        data.html = None;
        data.png = Some(png.clone());
    });
    if !x11_claim_clipboard() {
        write_clipboard_cli(Some("image/png"), &png);
    }
}

pub fn set_clipboard_text(s: &str) {
    set_clipboard(s, None);
}

pub fn shift_down() -> bool {
    SHIFT_DOWN.get()
}

/// Maps a US-layout virtual key and shift state to its typed character, if any.
pub fn key_char(vk: u32, shift: bool) -> Option<char> {
    const MARKS: [(u32, char, char); 11] = [
        (0xBA, ';', ':'), (0xBB, '=', '+'), (0xBC, ',', '<'), (0xBD, '-', '_'), (0xBE, '.', '>'), (0xBF, '/', '?'),
        (0xC0, '`', '~'), (0xDB, '[', '{'), (0xDC, '\\', '|'), (0xDD, ']', '}'), (0xDE, '\'', '"'),
    ];
    let (plain, shifted) = match vk {
        0x20 => (' ', ' '),
        0x30..=0x39 => (vk as u8 as char, b")!@#$%^&*("[vk as usize - 0x30] as char),
        0x41..=0x5A => ((vk as u8).to_ascii_lowercase() as char, vk as u8 as char),
        0x60..=0x6F => {
            let c = b"0123456789*+,-./"[vk as usize - 0x60] as char;
            (c, c)
        }
        _ => MARKS.iter().find(|mark| mark.0 == vk).map(|mark| (mark.1, mark.2))?,
    };
    Some(if shift { shifted } else { plain })
}

pub fn ctrl_down() -> bool {
    CTRL_DOWN.get()
}

pub fn alt_down() -> bool {
    ALT_DOWN.get()
}

pub fn key_repeat() -> bool {
    KEY_REPEAT.get()
}

pub fn super_down() -> bool {
    SUPER_DOWN.get()
}

pub fn open_url(url: &str) {
    let _ = Command::new("xdg-open")
        .arg(url)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn zenity_args(d: &super::FileDialog, mode: super::DialogMode) -> Vec<String> {
    use super::DialogMode as Mode;
    let mut args = vec!["--file-selection".to_string()];
    if let Some(title) = &d.title {
        args.push(format!("--title={title}"));
    }
    match mode {
        Mode::Folder => args.push("--directory".into()),
        Mode::OpenMany => args.extend(["--multiple".into(), "--separator=\n".into()]),
        Mode::Save => args.extend(["--save".into(), "--confirm-overwrite".into()]),
        Mode::Open => {}
    }
    let mut start = d.directory.as_ref().map(|p| format!("{}/", p.display())).unwrap_or_default();
    if let Some(name) = &d.file_name {
        start.push_str(name);
    }
    if !start.is_empty() {
        args.push(format!("--filename={start}"));
    }
    if mode != Mode::Folder && !d.filters.is_empty() {
        for (name, exts) in &d.filters {
            let globs = exts.iter().map(|e| format!("*.{e}")).collect::<Vec<_>>().join(" ");
            args.push(format!("--file-filter={name} | {globs}"));
        }
        args.push("--file-filter=All files | *".into());
    }
    args
}

fn kdialog_args(d: &super::FileDialog, mode: super::DialogMode) -> Vec<String> {
    use super::DialogMode as Mode;
    let mut args = Vec::new();
    if let Some(title) = &d.title {
        args.extend(["--title".to_string(), title.clone()]);
    }
    let dir = d.directory.as_ref().map_or_else(|| ".".to_string(), |p| p.display().to_string());
    let start = match &d.file_name {
        Some(name) => format!("{dir}/{name}"),
        None => dir,
    };
    let filter = d
        .filters
        .iter()
        .map(|(name, exts)| {
            let globs = exts.iter().map(|e| format!("*.{e}")).collect::<Vec<_>>().join(" ");
            format!("{globs}|{name}")
        })
        .chain((!d.filters.is_empty()).then(|| "*|All files".to_string()))
        .collect::<Vec<_>>()
        .join("\n");
    match mode {
        Mode::Folder => args.extend(["--getexistingdirectory".into(), start]),
        Mode::Save => args.extend(["--getsavefilename".into(), start, filter]),
        Mode::Open => args.extend(["--getopenfilename".into(), start, filter]),
        Mode::OpenMany => args.extend([
            "--getopenfilename".into(),
            start,
            filter,
            "--multiple".into(),
            "--separate-output".into(),
        ]),
    }
    args
}

fn portal_request_path(unique_name: &str, token: &str) -> String {
    let sender: String = unique_name.trim_start_matches(':').replace('.', "_");
    format!("/org/freedesktop/portal/desktop/request/{sender}/{token}")
}

fn portal_file_dialog(d: &super::FileDialog, mode: super::DialogMode, parent_xwin: u64) -> Option<Vec<PathBuf>> {
    use super::dbus::{self, Conn, Msg, MSG_SIGNAL, TYPE_ARRAY, TYPE_DICT_ENTRY, TYPE_STRUCT};
    use super::DialogMode as Mode;

    let conn = Conn::session()?;
    let unique = conn.unique_name()?;
    let seq = PORTAL_SEQ.fetch_add(1, Ordering::Relaxed);
    let token = format!("vitreo_{}_{}", std::process::id(), seq);
    let expected_path = portal_request_path(&unique, &token);
    let match_rule = |path: &str| {
        format!("type='signal',interface='org.freedesktop.portal.Request',member='Response',path='{path}'")
    };
    if !conn.add_match(&match_rule(&expected_path)) {
        return None;
    }

    let method = if mode == Mode::Save { "SaveFile" } else { "OpenFile" };
    let mut call = Msg::method_call(
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.FileChooser",
        method,
    )?;
    let parent = if parent_xwin != 0 { format!("x11:{parent_xwin:x}") } else { String::new() };
    let title = d.title.as_deref().unwrap_or(match mode {
        Mode::Folder => "Select folder",
        Mode::Save => "Save file",
        Mode::Open | Mode::OpenMany => "Open file",
    });
    {
        let mut w = call.write();
        w.str(&parent);
        w.str(title);
        w.container(TYPE_ARRAY, Some("{sv}"), |opts| {
            opts.dict_variant("handle_token", "s", |v| v.str(&token));
            opts.dict_variant("modal", "b", |v| v.bool(true));
            if mode == Mode::OpenMany {
                opts.dict_variant("multiple", "b", |v| v.bool(true));
            }
            if mode == Mode::Folder {
                opts.dict_variant("directory", "b", |v| v.bool(true));
            }
            if let Some(dir) = &d.directory {
                use std::os::unix::ffi::OsStrExt;
                let mut bytes = dir.as_os_str().as_bytes().to_vec();
                bytes.push(0);
                opts.dict_variant("current_folder", "ay", |v| v.byte_array(&bytes));
            }
            if mode == Mode::Save {
                if let Some(name) = &d.file_name {
                    opts.dict_variant("current_name", "s", |v| v.str(name));
                }
            }
            if mode != Mode::Folder && !d.filters.is_empty() {
                opts.dict_variant("filters", "a(sa(us))", |v| {
                    v.container(TYPE_ARRAY, Some("(sa(us))"), |filters| {
                        for (name, exts) in &d.filters {
                            filters.container(TYPE_STRUCT, None, |f| {
                                f.str(name);
                                f.container(TYPE_ARRAY, Some("(us)"), |pats| {
                                    for ext in exts {
                                        pats.container(TYPE_STRUCT, None, |p| {
                                            p.u32(0);
                                            p.str(&format!("*.{ext}"));
                                        });
                                    }
                                });
                            });
                        }
                        filters.container(TYPE_STRUCT, None, |f| {
                            f.str("All files");
                            f.container(TYPE_ARRAY, Some("(us)"), |pats| {
                                pats.container(TYPE_STRUCT, None, |p| {
                                    p.u32(0);
                                    p.str("*");
                                });
                            });
                        });
                    });
                });
            }
        });
    }

    let reply = conn.call(&call, 5000)?;
    let request_path = reply.read().and_then(|mut r| r.string()).unwrap_or_else(|| expected_path.clone());
    if request_path != expected_path {
        let _ = conn.add_match(&match_rule(&request_path));
    }

    while conn.read_write(250) {
        while let Some(msg) = conn.pop_message() {
            if msg.kind() != MSG_SIGNAL
                || msg.interface().as_deref() != Some("org.freedesktop.portal.Request")
                || msg.member().as_deref() != Some("Response")
                || msg.path().as_deref() != Some(request_path.as_str())
            {
                continue;
            }
            let Some(mut r) = msg.read() else { return Some(Vec::new()) };
            let code = r.u32().unwrap_or(1);
            if code != 0 || !r.next() || r.arg_type() != TYPE_ARRAY {
                return Some(Vec::new());
            }
            let mut uris = Vec::new();
            let mut dict = r.recurse();
            while dict.arg_type() == TYPE_DICT_ENTRY {
                let mut entry = dict.recurse();
                if entry.string().as_deref() == Some("uris") && entry.next() && entry.arg_type() == dbus::TYPE_VARIANT {
                    let mut var = entry.recurse();
                    if var.arg_type() == TYPE_ARRAY {
                        let mut arr = var.recurse();
                        while let Some(uri) = arr.string() {
                            uris.push(uri);
                            if !arr.next() {
                                break;
                            }
                        }
                    }
                }
                if !dict.next() {
                    break;
                }
            }
            let ext = (mode == Mode::Save).then(|| d.default_extension()).flatten();
            let paths = super::parse_uri_list(&uris.join("\n"))
                .into_iter()
                .map(|path| match ext {
                    Some(ext) if path.extension().is_none() => path.with_extension(ext),
                    _ => path,
                })
                .collect();
            return Some(paths);
        }
    }
    Some(Vec::new())
}

pub(crate) fn file_dialog(d: &super::FileDialog, mode: super::DialogMode) -> Vec<PathBuf> {
    let parent_xwin = LAST_ACTIVE_XWIN.load(Ordering::Relaxed);
    if let Some(paths) = portal_file_dialog(d, mode, parent_xwin) {
        return paths;
    }
    let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|v| v.to_ascii_uppercase().contains("KDE"));
    let tools: [(&str, fn(&super::FileDialog, super::DialogMode) -> Vec<String>); 2] = if kde {
        [("kdialog", kdialog_args), ("zenity", zenity_args)]
    } else {
        [("zenity", zenity_args), ("kdialog", kdialog_args)]
    };
    for (tool, args) in tools {
        let mut cmd_args = args(d, mode);
        if parent_xwin != 0 {
            if tool == "kdialog" {
                cmd_args.insert(0, parent_xwin.to_string());
                cmd_args.insert(0, "--attach".to_string());
            } else {
                cmd_args.push("--modal".to_string());
            }
        }
        let Ok(out) = Command::new(tool).args(&cmd_args).stderr(Stdio::null()).output() else {
            continue;
        };
        if !out.status.success() {
            return Vec::new();
        }
        let ext = (mode == super::DialogMode::Save).then(|| d.default_extension()).flatten();
        return String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(|line| {
                let path = PathBuf::from(line);
                match ext {
                    Some(ext) if path.extension().is_none() => path.with_extension(ext),
                    _ => path,
                }
            })
            .collect();
    }
    Vec::new()
}

fn clipboard_bytes(mime: Option<&str>) -> Option<Vec<u8>> {
    let wl: Vec<&str> = match mime {
        Some(m) => vec!["--no-newline", "--type", m],
        None => vec!["--no-newline"],
    };
    let xc: Vec<&str> = match mime {
        Some(m) => vec!["-o", "-selection", "clipboard", "-t", m],
        None => vec!["-o", "-selection", "clipboard"],
    };
    for (cmd, args) in [("wl-paste", &wl), ("xclip", &xc)] {
        if let Ok(out) = Command::new(cmd).args(args).stderr(Stdio::null()).output() {
            if out.status.success() && (mime.is_none() || !out.stdout.is_empty()) {
                return Some(out.stdout);
            }
        }
    }
    None
}

/// An image on the clipboard (`image/png`) via X11 selection, `wl-paste`, or `xclip`.
pub fn clipboard_image() -> Option<super::ClipboardImage> {
    let png = if owns_x11_clipboard() {
        CLIPBOARD_DATA.with(|c| c.borrow().png.clone())?
    } else {
        let atoms = ATOMS.get();
        x11_read_selection(&[atoms.image_png])
            .or_else(|| clipboard_bytes(Some("image/png")))
            .or_else(|| CLIPBOARD_DATA.with(|c| c.borrow().png.clone()))?
    };
    let (width, height) = super::png_size(&png)?;
    Some(super::ClipboardImage { width, height, png })
}

/// Files copied in a file manager (`text/uri-list`).
pub fn clipboard_files() -> Vec<PathBuf> {
    let atoms = ATOMS.get();
    x11_read_selection(&[atoms.uri_list])
        .or_else(|| clipboard_bytes(Some("text/uri-list")))
        .map(|bytes| super::parse_uri_list(&String::from_utf8_lossy(&bytes)))
        .unwrap_or_default()
}

/// Raises the window and asks the window manager to activate it (`_NET_ACTIVE_WINDOW`).
pub fn bring_to_front() {
    let Some((native, time)) = WIN.with(|slot| slot.borrow().as_ref().map(|w| (w.native, w.last_time))) else { return };
    let Ok(lib) = x11() else { return };
    let atoms = ATOMS.get();
    unsafe {
        (lib.map_raised)(native.display, native.window);
        if atoms.active_window != 0 {
            let root = (lib.root_window)(native.display, native.screen);
            send_client(
                lib,
                native.display,
                root,
                native.window,
                atoms.active_window,
                [1, time as c_long, 0, 0, 0],
                SUBSTRUCTURE_MASK,
            );
        } else {
            (lib.flush)(native.display);
            request_attention();
        }
    }
}

/// Windows only: X11 has no per-process right to the foreground.
pub fn allow_foreground(_process: u32) {}

/// Asks the window manager to flag the window (`_NET_WM_STATE_DEMANDS_ATTENTION`).
pub fn request_attention() {
    if window_focused() {
        return;
    }
    let Some(native) = WIN.with(|slot| slot.borrow().as_ref().map(|w| w.native)) else { return };
    let Ok(lib) = x11() else { return };
    let atoms = ATOMS.get();
    if atoms.wm_state == 0 {
        return;
    }
    unsafe {
        let root = (lib.root_window)(native.display, native.screen);
        send_client(
            lib,
            native.display,
            root,
            native.window as XWindow,
            atoms.wm_state,
            [1, atoms.attention as c_long, 0, 1, 0],
            (1 << 19) | (1 << 20),
        );
    }
}

/// Whether the current window has keyboard focus.
pub fn window_focused() -> bool {
    WIN.with(|slot| slot.borrow().as_ref().is_some_and(|w| w.focused))
}

/// Runs `f` once in `ms`. [`crate::Timer`] is one that can be taken back.
pub fn after(ms: u32, f: impl FnOnce() + 'static) {
    set_timer(ms, f);
}

pub(crate) fn set_timer(ms: u32, f: impl FnOnce() + 'static) -> usize {
    let id = super::next_timer_id();
    let due = Instant::now() + Duration::from_millis(ms.max(1) as u64);
    TIMERS.with(|t| { t.borrow_mut().insert(id, TimerEntry { due, run: Box::new(f) }); });
    signal_pipe();
    id
}

pub fn every(ms: u32, f: impl Fn() + 'static) -> usize {
    let id = super::next_timer_id();
    let interval = Duration::from_millis(ms.max(1) as u64);
    REPEATERS.with(|r| {
        r.borrow_mut().insert(id, RepeaterEntry { interval, due: Instant::now() + interval, run: Rc::new(f) });
    });
    signal_pipe();
    id
}

pub fn stop(id: usize) {
    // Taken out first: what a closure holds may stop timers of its own as it goes.
    let gone = (REPEATERS.with(|r| r.borrow_mut().remove(&id)), TIMERS.with(|t| t.borrow_mut().remove(&id)));
    drop(gone);
}

fn tone_wav(freq: u32, dur_ms: u32) -> Vec<u8> {
    const RATE: u32 = 44_100;
    let freq = freq.clamp(20, 20_000) as f64;
    let dur_ms = dur_ms.clamp(1, 10_000);
    let samples = (u64::from(RATE) * u64::from(dur_ms) / 1000).max(1) as usize;
    let data_bytes = (samples * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&(RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    let fade = (RATE as usize / 200).min(samples / 2).max(1);
    let step = std::f64::consts::TAU * freq / f64::from(RATE);
    for i in 0..samples {
        let env = if i < fade {
            i as f64 / fade as f64
        } else if i + fade > samples {
            (samples - i) as f64 / fade as f64
        } else {
            1.0
        };
        let sample = ((i as f64 * step).sin() * env * 12_000.0).round() as i16;
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

pub fn beep(freq: u32, dur: u32) {
    if dur == 0 {
        return;
    }
    std::thread::spawn(move || {
        let wav = tone_wav(freq, dur);
        for (cmd, args) in [
            ("pw-play", &["-"][..]),
            ("paplay", &[][..]),
            ("aplay", &["-q", "-"][..]),
        ] {
            if let Ok(mut child) = Command::new(cmd)
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                if let Some(mut stdin) = child.stdin.take() {
                    use std::io::Write;
                    let _ = stdin.write_all(&wav);
                }
                if child.wait().is_ok_and(|s| s.success()) {
                    return;
                }
            }
        }
        if let Ok(lib) = x11() {
            unsafe {
                let dpy = (lib.open_display)(std::ptr::null());
                if !dpy.is_null() {
                    (lib.bell)(dpy, 0);
                    (lib.flush)(dpy);
                    (lib.close_display)(dpy);
                }
            }
        }
    });
}

fn local_tm(ms: i64) -> Tm {
    let secs = ms.div_euclid(1000);
    let mut tm: Tm = unsafe { zeroed() };
    unsafe {
        localtime_r(&secs, &mut tm);
    }
    tm
}

fn format_time_locale(tm: &Tm, fmt: &str) -> Option<String> {
    let c_fmt = CString::new(fmt).ok()?;
    let mut buf = [0u8; 128];
    unsafe {
        let loc = newlocale(LC_TIME_MASK, b"\0".as_ptr().cast(), std::ptr::null_mut());
        if loc.is_null() {
            return None;
        }
        let n = strftime_l(buf.as_mut_ptr().cast(), buf.len(), c_fmt.as_ptr(), tm, loc);
        freelocale(loc);
        (n > 0).then(|| String::from_utf8_lossy(&buf[..n]).into_owned())
    }
}

pub fn local_parts(ms: i64) -> (i32, i32, i32, i32, i32, i32) {
    let tm = local_tm(ms);
    (
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
    )
}

pub fn locale_lang() -> String {
    let val = std::env::var("LC_ALL")
        .or_else(|_| std::env::var("LC_TIME"))
        .or_else(|_| std::env::var("LANG"))
        .unwrap_or_default();
    val.split(['.', '_', '-']).next().unwrap_or("").to_string()
}

pub fn month_day(ms: i64) -> String {
    let tm = local_tm(ms);
    let mut sample: Tm = unsafe { zeroed() };
    sample.tm_year = 126;
    sample.tm_mon = 11;
    sample.tm_mday = 25;
    let day_first = format_time_locale(&sample, "%x").is_some_and(|s| {
        matches!((s.find("25"), s.find("12")), (Some(d), Some(m)) if d < m)
    });
    let fmt = if day_first { "%A, %-d %B" } else { "%A, %B %-d" };
    if let Some(formatted) = format_time_locale(&tm, fmt) {
        return formatted;
    }
    let months = [
        "January", "February", "March", "April", "May", "June",
        "July", "August", "September", "October", "November", "December",
    ];
    let name = months.get(tm.tm_mon.max(0) as usize).copied().unwrap_or("");
    format!("{name} {}", tm.tm_mday)
}

pub fn short_date(ms: i64) -> String {
    let tm = local_tm(ms);
    if let Some(formatted) = format_time_locale(&tm, "%x") {
        return formatted;
    }
    format!("{}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday)
}

pub fn hour12() -> bool {
    let mut sample: Tm = unsafe { zeroed() };
    sample.tm_hour = 13;
    if let Some(formatted) = format_time_locale(&sample, "%X") {
        return !formatted.contains("13");
    }
    locale_lang().eq_ignore_ascii_case("en")
}

static TOLD: Mutex<Option<ColorScheme>> = Mutex::new(None);

const PORTAL: [&str; 5] =
    ["--session", "--dest", "org.freedesktop.portal.Desktop", "--object-path", "/org/freedesktop/portal/desktop"];

/// `GTK_THEME` where the user set it, else what the desktop tells its settings portal.
pub(super) fn color_scheme() -> ColorScheme {
    if let Ok(theme) = std::env::var("GTK_THEME") {
        return if theme.to_ascii_lowercase().contains("dark") { ColorScheme::Dark } else { ColorScheme::Light };
    }
    *TOLD.lock().unwrap().get_or_insert_with(|| {
        let asked = Command::new("gdbus")
            .arg("call")
            .args(PORTAL)
            .args(["--timeout", "1", "--method", "org.freedesktop.portal.Settings.Read"])
            .args(["org.freedesktop.appearance", "color-scheme"])
            .stderr(Stdio::null())
            .output();
        asked.ok().and_then(|out| portal_scheme(&String::from_utf8_lossy(&out.stdout))).unwrap_or(ColorScheme::Light)
    })
}

/// Hears of the desktop going light or dark, until it is dropped.
struct SchemeWatch(Option<Child>);

impl SchemeWatch {
    fn start() -> Self {
        let mut child = Command::new("gdbus")
            .arg("monitor")
            .args(PORTAL)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok();
        if let Some(out) = child.as_mut().and_then(|child| child.stdout.take()) {
            std::thread::spawn(move || {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    if !line.contains("'org.freedesktop.appearance', 'color-scheme'") {
                        continue;
                    }
                    if let Some(scheme) = portal_scheme(&line) {
                        *TOLD.lock().unwrap() = Some(scheme);
                        wake();
                    }
                }
            });
        }
        Self(child)
    }
}

impl Drop for SchemeWatch {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub fn minimize() {
    let Some(native) = WIN.with(|slot| slot.borrow().as_ref().map(|w| w.native)) else { return };
    let Ok(lib) = x11() else { return };
    unsafe {
        (lib.iconify_window)(native.display, native.window, native.screen);
        (lib.flush)(native.display);
    }
}

pub fn is_maximized() -> bool {
    WIN.with(|slot| slot.borrow().as_ref().is_some_and(|w| w.maximized))
}

pub fn toggle_maximize() {
    let Some(native) = WIN.with(|slot| slot.borrow().as_ref().map(|w| w.native)) else { return };
    let Ok(lib) = x11() else { return };
    let atoms = ATOMS.get();
    if atoms.wm_state == 0 || atoms.max_vert == 0 || atoms.max_horz == 0 {
        return;
    }
    unsafe {
        let root = (lib.root_window)(native.display, native.screen);
        send_client(
            lib,
            native.display,
            root,
            native.window,
            atoms.wm_state,
            [NET_WM_STATE_TOGGLE, atoms.max_vert as c_long, atoms.max_horz as c_long, 1, 0],
            SUBSTRUCTURE_MASK,
        );
    }
}

/// X11 has no such setting of its own.
pub(crate) fn double_click_time() -> Duration {
    Duration::from_millis(400)
}

pub fn begin_drag_move() {
    if crate::engine::click_count() == 2 {
        toggle_maximize();
        return;
    }
    let Some((native, mut rx, mut ry)) =
        WIN.with(|slot| slot.borrow().as_ref().map(|w| (w.native, w.root_x, w.root_y)))
    else {
        return;
    };
    let Ok(lib) = x11() else { return };
    unsafe {
        let (mut root_ret, mut child_ret, mut wx, mut wy, mut mask) = (0, 0, 0, 0, 0);
        let (mut qx, mut qy) = (0, 0);
        if (lib.query_pointer)(
            native.display,
            native.window,
            &mut root_ret,
            &mut child_ret,
            &mut qx,
            &mut qy,
            &mut wx,
            &mut wy,
            &mut mask,
        ) != 0
        {
            rx = qx;
            ry = qy;
        }
        start_wm_moveresize(lib, native.display, native.screen, native.window, rx, ry, NET_WM_MOVERESIZE_MOVE);
    }
}

pub fn set_dark_titlebar(dark: bool) {
    OWN_TITLEBAR.set(true);
    paint_titlebar(dark);
}

pub(crate) fn follow_titlebar() {
    if !OWN_TITLEBAR.get() {
        paint_titlebar(super::scheme().get_untracked() == ColorScheme::Dark);
    }
}

fn paint_titlebar(dark: bool) {
    let Some(native) = WIN.with(|slot| slot.borrow().as_ref().map(|w| w.native)) else { return };
    let Ok(lib) = x11() else { return };
    let atoms = ATOMS.get();
    if atoms.gtk_theme_variant == 0 || atoms.utf8_string == 0 {
        return;
    }
    let variant = if dark { b"dark".as_slice() } else { b"light".as_slice() };
    unsafe {
        (lib.change_property)(
            native.display,
            native.window,
            atoms.gtk_theme_variant,
            atoms.utf8_string,
            8,
            0,
            variant.as_ptr(),
            variant.len() as c_int,
        );
        (lib.flush)(native.display);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        aspect_ratio, badge_count, decode_html_bytes, decode_latin1_or_keysym, key_char, keysym_to_vk,
        month_day, net_wm_icon_data, portal_request_path, resize_edge, set_clipboard_image, short_date,
        state_is_maximized, tone_wav, Atoms, KeyHold, KeySym,
    };

    #[test]
    fn keysym_mapping_covers_punctuation_navigation_and_function_keys() {
        assert_eq!(keysym_to_vk(0x0020), Some(0x20)); // Space
        assert_eq!(keysym_to_vk(0xFF09), Some(0x09)); // Tab
        assert_eq!(keysym_to_vk(0xFE20), Some(0x09)); // ISO_Left_Tab
        assert_eq!(keysym_to_vk(0xFF0D), Some(0x0D)); // Return
        assert_eq!(keysym_to_vk(0xFF08), Some(0x08)); // BackSpace
        assert_eq!(keysym_to_vk(0xFFFF), Some(0x2E)); // Delete
        assert_eq!(keysym_to_vk(0xFF1B), Some(0x1B)); // Escape
        assert_eq!(keysym_to_vk(0xFF50), Some(0x24)); // Home
        assert_eq!(keysym_to_vk(0xFF57), Some(0x23)); // End
        assert_eq!(keysym_to_vk(0xFF55), Some(0x21)); // Page_Up
        assert_eq!(keysym_to_vk(0xFF56), Some(0x22)); // Page_Down
        assert_eq!(keysym_to_vk(0xFF51), Some(0x25)); // Left
        assert_eq!(keysym_to_vk(0xFF52), Some(0x26)); // Up
        assert_eq!(keysym_to_vk(0xFF53), Some(0x27)); // Right
        assert_eq!(keysym_to_vk(0xFF54), Some(0x28)); // Down
        assert_eq!(keysym_to_vk(0xFFBE), Some(0x70)); // F1
        assert_eq!(keysym_to_vk(0xFFC9), Some(0x7B)); // F12
        assert_eq!(keysym_to_vk(b',' as _), Some(0xBC));
        assert_eq!(keysym_to_vk(b'.' as _), Some(0xBE));
        assert_eq!(keysym_to_vk(b'/' as _), Some(0xBF));
        assert_eq!(keysym_to_vk(b';' as _), Some(0xBA));
        assert_eq!(keysym_to_vk(b'\'' as _), Some(0xDE));
        assert_eq!(keysym_to_vk(b'[' as _), Some(0xDB));
        assert_eq!(keysym_to_vk(b']' as _), Some(0xDD));
        assert_eq!(keysym_to_vk(b'-' as _), Some(0xBD));
        assert_eq!(keysym_to_vk(b'=' as _), Some(0xBB));
        assert_eq!(keysym_to_vk(b'`' as _), Some(0xC0));
        for (digit, mark) in b")!@#$%^&*(".iter().enumerate() {
            let vk = keysym_to_vk(KeySym::from(*mark));
            assert_eq!(vk.and_then(|vk| key_char(vk, true)), Some(*mark as char), "over {digit}");
        }
        for (sym, c) in (0xFFAA..=0xFFAF).zip("*+,-./".chars()).chain((0xFFB0..=0xFFB9).zip('0'..='9')) {
            assert_eq!(keysym_to_vk(sym).and_then(|vk| key_char(vk, false)), Some(c));
        }
        assert_eq!(keysym_to_vk(b'\\' as _), Some(0xDC));
    }

    #[test]
    fn frameless_resize_edges_map_to_ewmh_directions_and_cursors() {
        use crate::Cursor;
        assert_eq!(resize_edge(0, 0, 200, 100), Some((0, Cursor::NwseResize)));
        assert_eq!(resize_edge(100, 2, 200, 100), Some((1, Cursor::NsResize)));
        assert_eq!(resize_edge(198, 2, 200, 100), Some((2, Cursor::NeswResize)));
        assert_eq!(resize_edge(198, 50, 200, 100), Some((3, Cursor::EwResize)));
        assert_eq!(resize_edge(199, 99, 200, 100), Some((4, Cursor::NwseResize)));
        assert_eq!(resize_edge(100, 99, 200, 100), Some((5, Cursor::NsResize)));
        assert_eq!(resize_edge(2, 99, 200, 100), Some((6, Cursor::NeswResize)));
        assert_eq!(resize_edge(2, 50, 200, 100), Some((7, Cursor::EwResize)));
        assert_eq!(resize_edge(50, 50, 200, 100), None);
    }

    #[test]
    fn aspect_ratio_reduces_and_rejects_invalid_values() {
        assert_eq!(aspect_ratio(1.5), Some((3, 2)));
        assert_eq!(aspect_ratio(16.0 / 9.0), Some((8889, 5000)));
        assert_eq!(aspect_ratio(0.0), None);
        assert_eq!(aspect_ratio(-1.0), None);
        assert_eq!(aspect_ratio(f32::NAN), None);
        assert_eq!(aspect_ratio(f32::INFINITY), None);
    }

    #[test]
    fn maximized_requires_both_horizontal_and_vertical_ewmh_states() {
        let atoms = Atoms { max_vert: 10, max_horz: 11, ..Atoms::default() };
        assert!(!state_is_maximized(&[], &atoms));
        assert!(!state_is_maximized(&[10], &atoms));
        assert!(!state_is_maximized(&[11], &atoms));
        assert!(state_is_maximized(&[99, 10, 11], &atoms));
    }

    #[test]
    fn key_hold_detects_repeats_and_clears_on_release_or_focus_loss() {
        let mut hold = KeyHold::default();
        assert!(!hold.press(38));
        assert!(hold.press(38));
        assert!(!hold.press(200));
        assert!(hold.press(200));
        hold.release(38);
        assert!(!hold.press(38));
        hold.clear();
        assert!(!hold.press(200));
    }

    #[test]
    fn latin1_and_unicode_keysyms_decode_non_ascii_characters() {
        assert_eq!(decode_latin1_or_keysym(b"a", b'a' as _), "a");
        assert_eq!(decode_latin1_or_keysym(&[0xE9], 0x00E9), "é");
        assert_eq!(decode_latin1_or_keysym(&[0xE7], 0x00E7), "ç");
        assert_eq!(decode_latin1_or_keysym(&[], 0x0100_03B1), "α");
        assert_eq!(decode_latin1_or_keysym(&[], 0x0100_20AC), "€");
        assert_eq!(decode_latin1_or_keysym(&[], 0xFF0D), "");
    }

    #[test]
    fn html_clipboard_decodes_utf8_and_utf16_with_bom() {
        assert_eq!(decode_html_bytes(b"<b>hi</b>\0"), Some("<b>hi</b>".to_string()));
        let mut utf16_le = vec![0xFF, 0xFE];
        for u in "<i>ok</i>".encode_utf16() {
            utf16_le.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_html_bytes(&utf16_le), Some("<i>ok</i>".to_string()));
        assert_eq!(decode_html_bytes(&[]), None);
    }

    #[test]
    #[should_panic(expected = "buffer size mismatch")]
    fn clipboard_image_panics_on_mismatched_dimensions() {
        set_clipboard_image(2, 2, &[0; 4]);
    }

    #[test]
    fn tone_wav_writes_valid_pcm_header_and_length() {
        let wav = tone_wav(440, 100);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..16], b"WAVEfmt ");
        assert_eq!(&wav[36..40], b"data");
        let data_len = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
        assert_eq!(wav.len(), 44 + data_len);
        assert_eq!(data_len, 4410 * 2);
    }

    #[test]
    fn net_wm_icon_unpremultiplies_and_prefixes_dimensions() {
        let icon = net_wm_icon_data(&[0x8040_2000, 0x0000_0000], 1);
        assert_eq!(icon[0], 1);
        assert_eq!(icon[1], 1);
        assert_eq!(icon[2] >> 24, 0x80);
        assert_eq!((icon[2] >> 16) & 0xFF, (0x40 * 255 / 0x80) as _);
        assert_eq!(icon[3], 0);
        assert_eq!(badge_count("12"), Some(12));
        assert_eq!(badge_count("99+"), Some(99));
        assert_eq!(badge_count("!"), None);
    }

    #[test]
    fn portal_request_path_sanitizes_bus_unique_name() {
        assert_eq!(
            portal_request_path(":1.42", "vitreo_1_1"),
            "/org/freedesktop/portal/desktop/request/1_42/vitreo_1_1"
        );
    }

    #[test]
    fn locale_date_formatting_produces_non_empty_strings() {
        let christmas_2026 = 1_798_200_000_000;
        let md = month_day(christmas_2026);
        let sd = short_date(christmas_2026);
        assert!(!md.is_empty() && md.contains("25"), "month_day={md}");
        assert!(!sd.is_empty(), "short_date={sd}");
    }
}

/// Scales window rendering by `scale` while keeping layout coordinates unchanged.
pub fn set_text_scale(scale: f32) {
    crate::text::set_scale(scale);
}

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

fn all_window_ids() -> Vec<u64> {
    let mut ids: Vec<u64> = WINDOWS.with(|w| w.borrow().keys().map(|&k| k as u64).collect());
    ids.sort_unstable();
    ids
}

fn in_window<R>(xwin: isize, f: impl FnOnce() -> R) -> Option<R> {
    let state = WINDOWS.with(|windows| windows.try_borrow().ok()?.get(&xwin).cloned())?;
    enter(&state, || crate::fault::caught(f))
}

fn window_title_of(xwin: u64) -> Option<String> {
    in_window(xwin as isize, || {
        WIN.with(|slot| {
            slot.borrow()
                .as_ref()
                .map(|w| w.debug_title.clone())
                .filter(|t| !t.is_empty())
        })
        .or_else(|| OPTIONS.with(|o| o.borrow().as_ref().map(|w| w.title.clone())))
        .unwrap_or_default()
    })
}

fn window_screen_origin(xwin: u64) -> (i32, i32) {
    in_window(xwin as isize, || {
        let Some(native) = current_native() else { return (0, 0) };
        let Ok(lib) = x11() else { return (0, 0) };
        let (mut x, mut y, mut child) = (0, 0, 0);
        unsafe {
            let root = (lib.root_window)(native.display, native.screen);
            (lib.translate_coordinates)(native.display, native.window, root, 0, 0, &mut x, &mut y, &mut child);
        }
        (x, y)
    })
    .unwrap_or((0, 0))
}

fn net_wm_icon_data(px: &[u32], side: i32) -> Vec<c_ulong> {
    let mut out = Vec::with_capacity(2 + px.len());
    out.push(side as c_ulong);
    out.push(side as c_ulong);
    for &p in px {
        let a = p >> 24;
        let up = |c: u32| if a == 0 { 0 } else { ((c & 0xFF) * 255 / a).min(255) };
        let argb = (a << 24) | (up(p >> 16) << 16) | (up(p >> 8) << 8) | up(p);
        out.push(argb as c_ulong);
    }
    out
}

fn badge_count(text: &str) -> Option<i64> {
    let trimmed = text.trim().trim_end_matches('+');
    trimmed.parse::<i64>().ok().filter(|&n| n >= 0)
}

fn emit_launcher_badge(count: Option<i64>, visible: bool, urgent: bool) {
    let app_id = std::env::var("VITREO_APP_ID").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "vitreo".to_string())
    });
    let app_uri = if app_id.starts_with("application://") {
        app_id
    } else if app_id.ends_with(".desktop") {
        format!("application://{app_id}")
    } else {
        format!("application://{app_id}.desktop")
    };
    std::thread::spawn(move || {
        use super::dbus::{Conn, Msg, TYPE_ARRAY};
        let Some(conn) = Conn::session() else { return };
        let Some(mut sig) = Msg::signal("/com/canonical/unity/launcherentry/1", "com.canonical.Unity.LauncherEntry", "Update") else {
            return;
        };
        {
            let mut w = sig.write();
            w.str(&app_uri);
            w.container(TYPE_ARRAY, Some("{sv}"), |props| {
                if let Some(n) = count {
                    props.dict_variant("count", "x", |v| v.i64(n));
                }
                props.dict_variant("count-visible", "b", |v| v.bool(visible));
                props.dict_variant("urgent", "b", |v| v.bool(urgent));
            });
        }
        conn.send(&sig);
        conn.flush();
    });
}

pub fn set_badge(badge: Option<super::Badge<'_>>) {
    let states: Vec<Rc<State>> = WINDOWS.with(|w| w.borrow().values().cloned().collect());
    if let Ok(lib) = x11() {
        let atoms = ATOMS.get();
        if atoms.wm_icon != 0 {
            let icon = badge.as_ref().map(|b| net_wm_icon_data(&super::badge_pixels(b), super::BADGE_SIDE));
            for state in &states {
                enter(state, || {
                    let Some(native) = current_native() else { return };
                    unsafe {
                        match &icon {
                            Some(data) => {
                                (lib.change_property)(
                                    native.display,
                                    native.window,
                                    atoms.wm_icon,
                                    XA_CARDINAL,
                                    32,
                                    0,
                                    data.as_ptr().cast(),
                                    data.len() as c_int,
                                );
                            }
                            None => {
                                (lib.delete_property)(native.display, native.window, atoms.wm_icon);
                            }
                        }
                        (lib.flush)(native.display);
                    }
                });
            }
        }
    }
    match badge {
        Some(badge) => {
            let count = badge_count(badge.text);
            emit_launcher_badge(count, count.is_some(), count.is_none());
        }
        None => emit_launcher_badge(None, false, false),
    }
}

pub(crate) fn close_window(handle: isize) {
    let state = WINDOWS.with(|windows| windows.borrow().get(&handle).cloned());
    if let Some(state) = state {
        enter(&state, || CLOSING.set(true));
        signal_pipe();
    }
}

pub(crate) fn fit_window(handle: isize, aspect: f32) {
    if !aspect.is_finite() || aspect <= 0.0 {
        return;
    }
    let Some(state) = WINDOWS.with(|windows| windows.borrow().get(&handle).cloned()) else { return };
    let Ok(lib) = x11() else { return };
    enter(&state, || {
        let Some((native, w, h)) = WIN.with(|slot| slot.borrow().as_ref().map(|w| (w.native, w.w, w.h))) else { return };
        OPTIONS.with(|options| {
            let options = options.borrow();
            let Some(window) = options.as_ref() else { return };
            let min = window.min_size.unwrap_or([1, 1]);
            let next = crate::window::same_area([w.max(1) as u32, h.max(1) as u32], aspect, min);
            unsafe {
                apply_size_hints(lib, native.display, native.window, window, w, h, Some(aspect));
                if next[0] as i32 != w || next[1] as i32 != h {
                    (lib.resize_window)(native.display, native.window, next[0], next[1]);
                }
                (lib.flush)(native.display);
            }
        });
    });
}
