//! Lazy UI Automation provider; DLLs load only on the first WM_GETOBJECT.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use super::{external, layout_point, wide, HWND, POINT};
use crate::access::{Node, Role, Tree};
use crate::com::{Guid, IID_IUNKNOWN};
use crate::window::Scoped;

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(name: *const u16, file: isize, flags: u32) -> isize;
    fn GetProcAddress(module: isize, name: *const u8) -> *const c_void;
    fn GetCurrentThreadId() -> u32;
}

#[link(name = "user32")]
extern "system" {
    fn ClientToScreen(hwnd: HWND, at: *mut POINT) -> i32;
    fn ScreenToClient(hwnd: HWND, at: *mut POINT) -> i32;
}

type Out = *mut *mut c_void;

#[derive(Clone, Copy)]
pub(super) struct Uia {
    pub listening: unsafe extern "system" fn() -> i32,
    host: unsafe extern "system" fn(HWND, Out) -> i32,
    give: unsafe extern "system" fn(HWND, usize, isize, *mut c_void) -> isize,
    pub notify: unsafe extern "system" fn(*mut c_void, i32, i32, *mut u16, *mut u16) -> i32,
    raise: unsafe extern "system" fn(*mut c_void, i32) -> i32,
    pub text: unsafe extern "system" fn(*const u16) -> *mut u16,
    pub free: unsafe extern "system" fn(*mut u16),
    list: unsafe extern "system" fn(u16, i32, u32) -> *mut c_void,
    put: unsafe extern "system" fn(*mut c_void, *const i32, *const c_void) -> i32,
}

pub(super) fn uia() -> Option<Uia> {
    thread_local! {
        static LOADED: Cell<Option<Option<Uia>>> = const { Cell::new(None) };
    }
    if let Some(known) = LOADED.get() {
        return known;
    }
    unsafe fn open(name: &str) -> isize {
        const SYSTEM32: u32 = 0x800;
        LoadLibraryExW(wide(name).as_ptr(), 0, SYSTEM32)
    }
    unsafe fn find<F: Copy>(module: isize, name: &[u8]) -> Option<F> {
        let at = (module != 0).then(|| GetProcAddress(module, name.as_ptr()))?;
        (!at.is_null()).then(|| std::mem::transmute_copy(&at))
    }
    let load = || unsafe {
        let (core, ole) = (open("uiautomationcore.dll"), open("oleaut32.dll"));
        Some(Uia {
            listening: find(core, b"UiaClientsAreListening\0")?,
            host: find(core, b"UiaHostProviderFromHwnd\0")?,
            give: find(core, b"UiaReturnRawElementProvider\0")?,
            notify: find(core, b"UiaRaiseNotificationEvent\0")?,
            raise: find(core, b"UiaRaiseAutomationEvent\0")?,
            text: find(ole, b"SysAllocString\0")?,
            free: find(ole, b"SysFreeString\0")?,
            list: find(ole, b"SafeArrayCreateVector\0")?,
            put: find(ole, b"SafeArrayPutElement\0")?,
        })
    };
    let loaded = load();
    LOADED.set(Some(loaded));
    loaded
}

#[derive(Default)]
pub(crate) struct WindowState {
    asked: Cell<bool>,
    tree: RefCell<Option<Kept>>,
    focus: RefCell<Option<String>>,
}

struct Kept {
    tree: Rc<Tree>,
    epoch: u64,
    made: Instant,
}

const ASKED: Scoped<Cell<bool>> = Scoped::new(|w| &w.access.asked);
const KEPT: Scoped<RefCell<Option<Kept>>> = Scoped::new(|w| &w.access.tree);
const FOCUS: Scoped<RefCell<Option<String>>> = Scoped::new(|w| &w.access.focus);

// Cache the accessibility snapshot briefly across sequential UIA tree-walk calls.
const KEEP: Duration = Duration::from_millis(100);

fn tree() -> Option<Rc<Tree>> {
    let epoch = crate::engine::epoch();
    let known = KEPT.with(|k| k.borrow().as_ref().filter(|k| k.epoch == epoch && k.made.elapsed() < KEEP).map(|k| k.tree.clone()));
    if known.is_some() {
        return known;
    }
    let tree = Rc::new(crate::access::tree(&super::super::root()?, super::size()));
    KEPT.set(Some(Kept { tree: tree.clone(), epoch, made: Instant::now() }));
    Some(tree)
}

pub(crate) fn tell_focus() {
    if !ASKED.get() {
        return;
    }
    if KEPT.with(|k| k.borrow().as_ref().is_some_and(|k| k.made.elapsed() >= KEEP)) {
        KEPT.set(None);
    }
    let now = crate::element::focus_key();
    if FOCUS.with(|f| *f.borrow() == now) {
        return;
    }
    FOCUS.set(now);
    let hwnd = super::handle();
    super::super::defer(move || {
        let Some(uia) = uia() else { return };
        let id = super::windows::in_window(hwnd, || tree().and_then(|t| focused(&t).map(|i| t.nodes[i].id))).flatten();
        const FOCUS_CHANGED: i32 = 20005;
        if let Some(id) = id {
            unsafe {
                let made = provider(uia, hwnd, id);
                (uia.raise)(made.cast(), FOCUS_CHANGED);
                release::<0>(made.cast());
            }
        }
    });
}

fn focused(tree: &Tree) -> Option<usize> {
    let key = crate::element::focus_key()?;
    tree.nodes.iter().position(|n| n.focus_key().as_deref() == Some(&*key))
}

// Multi-interface COM layout: interface K is a pointer to `tables[K]` (offset K words).
#[repr(C)]
pub(super) struct Provider {
    tables: [*const c_void; 9],
    refs: AtomicU32,
    thread: u32,
    hwnd: HWND,
    /// The element, by its address; 0 is the window.
    id: usize,
    uia: Uia,
}

const FRAGMENT: usize = 1;
const FRAGMENT_ROOT: usize = 2;
const INVOKE: usize = 3;
const VALUE: usize = 4;
const TOGGLE: usize = 5;
const SELECTION_ITEM: usize = 6;
const EXPAND: usize = 7;
const RANGE: usize = 8;

const IIDS: [Guid; 9] = [
    Guid::new(0xD6DD68D1, 0x86FD, 0x4332, [0x86, 0x66, 0x9A, 0xBE, 0xDE, 0xA2, 0xD2, 0x4C]),
    Guid::new(0xF7063DA8, 0x8359, 0x439C, [0x92, 0x97, 0xBB, 0xC5, 0x29, 0x9A, 0x7D, 0x87]),
    Guid::new(0x620CE2A5, 0xAB8F, 0x40A9, [0x86, 0xCB, 0xDE, 0x3C, 0x75, 0x59, 0x9B, 0x58]),
    Guid::new(0x54FCB24B, 0xE18E, 0x47A2, [0xB4, 0xD3, 0xEC, 0xCB, 0xE7, 0x75, 0x99, 0xA2]),
    Guid::new(0xC7935180, 0x6FB3, 0x4201, [0xB1, 0x74, 0x7D, 0xF7, 0x3A, 0xDB, 0xF6, 0x4A]),
    Guid::new(0x56D00BD0, 0xC4F4, 0x433C, [0xA8, 0x36, 0x1A, 0x52, 0xA5, 0x7E, 0x08, 0x92]),
    Guid::new(0x2ACAD808, 0xB2D4, 0x452D, [0xA4, 0x07, 0x91, 0xFF, 0x1A, 0xD1, 0x67, 0xB2]),
    Guid::new(0xD847D3A5, 0xCAB0, 0x4A98, [0x8C, 0x32, 0xEC, 0xB4, 0x5C, 0x59, 0xAD, 0x24]),
    Guid::new(0x36DC7AEF, 0x33E6, 0x4691, [0xAF, 0xE1, 0x2B, 0xE7, 0x27, 0x4B, 0x3D, 0x33]),
];

const NO_INTERFACE: i32 = 0x8000_4002u32 as i32;
const GONE: i32 = 0x8004_0201u32 as i32;
const INVALID: i32 = 0x8007_0057u32 as i32;

macro_rules! table {
    ($name:ident, $k:expr, $len:expr, $($method:expr),+) => {
        static $name: Methods<$len> = Methods([query::<{ $k }> as *const c_void, add::<{ $k }> as *const c_void, release::<{ $k }> as *const c_void, $($method as *const c_void),+]);
    };
}

struct Methods<const N: usize>([*const c_void; N]);
// SAFETY: addresses of functions.
unsafe impl<const N: usize> Sync for Methods<N> {}

table!(SIMPLE_TABLE, 0, 7, options, pattern, property, host);
table!(FRAGMENT_TABLE, FRAGMENT, 9, navigate, runtime_id, bounds, embedded, set_focus, fragment_root);
table!(ROOT_TABLE, FRAGMENT_ROOT, 5, at_point, focus);
table!(INVOKE_TABLE, INVOKE, 4, act::<INVOKE>);
table!(VALUE_TABLE, VALUE, 6, set_value, value, value_read_only);
table!(TOGGLE_TABLE, TOGGLE, 5, act::<TOGGLE>, toggle_state);
table!(SELECTION_TABLE, SELECTION_ITEM, 8, act::<SELECTION_ITEM>, act::<SELECTION_ITEM>, refuse, is_selected, container);
table!(EXPAND_TABLE, EXPAND, 6, expand::<true>, expand::<false>, expand_state);
table!(RANGE_TABLE, RANGE, 10, set_range, range::<0>, range_read_only, range::<1>, range::<2>, range::<3>, range::<3>);

pub(super) fn provider(uia: Uia, hwnd: HWND, id: usize) -> *mut Provider {
    let tables = [
        SIMPLE_TABLE.0.as_ptr().cast(),
        FRAGMENT_TABLE.0.as_ptr().cast(),
        ROOT_TABLE.0.as_ptr().cast(),
        INVOKE_TABLE.0.as_ptr().cast(),
        VALUE_TABLE.0.as_ptr().cast(),
        TOGGLE_TABLE.0.as_ptr().cast(),
        SELECTION_TABLE.0.as_ptr().cast(),
        EXPAND_TABLE.0.as_ptr().cast(),
        RANGE_TABLE.0.as_ptr().cast(),
    ];
    Box::into_raw(Box::new(Provider { tables, refs: AtomicU32::new(1), thread: unsafe { GetCurrentThreadId() }, hwnd, id, uia }))
}

unsafe fn of<const K: usize>(this: *mut c_void) -> *mut Provider {
    this.cast::<usize>().sub(K).cast()
}

unsafe fn face(p: *mut Provider, k: usize) -> *mut c_void {
    p.cast::<usize>().add(k).cast()
}

unsafe extern "system" fn query<const K: usize>(this: *mut c_void, iid: *const Guid, out: Out) -> i32 {
    let p = of::<K>(this);
    let found = if *iid == IID_IUNKNOWN { Some(0) } else { IIDS.iter().position(|known| known == &*iid) };
    match found.filter(|&k| k != FRAGMENT_ROOT || (*p).id == 0) {
        Some(k) => {
            (*p).refs.fetch_add(1, Ordering::Relaxed);
            *out = face(p, k);
            0
        }
        None => {
            *out = std::ptr::null_mut();
            NO_INTERFACE
        }
    }
}

unsafe extern "system" fn add<const K: usize>(this: *mut c_void) -> u32 {
    (*of::<K>(this)).refs.fetch_add(1, Ordering::Relaxed) + 1
}

pub(super) unsafe extern "system" fn release<const K: usize>(this: *mut c_void) -> u32 {
    let p = of::<K>(this);
    let left = (*p).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        drop(Box::from_raw(p));
    }
    left
}

unsafe fn inside(p: *mut Provider, f: impl FnOnce(&Provider, &Tree) -> i32) -> i32 {
    let p = &*p;
    if GetCurrentThreadId() != p.thread {
        return GONE;
    }
    super::windows::in_window(p.hwnd, || if external::busy() { None } else { tree() }.map(|tree| f(p, &tree))).flatten().unwrap_or(GONE)
}

unsafe fn with(p: *mut Provider, f: impl FnOnce(&Provider, &Tree, usize) -> i32) -> i32 {
    inside(p, |p, tree| match tree.nodes.iter().position(|n| n.id == p.id) {
        Some(at) => f(p, tree, at),
        None => GONE,
    })
}

unsafe fn node(p: *mut Provider, f: impl FnOnce(&Node) -> i32) -> i32 {
    with(p, |_, tree, at| f(&tree.nodes[at]))
}

/// Does `f` to the element after the call was answered: it may open a dialog and stay there.
unsafe fn later(p: *mut Provider, f: impl FnOnce(&Node) + 'static) -> i32 {
    let (hwnd, id) = ((*p).hwnd, (*p).id);
    node(p, |_| {
        super::super::defer(move || {
            super::windows::in_window(hwnd, || {
                if let Some(tree) = tree() {
                    if let Some(node) = tree.nodes.iter().find(|n| n.id == id) {
                        f(node);
                    }
                }
                KEPT.set(None);
                crate::engine::update_frame();
            });
        });
        0
    })
}

unsafe extern "system" fn options(_this: *mut c_void, out: *mut i32) -> i32 {
    const SERVER_SIDE: i32 = 0x1;
    const USE_COM_THREADING: i32 = 0x20;
    *out = SERVER_SIDE | USE_COM_THREADING;
    0
}

unsafe extern "system" fn host(this: *mut c_void, out: Out) -> i32 {
    *out = std::ptr::null_mut();
    let p = &*of::<0>(this);
    if p.id == 0 { (p.uia.host)(p.hwnd, out) } else { 0 }
}

fn patterns(node: &Node) -> [bool; 9] {
    let mut has = [false; 9];
    let chosen = matches!(node.role, Role::Radio | Role::Tab | Role::ListItem | Role::MenuItem);
    let checked = node.checked().is_some();
    has[VALUE] = node.role == Role::Edit;
    has[RANGE] = node.range().is_some();
    has[EXPAND] = node.expanded().is_some();
    has[TOGGLE] = checked && !chosen;
    has[SELECTION_ITEM] = checked && chosen;
    has[INVOKE] = node.pressable() && !has[TOGGLE] && !has[SELECTION_ITEM] && !has[VALUE];
    has
}

unsafe extern "system" fn pattern(this: *mut c_void, id: i32, out: Out) -> i32 {
    *out = std::ptr::null_mut();
    let k = match id {
        10000 => INVOKE,
        10002 => VALUE,
        10003 => RANGE,
        10005 => EXPAND,
        10010 => SELECTION_ITEM,
        10015 => TOGGLE,
        _ => return 0,
    };
    let p = of::<0>(this);
    if (*p).id == 0 {
        return 0;
    }
    node(p, |n| {
        if patterns(n)[k] {
            (*p).refs.fetch_add(1, Ordering::Relaxed);
            *out = face(p, k);
        }
        0
    })
}

fn control_type(role: Role) -> i32 {
    match role {
        Role::Button | Role::Switch => 50000,
        Role::CheckBox => 50002,
        Role::ComboBox => 50003,
        Role::Edit => 50004,
        Role::Link => 50005,
        Role::Image => 50006,
        Role::ListItem => 50007,
        Role::List => 50008,
        Role::Menu => 50009,
        Role::MenuItem => 50011,
        Role::Progress => 50012,
        Role::Radio => 50013,
        Role::Slider => 50015,
        Role::Status => 50017,
        Role::TabList => 50018,
        Role::Tab => 50019,
        Role::Text | Role::Heading => 50020,
        Role::Dialog => 50032,
        Role::Group | Role::Hidden => 50026,
    }
}

enum Said {
    Text(String),
    Flag(bool),
    Number(i32),
}

fn property_of(tree: &Tree, at: usize, id: i32) -> Option<Said> {
    let n = &tree.nodes[at];
    let text = |text: String| Some(text).filter(|t| !t.is_empty()).map(Said::Text);
    match id {
        30003 => Some(Said::Number(control_type(n.role))),
        30005 => Some(Said::Text(n.name())),
        30008 => Some(Said::Flag(focused(tree) == Some(at))),
        30009 => Some(Said::Flag(n.focus_key().is_some())),
        30010 => Some(Said::Flag(!n.is_disabled())),
        30013 => text(n.help()),
        30016 | 30017 => Some(Said::Flag(true)),
        30019 => Some(Said::Flag(n.is_masked())),
        30022 => Some(Said::Flag(n.rect.w == 0)),
        30173 => (n.role == Role::Heading).then_some(Said::Number(80052)),
        30174 => Some(Said::Flag(n.role == Role::Dialog)),
        _ => None,
    }
}

// Writes a COM VARIANT ([vt, value, 0]); VT_EMPTY (all zeros) delegates to the default provider.
unsafe extern "system" fn property(this: *mut c_void, id: i32, out: *mut [u64; 3]) -> i32 {
    out.write_unaligned([0; 3]);
    let p = of::<0>(this);
    if (*p).id == 0 {
        return 0;
    }
    with(p, |p, tree, at| {
        const I4: u64 = 3;
        const BSTR: u64 = 8;
        const BOOL: u64 = 11;
        let made = match property_of(tree, at, id) {
            Some(Said::Text(text)) => [BSTR, (p.uia.text)(wide(&text).as_ptr()) as u64, 0],
            Some(Said::Flag(on)) => [BOOL, if on { 0xFFFF } else { 0 }, 0],
            Some(Said::Number(n)) => [I4, n as u32 as u64, 0],
            None => return 0,
        };
        out.write_unaligned(made);
        0
    })
}

fn neighbor(tree: &Tree, from: Option<usize>, direction: i32) -> Option<Option<usize>> {
    let children = |of: Option<usize>| of.map_or(&tree.top, |i| &tree.nodes[i].children);
    let beside = |step: isize| {
        let siblings = children(tree.nodes[from?].parent);
        let at = siblings.iter().position(|&i| Some(i) == from)?;
        siblings.get(at.checked_add_signed(step)?).map(|&i| Some(i))
    };
    match direction {
        0 => from.map(|i| tree.nodes[i].parent),
        1 => beside(1),
        2 => beside(-1),
        3 => children(from).first().map(|&i| Some(i)),
        _ => children(from).last().map(|&i| Some(i)),
    }
}

unsafe extern "system" fn navigate(this: *mut c_void, direction: i32, out: Out) -> i32 {
    *out = std::ptr::null_mut();
    inside(of::<FRAGMENT>(this), |p, tree| {
        let from = match p.id {
            0 => None,
            id => match tree.nodes.iter().position(|n| n.id == id) {
                Some(at) => Some(at),
                None => return GONE,
            },
        };
        if let Some(to) = neighbor(tree, from, direction) {
            *out = face(provider(p.uia, p.hwnd, to.map_or(0, |i| tree.nodes[i].id)), FRAGMENT);
        }
        0
    })
}

unsafe extern "system" fn runtime_id(this: *mut c_void, out: Out) -> i32 {
    *out = std::ptr::null_mut();
    let p = &*of::<FRAGMENT>(this);
    // The system numbers the window itself.
    if p.id == 0 {
        return 0;
    }
    const APPEND: i32 = 3;
    const I4: u16 = 3;
    let list = (p.uia.list)(I4, 0, 3);
    for (i, part) in [APPEND, p.id as u32 as i32, (p.id as u64 >> 32) as i32].iter().enumerate() {
        (p.uia.put)(list, &(i as i32), (part as *const i32).cast());
    }
    *out = list;
    0
}

unsafe extern "system" fn bounds(this: *mut c_void, out: *mut [f64; 4]) -> i32 {
    out.write([0.0; 4]);
    let p = of::<FRAGMENT>(this);
    // The system knows where the window is.
    if (*p).id == 0 {
        return 0;
    }
    with(p, |p, tree, at| {
        let r = crate::render::record::on_screen(tree.nodes[at].rect);
        if r.w > 0 && r.h > 0 {
            let mut at = POINT { x: r.x, y: r.y };
            ClientToScreen(p.hwnd, &mut at);
            out.write([at.x as f64, at.y as f64, r.w as f64, r.h as f64]);
        }
        0
    })
}

unsafe extern "system" fn embedded(_this: *mut c_void, out: Out) -> i32 {
    *out = std::ptr::null_mut();
    0
}

unsafe extern "system" fn set_focus(this: *mut c_void) -> i32 {
    let p = of::<FRAGMENT>(this);
    if (*p).id == 0 {
        return 0;
    }
    later(p, |node| {
        if let Some(key) = node.focus_key() {
            crate::element::note_modality(true);
            crate::element::focus(&key);
        }
    })
}

unsafe extern "system" fn fragment_root(this: *mut c_void, out: Out) -> i32 {
    let p = &*of::<FRAGMENT>(this);
    *out = face(provider(p.uia, p.hwnd, 0), FRAGMENT_ROOT);
    0
}

unsafe extern "system" fn at_point(this: *mut c_void, x: f64, y: f64, out: Out) -> i32 {
    *out = std::ptr::null_mut();
    inside(of::<FRAGMENT_ROOT>(this), |p, tree| {
        let mut at = POINT { x: x as i32, y: y as i32 };
        ScreenToClient(p.hwnd, &mut at);
        let (x, y) = layout_point(at.x, at.y);
        if let Some(node) = tree.nodes.iter().rev().find(|n| n.rect.contains(x, y)) {
            *out = face(provider(p.uia, p.hwnd, node.id), FRAGMENT);
        }
        0
    })
}

unsafe extern "system" fn focus(this: *mut c_void, out: Out) -> i32 {
    *out = std::ptr::null_mut();
    inside(of::<FRAGMENT_ROOT>(this), |p, tree| {
        if let Some(at) = focused(tree) {
            *out = face(provider(p.uia, p.hwnd, tree.nodes[at].id), FRAGMENT);
        }
        0
    })
}

unsafe extern "system" fn act<const K: usize>(this: *mut c_void) -> i32 {
    later(of::<K>(this), Node::press)
}

unsafe extern "system" fn refuse(_this: *mut c_void) -> i32 {
    INVALID
}

unsafe extern "system" fn set_value(this: *mut c_void, text: *const u16) -> i32 {
    let text = crate::com::from_wide(text);
    later(of::<VALUE>(this), move |node| node.set_value(&text))
}

unsafe extern "system" fn value(this: *mut c_void, out: *mut *mut u16) -> i32 {
    *out = std::ptr::null_mut();
    let p = of::<VALUE>(this);
    node(p, |n| {
        *out = ((*p).uia.text)(wide(&n.value().unwrap_or_default()).as_ptr());
        0
    })
}

unsafe extern "system" fn value_read_only(this: *mut c_void, out: *mut i32) -> i32 {
    node(of::<VALUE>(this), |n| {
        *out = n.is_disabled() as i32;
        0
    })
}

unsafe extern "system" fn toggle_state(this: *mut c_void, out: *mut i32) -> i32 {
    node(of::<TOGGLE>(this), |n| {
        *out = (n.checked() == Some(true)) as i32;
        0
    })
}

unsafe extern "system" fn is_selected(this: *mut c_void, out: *mut i32) -> i32 {
    node(of::<SELECTION_ITEM>(this), |n| {
        *out = (n.checked() == Some(true)) as i32;
        0
    })
}

unsafe extern "system" fn container(_this: *mut c_void, out: Out) -> i32 {
    *out = std::ptr::null_mut();
    0
}

unsafe extern "system" fn expand<const OPEN: bool>(this: *mut c_void) -> i32 {
    later(of::<EXPAND>(this), |node| {
        if node.expanded() == Some(!OPEN) {
            node.press();
        }
    })
}

unsafe extern "system" fn expand_state(this: *mut c_void, out: *mut i32) -> i32 {
    node(of::<EXPAND>(this), |n| {
        *out = (n.expanded() == Some(true)) as i32;
        0
    })
}

unsafe extern "system" fn set_range(this: *mut c_void, to: f64) -> i32 {
    later(of::<RANGE>(this), move |node| node.slide_to(to.round() as i32))
}

/// The value, the most, the least or the step.
unsafe extern "system" fn range<const WHAT: usize>(this: *mut c_void, out: *mut f64) -> i32 {
    node(of::<RANGE>(this), |n| {
        let (value, min, max) = n.range().unwrap_or_default();
        *out = [value, max, min, 1][WHAT] as f64;
        0
    })
}

unsafe extern "system" fn range_read_only(_this: *mut c_void, out: *mut i32) -> i32 {
    *out = 0;
    0
}

pub(super) unsafe fn automation(hwnd: HWND, wp: usize, lp: isize) -> Option<isize> {
    const ROOT: i32 = -25;
    if lp as i32 != ROOT {
        return None;
    }
    let uia = uia()?;
    ASKED.set(true);
    let made = provider(uia, hwnd, 0);
    let answer = (uia.give)(hwnd, wp, lp, made.cast());
    release::<0>(made.cast());
    Some(answer)
}

pub(super) unsafe fn forget(hwnd: HWND) {
    if ASKED.replace(false) {
        KEPT.set(None);
        if let Some(uia) = uia() {
            (uia.give)(hwnd, 0, 0, std::ptr::null_mut());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{button, column, label, row};

    #[test]
    fn neighbors_follow_the_tree_and_patterns_the_role() {
        let root = column([
            label("one"),
            row([label("Row"), button("In", || {})]).on_click(|| {}),
            row([label("Tab")]).on_click(|| {}).role(Role::Tab).aria_checked(|| true),
            row([label("Menu")]).on_click(|| {}).aria_expanded(|| false),
        ]);
        crate::layout::layout_root(&root, 200, 200, 0);
        let t = crate::access::tree(&root, (200, 200));
        assert_eq!(t.top, [0, 1, 3, 4]);
        assert_eq!(neighbor(&t, None, 3), Some(Some(0)));
        assert_eq!(neighbor(&t, None, 4), Some(Some(4)));
        assert_eq!(neighbor(&t, Some(1), 1), Some(Some(3)));
        assert_eq!(neighbor(&t, Some(0), 2), None);
        assert_eq!(neighbor(&t, Some(1), 3), Some(Some(2)));
        assert_eq!(neighbor(&t, Some(2), 0), Some(Some(1)));
        assert_eq!(neighbor(&t, Some(0), 0), Some(None));
        assert_eq!(neighbor(&t, None, 0), None);
        let has = |i: usize| patterns(&t.nodes[i]);
        assert!(has(1)[INVOKE] && has(3)[SELECTION_ITEM] && !has(3)[INVOKE] && has(4)[EXPAND] && has(4)[INVOKE] && !has(0)[INVOKE]);
    }

    #[test]
    fn a_provider_gives_the_interfaces_it_has_and_counts_its_holders() {
        let Some(uia) = uia() else { return };
        unsafe {
            let p = provider(uia, 0, 7);
            let mut out = std::ptr::null_mut();
            assert_eq!(query::<0>(p.cast(), &IIDS[FRAGMENT], &mut out), 0);
            assert_eq!(out, face(p, FRAGMENT));
            assert_eq!(*out.cast::<*const c_void>(), FRAGMENT_TABLE.0.as_ptr().cast());
            assert_eq!(query::<FRAGMENT>(out, &IIDS[FRAGMENT_ROOT], &mut std::ptr::null_mut()), NO_INTERFACE);
            assert_eq!(release::<FRAGMENT>(out), 1);
            assert_eq!(navigate(face(p, FRAGMENT), 0, &mut out), GONE);
            assert_eq!(release::<0>(p.cast()), 0);
        }
    }
}
