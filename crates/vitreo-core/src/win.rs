use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;

use crate::element::{Element, Face, Rect};
use crate::window::Scoped;

pub(crate) mod external;
mod dialog;
mod util;
pub use dialog::{open_file_dialog, open_folder_dialog, FileDialog};
pub(crate) use dialog::Mode as DialogMode;
pub use util::{encode_png, ClipboardImage};
#[allow(unused_imports)]
pub(crate) use util::{dib_to_rgba, parse_uri_list, png_size};
#[cfg(windows)]
pub(crate) use util::rgba_to_dib;

#[cfg(target_os = "windows")]
mod windows_host;
#[cfg(target_os = "windows")]
use windows_host as platform;

#[cfg(target_os = "linux")]
mod dbus;
#[cfg(target_os = "linux")]
mod linux_host;
#[cfg(target_os = "linux")]
use linux_host as platform;

#[cfg(target_arch = "wasm32")]
mod web_host;
#[cfg(target_arch = "wasm32")]
use web_host as platform;
#[cfg(target_arch = "wasm32")]
pub use web_host::{set_web_color_scheme, set_web_hooks, WebWindow};
#[cfg(target_arch = "wasm32")]
pub(crate) use web_host::now_micros as web_now_micros;

// Explicit cross-OS host contract: both `windows_host` and `linux_host` must provide every item below.
pub use platform::{
    after, allow_foreground, alt_down, announce, beep, begin_drag_move, bring_to_front,
    clipboard_files, clipboard_html, clipboard_image, clipboard_text, ctrl_down, cursor, every,
    handle, hour12, is_maximized, key_char, key_repeat, local_parts, locale_lang, minimize,
    month_day, open_url, quit, request_attention, screen_px, set_badge, set_clipboard,
    set_clipboard_image, set_clipboard_text, set_dark_titlebar, set_text_scale, set_title,
    shift_down, short_date, size, stop, super_down, toggle_maximize, wake,
    window_focused, NativeWindow, HCURSOR,
};
#[cfg(target_os = "windows")]
pub use platform::set_cursor_override;

pub(crate) use platform::{
    close, close_window, double_click_time, file_dialog, fit_window, follow_titlebar, request_frame,
    run_windows, set_timer, tell_focus, to_layout, wheel_pixels, WindowState,
};
#[cfg(any(target_os = "windows", target_os = "linux"))]
pub(crate) use platform::AccessState;
use platform::{apply_cursor, frame_clock, wake_window};

pub(super) type Build = Box<dyn FnOnce() -> Element>;

#[derive(Default)]
pub(super) struct HostCommon {
    pub(super) closing: Cell<bool>,
    pub(super) tree: RefCell<Option<Element>>,
    pub(super) refresh: Cell<bool>,
    pub(super) loop_busy: Cell<bool>,
    pub(super) ctrl_down: Cell<bool>,
    pub(super) shift_down: Cell<bool>,
    pub(super) alt_down: Cell<bool>,
    pub(super) super_down: Cell<bool>,
    pub(super) key_repeat: Cell<bool>,
    pub(super) debug: Cell<bool>,
    pub(super) hand: Cell<bool>,
    pub(super) ibeam: Cell<bool>,
    pub(super) resize_cursor: Cell<Option<crate::Cursor>>,
    pub(super) next_timer: Cell<usize>,
    pub(super) clip: RefCell<Vec<Rect>>,
    pub(super) pending_size: Cell<Option<(i32, i32)>>,
    viewport: Cell<Option<crate::Signal<(i32, i32)>>>,
    maximized: Cell<Option<crate::Signal<bool>>>,
    focused: Cell<Option<crate::Signal<bool>>>,
    modifiers: Cell<Option<crate::Signal<Modifiers>>>,
}

pub(super) const CLOSING: Scoped<Cell<bool>> = Scoped::new(|w| &w.host.common.closing);
pub(super) const TREE: Scoped<RefCell<Option<Element>>> = Scoped::new(|w| &w.host.common.tree);
pub(super) const REFRESH: Scoped<Cell<bool>> = Scoped::new(|w| &w.host.common.refresh);
pub(super) const LOOP_BUSY: Scoped<Cell<bool>> = Scoped::new(|w| &w.host.common.loop_busy);
pub(super) const CTRL_DOWN: Scoped<Cell<bool>> = Scoped::new(|w| &w.host.common.ctrl_down);
pub(super) const SHIFT_DOWN: Scoped<Cell<bool>> = Scoped::new(|w| &w.host.common.shift_down);
pub(super) const ALT_DOWN: Scoped<Cell<bool>> = Scoped::new(|w| &w.host.common.alt_down);
pub(super) const SUPER_DOWN: Scoped<Cell<bool>> = Scoped::new(|w| &w.host.common.super_down);
pub(super) const KEY_REPEAT: Scoped<Cell<bool>> = Scoped::new(|w| &w.host.common.key_repeat);
pub(super) const DEBUG: Scoped<Cell<bool>> = Scoped::new(|w| &w.host.common.debug);
pub(super) const HAND: Scoped<Cell<bool>> = Scoped::new(|w| &w.host.common.hand);
pub(super) const IBEAM: Scoped<Cell<bool>> = Scoped::new(|w| &w.host.common.ibeam);
pub(super) const RESIZE_CURSOR: Scoped<Cell<Option<crate::Cursor>>> = Scoped::new(|w| &w.host.common.resize_cursor);
pub(super) const NEXT_TIMER: Scoped<Cell<usize>> = Scoped::new(|w| &w.host.common.next_timer);
pub(super) const CLIP: Scoped<RefCell<Vec<Rect>>> = Scoped::new(|w| &w.host.common.clip);
pub(super) const PENDING_SIZE: Scoped<Cell<Option<(i32, i32)>>> = Scoped::new(|w| &w.host.common.pending_size);

const VIEWPORT: Scoped<Cell<Option<crate::Signal<(i32, i32)>>>> = Scoped::new(|w| &w.host.common.viewport);
const MAXIMIZED: Scoped<Cell<Option<crate::Signal<bool>>>> = Scoped::new(|w| &w.host.common.maximized);
const FOCUSED: Scoped<Cell<Option<crate::Signal<bool>>>> = Scoped::new(|w| &w.host.common.focused);
const MODIFIERS: Scoped<Cell<Option<crate::Signal<Modifiers>>>> = Scoped::new(|w| &w.host.common.modifiers);

thread_local! {
    pub(super) static RUNNING: Cell<bool> = const { Cell::new(false) };
    pub(super) static QUEUE: RefCell<VecDeque<(crate::Window, Build)>> = const { RefCell::new(VecDeque::new()) };
}

pub(super) fn next_timer_id() -> usize {
    NEXT_TIMER.with(|n| {
        let id = n.get() + 1;
        n.set(id);
        id
    })
}

pub(super) fn validate_window(window: &crate::Window) -> io::Result<()> {
    let valid = |size: [u32; 2]| size.iter().all(|&n| n > 0 && n <= i32::MAX as u32 / 2);
    if !valid(window.size)
        || !window.min_size.is_none_or(valid)
        || !window.max_size.is_none_or(valid)
        || (0..2).any(|axis| {
            let min = window.min_size.map_or(1, |s| s[axis]);
            let max = window.max_size.map_or(u32::MAX, |s| s[axis]);
            min > max
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid window dimensions or resize limits",
        ));
    }
    Ok(())
}

pub(super) fn clamp_window_size(window: &crate::Window) -> [u32; 2] {
    let mut size = window.size;
    for axis in 0..2 {
        size[axis] = size[axis].clamp(
            window.min_size.map_or(1, |m| m[axis]),
            window.max_size.map_or(i32::MAX as u32, |m| m[axis]),
        );
    }
    size
}

pub(crate) fn open(window: crate::Window, build: Build) -> io::Result<()> {
    validate_window(&window)?;
    if !RUNNING.get() {
        return Err(io::Error::other("vitreo::open needs a running vitreo::run_with loop"));
    }
    QUEUE.with(|q| q.borrow_mut().push_back((window, build)));
    request_frame();
    Ok(())
}

pub fn refresh() { REFRESH.set(true); }

/// The mark `set_badge` puts on the app's entry in the taskbar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Badge<'a> {
    /// One or two characters.
    pub text: &'a str,
    /// What it means, for who does not see it.
    pub description: &'a str,
    pub background: u32,
    pub color: u32,
}

pub(crate) const BADGE_SIDE: i32 = 64;

/// A disc with the text in its middle, premultiplied.
#[cfg_attr(not(any(target_os = "windows", target_os = "linux")), allow(dead_code))]
pub(crate) fn badge_pixels(badge: &Badge<'_>) -> Vec<u32> {
    let mut canvas = crate::VectorCanvas::new(BADGE_SIDE, BADGE_SIDE);
    let mut disc = crate::VectorPath::new();
    let (c, r, k) = (32.0, 28.0, 28.0 * 0.552_284_8);
    disc.move_to(c + r, c)
        .cubic_to(c + r, c + k, c + k, c + r, c, c + r)
        .cubic_to(c - k, c + r, c - r, c + k, c - r, c)
        .cubic_to(c - r, c - k, c - k, c - r, c, c - r)
        .cubic_to(c + k, c - r, c + r, c - k, c + r, c)
        .close();
    canvas.fill(&disc, badge.background, 1.0);
    let mut px = canvas.pixels();
    let size = if badge.text.chars().count() > 1 { 30 } else { 40 };
    let style = crate::text::Style { face: Face::Ui, size, weight: 600, italic: false, strike: false, letter_spacing: 0.0 };
    let Some(Some((w, h, mask))) = crate::render::record::with(|record| record.text_mask(badge.text, style)) else { return px };
    let (left, top) = ((BADGE_SIDE - w as i32) / 2, 34 - h as i32 / 2);
    for (i, cover) in mask.iter().enumerate() {
        let (x, y) = (left + (i as u32 % w) as i32, top + (i as u32 / w) as i32);
        if *cover == 0 || !(0..BADGE_SIDE).contains(&x) || !(0..BADGE_SIDE).contains(&y) {
            continue;
        }
        let at = &mut px[(y * BADGE_SIDE + x) as usize];
        let a = u32::from(*cover);
        let over = |shift: u32, ink: u32| ((ink * a + (*at >> shift & 0xFF) * (255 - a) + 127) / 255) << shift;
        *at = over(24, 255) | over(16, badge.color >> 16 & 0xFF) | over(8, badge.color >> 8 & 0xFF) | over(0, badge.color & 0xFF);
    }
    px
}

/// Puts the window back in order after a panic cut short what it was doing.
pub(crate) fn recover() {
    if crate::window::current().is_none() {
        return;
    }
    LOOP_BUSY.set(false);
    CLIP.with(|clips| clips.borrow_mut().clear());
    crate::render::record::with(|record| record.abandon());
    crate::engine::start_over();
}
pub fn take_refresh() -> bool { REFRESH.replace(false) }
pub fn rebuild_root() -> Option<Element> { None }
pub(crate) fn debug_enabled() -> bool { DEBUG.get() }
pub fn root() -> Option<Element> { TREE.with(|t| t.borrow().clone()) }

#[cfg(test)]
pub(crate) fn set_root(root: Element) { TREE.set(Some(root)); }

pub fn set_hand(hand: bool) { set_cursor_kind(hand, IBEAM.get()); }
pub fn set_ibeam(beam: bool) { set_cursor_kind(HAND.get(), beam); }

pub fn set_cursor_kind(hand: bool, beam: bool) {
    let same = RESIZE_CURSOR.replace(None).is_none()
        && HAND.replace(hand) == hand
        && IBEAM.replace(beam) == beam;
    if !same {
        apply_cursor();
    }
}

pub(crate) fn set_resize_cursor(cursor: crate::Cursor) {
    if RESIZE_CURSOR.replace(Some(cursor)) != Some(cursor) {
        apply_cursor();
    }
}

pub fn push_clip(r: Rect) {
    CLIP.with(|c| {
        let mut clips = c.borrow_mut();
        let clip = clips.last().map_or(r, |old| r.intersect(*old));
        clips.push(clip);
    });
}

pub fn pop_clip() {
    CLIP.with(|c| { c.borrow_mut().pop(); });
}

pub fn with_raster_clip(r: Rect, draw: impl FnOnce()) {
    push_clip(r);
    draw();
    pop_clip();
}

/// Clips `draw` to `r` alone, ignoring the enclosing clips (for offscreen layers).
pub(crate) fn with_isolated_clip(r: Rect, draw: impl FnOnce()) {
    let outer = CLIP.take();
    with_raster_clip(r, draw);
    CLIP.set(outer);
}

pub fn current_clip(r: Rect) -> Rect {
    CLIP.with(|c| c.borrow().last().map_or(r, |clip| r.intersect(*clip)))
}

type Done = Box<dyn FnOnce(Box<dyn std::any::Any + Send>)>;

/// Which modifier keys are held (`meta` = Windows / Super / Cmd).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
}

/// The held modifier keys as a signal: read it in a reactive closure to restyle while Ctrl/Shift/
/// Alt/Meta is held. Updated on key down/up and cleared when the window loses focus; created on
/// first use, so apps that never read it pay nothing.
pub fn modifiers() -> crate::Signal<Modifiers> {
    followed(&MODIFIERS, current_modifiers)
}

fn current_modifiers() -> Modifiers {
    Modifiers { ctrl: ctrl_down(), shift: shift_down(), alt: alt_down(), meta: super_down() }
}

pub(crate) fn note_modifiers() {
    if let Some(s) = MODIFIERS.get() {
        s.set(current_modifiers());
    }
}

fn followed<T: Copy + 'static>(slot: &Scoped<Cell<Option<crate::Signal<T>>>>, now: impl FnOnce() -> T) -> crate::Signal<T> {
    slot.get().unwrap_or_else(|| {
        let made = crate::signal(now());
        slot.set(Some(made));
        made
    })
}

/// `size()` as a signal: read it in a reactive closure for what CSS sizes in `vw` and `vh`.
/// Each window has its own; the closure sees the new size in the frame that shows it.
pub fn viewport() -> crate::Signal<(i32, i32)> {
    followed(&VIEWPORT, size)
}

/// `is_maximized()` as a signal, whoever maximizes or restores the window: its buttons, a
/// double click on the title bar, a snap or the keyboard.
pub fn maximized() -> crate::Signal<bool> {
    followed(&MAXIMIZED, is_maximized)
}

/// `window_focused()` as a signal: whether this window is the one the user is with.
pub fn focused() -> crate::Signal<bool> {
    followed(&FOCUSED, window_focused)
}

pub(crate) fn note_viewport() {
    if let Some(s) = VIEWPORT.get() {
        s.set(size());
    }
}

fn note_focused(focused: bool) {
    if let Some(s) = FOCUSED.get() {
        s.set(focused);
    }
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
fn note_maximized() {
    if let Some(s) = MAXIMIZED.get() {
        s.set(is_maximized());
    }
}

thread_local! {
    static WAKE_HOOKS: std::cell::RefCell<Vec<Rc<dyn Fn()>>> = const { std::cell::RefCell::new(Vec::new()) };
    static FILE_DROP_HOOKS: std::cell::RefCell<Vec<Rc<dyn Fn(Vec<PathBuf>)>>> = const { std::cell::RefCell::new(Vec::new()) };
    static DEFERRED: std::cell::RefCell<Vec<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(Vec::new()) };
    static WAITING: std::cell::RefCell<std::collections::HashMap<u64, Done>> = std::cell::RefCell::new(std::collections::HashMap::new());
    static NEXT_TASK: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

static FINISHED: std::sync::Mutex<Vec<(u64, Box<dyn std::any::Any + Send>)>> = std::sync::Mutex::new(Vec::new());

/// Runs `f` on the UI thread on the next loop turn, outside the current event handler.
pub fn defer(f: impl FnOnce() + 'static) {
    DEFERRED.with(|queue| queue.borrow_mut().push(Box::new(f)));
    wake();
}

thread_local! {
    static APPEARANCE: std::cell::RefCell<Option<Rc<dyn Fn()>>> = const { std::cell::RefCell::new(None) };
    static SCHEME: Cell<Option<crate::Signal<ColorScheme>>> = const { Cell::new(None) };
}

/// The two values of CSS `prefers-color-scheme`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorScheme {
    Light,
    Dark,
}

pub(crate) fn scheme() -> crate::Signal<ColorScheme> {
    SCHEME.get().unwrap_or_else(|| {
        let made = crate::signal(if cfg!(test) { ColorScheme::Dark } else { platform::color_scheme() });
        SCHEME.set(Some(made));
        made
    })
}

/// Whether the system shows its apps light or dark (CSS `prefers-color-scheme`). A closure that
/// reads it runs again when the system changes.
pub fn color_scheme() -> ColorScheme {
    scheme().get()
}

/// `f` runs when `color_scheme` changes. One for the whole app: a second takes its place.
pub fn on_appearance_change(f: impl Fn() + 'static) {
    scheme();
    APPEARANCE.with(|hook| *hook.borrow_mut() = Some(Rc::new(f)));
}

/// The system may have gone from light to dark or back: the hosts call it, for any window.
fn scheme_changed() {
    let (scheme, now) = (scheme(), platform::color_scheme());
    if scheme.get_untracked() == now {
        return;
    }
    scheme.set(now);
    if let Some(f) = APPEARANCE.with(|hook| hook.borrow().clone()) {
        f();
    }
}

/// Runs `work` on a background thread, then `done` with its result on the UI thread.
pub fn spawn<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(T) + 'static,
) {
    let id = NEXT_TASK.with(|n| n.replace(n.get() + 1));
    let done: Done = Box::new(move |value| {
        if let Ok(value) = value.downcast::<T>() {
            done(*value);
        }
    });
    WAITING.with(|waiting| waiting.borrow_mut().insert(id, done));
    std::thread::spawn(move || {
        let value = work();
        FINISHED.lock().unwrap_or_else(|e| e.into_inner()).push((id, Box::new(value)));
        wake();
    });
}

pub(crate) fn run_tasks() {
    let deferred = DEFERRED.with(|queue| std::mem::take(&mut *queue.borrow_mut()));
    for f in deferred {
        f();
    }
    let finished = std::mem::take(&mut *FINISHED.lock().unwrap_or_else(|e| e.into_inner()));
    for (id, value) in finished {
        if let Some(done) = WAITING.with(|waiting| waiting.borrow_mut().remove(&id)) {
            done(value);
        }
    }
}

/// Runs `f` on the UI thread after a background thread calls [`wake`], before the
/// next frame updates. Use it to drain channels filled by worker threads.
pub fn on_wake(f: impl Fn() + 'static) {
    WAKE_HOOKS.with(|hooks| hooks.borrow_mut().push(Rc::new(f)));
}

pub(crate) fn run_wake_hooks() {
    let _timed = crate::stats::work::time(crate::stats::work::T_WAKE);
    run_tasks();
    let hooks = WAKE_HOOKS.with(|hooks| hooks.borrow().clone());
    for hook in hooks {
        hook();
    }
}

/// Windows' "HTML Format": a header that says where the fragment starts and ends, in bytes.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn cf_html(fragment: &str) -> Vec<u8> {
    const BEFORE: &str = "<html><body>\r\n<!--StartFragment-->";
    const AFTER: &str = "<!--EndFragment-->\r\n</body></html>";
    let header = |at: [usize; 4]| {
        format!("Version:0.9\r\nStartHTML:{:010}\r\nEndHTML:{:010}\r\nStartFragment:{:010}\r\nEndFragment:{:010}\r\n", at[0], at[1], at[2], at[3])
    };
    let start = header([0; 4]).len();
    let (from, to) = (start + BEFORE.len(), start + BEFORE.len() + fragment.len());
    format!("{}{BEFORE}{fragment}{AFTER}\0", header([start, to + AFTER.len(), from, to])).into_bytes()
}

#[cfg(test)]
mod clipboard_tests {
    #[test]
    fn the_html_header_points_at_the_fragment() {
        let made = String::from_utf8(super::cf_html("<b>\u{e9}</b>")).unwrap();
        let at = |name: &str| made.split(name).nth(1).unwrap()[..10].parse::<usize>().unwrap();
        assert_eq!(&made[at("StartFragment:")..at("EndFragment:")], "<b>\u{e9}</b>");
        assert!(made[at("StartHTML:")..at("EndHTML:")].ends_with("</html>"));
    }
}

/// Runs `f` on the UI thread when files dropped onto a window are not claimed by an
/// element's `.on_file_drop(...)`.
pub fn on_file_drop(f: impl Fn(Vec<PathBuf>) + 'static) {
    FILE_DROP_HOOKS.with(|hooks| hooks.borrow_mut().push(Rc::new(f)));
}

pub(crate) fn has_file_drop_hooks() -> bool {
    FILE_DROP_HOOKS.with(|hooks| !hooks.borrow().is_empty())
}

pub(crate) fn run_file_drop_hooks(paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    let hooks = FILE_DROP_HOOKS.with(|hooks| hooks.borrow().clone());
    for hook in hooks {
        hook(paths.clone());
    }
}

/// Providers shared by the app. Each factory creates an instance per window.
#[derive(Clone, Copy)]
pub struct Plugins {
    pub(crate) renderer: Option<crate::render::Factory<NativeWindow>>,
    pub(crate) text: Option<crate::text::Factory>,
}

impl Default for Plugins {
    fn default() -> Self {
        Self {
            renderer: None,
            text: None,
        }
    }
}

impl Plugins {
    /// Selects a renderer through the drawing backend contract.
    pub fn renderer(mut self, factory: crate::render::Factory<NativeWindow>) -> Self {
        self.renderer = Some(factory);
        self
    }

    pub fn text(mut self, factory: crate::text::Factory) -> Self {
        self.text = Some(factory);
        self
    }
}

pub(crate) use external::{
    active as external_active, paint_error as backend_paint_error,
    retained_layers as backend_retained_layers,
};

pub fn blit(r: Rect) {
    blit_regions(&[r]);
}

pub(crate) fn blit_regions(rects: &[Rect]) {
    crate::widget::dirty();
    if rects.is_empty() {
        return;
    }
    external::queue(rects);
}

pub(crate) fn pixels_move() -> bool {
    crate::render::record::with(|record| record.pixels_move()).unwrap_or(true)
}

pub(crate) fn scroll_pixels(r: Rect, dy: i32) {
    crate::render::record::with(|record| record.scroll(r, dy));
}

pub fn measure_text(s: &str, size: i32, weight: i32) -> (i32, i32) {
    measure_text_face(s, size, weight, false, false, Face::Ui)
}

pub fn measure_text_face(
    s: &str,
    size: i32,
    weight: i32,
    italic: bool,
    strike: bool,
    face: Face,
) -> (i32, i32) {
    measure_text_spaced(s, size, weight, italic, strike, face, 0.0)
}

/// How much of each pixel one line of text covers (width, height, rows from the top), for
/// pictures made outside the window.
pub fn text_mask(s: &str, size: i32, weight: i32, face: Face) -> Option<(u32, u32, Vec<u8>)> {
    let style = crate::text::Style { face, size, weight, italic: false, strike: false, letter_spacing: 0.0 };
    crate::render::record::with(|record| record.text_mask(s, style)).flatten()
}

/// Where an underline of text in this style sits: its top below the top of the text's line
/// box, and its thickness, in px. The font's own when the engine knows it.
pub fn underline_metrics(size: i32, weight: i32, italic: bool, face: Face) -> (i32, i32) {
    let style = crate::text::Style { face, size, weight, italic, strike: false, letter_spacing: 0.0 };
    crate::render::record::with(|record| record.underline(style))
        .flatten()
        .unwrap_or_else(|| ((size.max(1) as f32 * 1.1).round() as i32, (size / 14).max(1)))
}

/// `measure_text_face` with CSS `letter-spacing` in px.
pub fn measure_text_spaced(
    s: &str,
    size: i32,
    weight: i32,
    italic: bool,
    strike: bool,
    face: Face,
    letter_spacing: f32,
) -> (i32, i32) {
    crate::stats::work::add(crate::stats::work::MEASURES, 1);
    let key = MeasureKey { size, weight, italic, strike, face, spacing: letter_spacing.to_bits() };
    let hash = in_pass().then(|| hash_of(s, &key));
    if let Some(hash) = hash {
        if let Some(answer) = MEASURED.with(|table| table.borrow().get(hash, s, &key)) {
            return answer;
        }
    }
    let answer = crate::render::record::with(|record| {
        #[cfg(test)]
        ENGINE_CALLS.with(|n| n.set(n.get() + 1));
        record.measure(s, size, weight, italic, strike, face, letter_spacing)
    });
    match answer {
        Some(answer) => {
            if let Some(hash) = hash {
                MEASURED.with(|table| table.borrow_mut().insert(hash, s, key, answer));
            }
            answer
        }
        None => {
            let n = s.chars().count() as i32;
            (n * (size.max(1) / 2).max(1) + (n as f32 * letter_spacing).round() as i32, size.max(1))
        }
    }
}

thread_local! {
    /// Layout passes running on this thread: more than one while a pass lays out another inside it.
    static PASSES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static MEASURED: std::cell::RefCell<Measured> = const { std::cell::RefCell::new(Measured::new()) };
}

#[cfg(test)]
thread_local! {
    static ENGINE_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Passes measure as outside one: the reference the table is checked against.
    static TABLE_OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Scopes per-pass text measurement caching; dropping the outermost guard clears `MEASURED`.
pub(crate) struct MeasuringPass(());

pub(crate) fn measuring_pass() -> MeasuringPass {
    if PASSES.with(|n| n.replace(n.get() + 1)) == 0 {
        MEASURED.with(|table| table.borrow_mut().clear());
    }
    MeasuringPass(())
}

impl Drop for MeasuringPass {
    fn drop(&mut self) {
        if PASSES.with(|n| n.replace(n.get() - 1)) == 1 {
            // `try_`: a drop while unwinding must not panic again.
            MEASURED.with(|table| {
                if let Ok(mut table) = table.try_borrow_mut() {
                    table.clear();
                }
            });
        }
    }
}

fn in_pass() -> bool {
    #[cfg(test)]
    let off = TABLE_OFF.with(|off| off.get());
    #[cfg(not(test))]
    let off = false;
    !off && PASSES.with(|n| n.get()) > 0
}

/// Per-pass text measurement cache. Needs no font/window invalidation because fonts and text
/// engines only change between passes, and a pass measures only one window's tree.
struct Measured {
    /// 1-based index into `entries` (0 = empty); power-of-two table kept >= 2x `entries`.
    slots: Vec<u32>,
    entries: Vec<Measurement>,
    bytes: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq)]
struct MeasureKey {
    size: i32,
    weight: i32,
    italic: bool,
    strike: bool,
    face: Face,
    /// `letter_spacing` as bits: the exact value the engine is given.
    spacing: u32,
}

struct Measurement {
    hash: u64,
    key: MeasureKey,
    start: u32,
    len: u32,
    slot: u32,
    answer: (i32, i32),
}

// Capacity retained between passes (~400 KiB cap after huge documents).
const KEEP_ENTRIES: usize = 4096;
const KEEP_BYTES: usize = 64 * 1024;

fn hash_of(text: &str, key: &MeasureKey) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = crate::idhash::ContentHasher::default();
    h.write(text.as_bytes());
    h.write_u64((key.size as u32 as u64) | ((key.weight as u32 as u64) << 32));
    h.write_u64((key.spacing as u64) | ((key.italic as u64) << 32) | ((key.strike as u64) << 33));
    key.face.hash(&mut h);
    h.finish()
}

impl Measured {
    const fn new() -> Self {
        Self { slots: Vec::new(), entries: Vec::new(), bytes: Vec::new() }
    }

    fn get(&self, hash: u64, text: &str, key: &MeasureKey) -> Option<(i32, i32)> {
        if self.slots.is_empty() {
            return None;
        }
        let mask = self.slots.len() - 1;
        let mut at = hash as usize & mask;
        loop {
            let slot = self.slots[at];
            if slot == 0 {
                return None;
            }
            let entry = &self.entries[slot as usize - 1];
            if entry.hash == hash && entry.key == *key && self.text(entry) == text.as_bytes() {
                return Some(entry.answer);
            }
            at = (at + 1) & mask;
        }
    }

    fn text(&self, entry: &Measurement) -> &[u8] {
        &self.bytes[entry.start as usize..entry.start as usize + entry.len as usize]
    }

    fn insert(&mut self, hash: u64, text: &str, key: MeasureKey, answer: (i32, i32)) {
        // Offsets are `u32`: past 4 GiB of text in one pass the rest is measured by the engine.
        if text.len() > u32::MAX as usize - self.bytes.len() || self.entries.len() >= (u32::MAX / 2) as usize {
            return;
        }
        if (self.entries.len() + 1) * 2 > self.slots.len() {
            self.grow();
        }
        let at = self.free_slot(hash);
        self.slots[at] = self.entries.len() as u32 + 1;
        let start = self.bytes.len() as u32;
        self.entries.push(Measurement { hash, key, start, len: text.len() as u32, slot: at as u32, answer });
        self.bytes.extend_from_slice(text.as_bytes());
    }

    fn free_slot(&self, hash: u64) -> usize {
        let mask = self.slots.len() - 1;
        let mut at = hash as usize & mask;
        while self.slots[at] != 0 {
            at = (at + 1) & mask;
        }
        at
    }

    fn grow(&mut self) {
        let len = (self.slots.len() * 2).max(64);
        self.slots.clear();
        self.slots.resize(len, 0);
        for i in 0..self.entries.len() {
            let at = self.free_slot(self.entries[i].hash);
            self.slots[at] = i as u32 + 1;
            self.entries[i].slot = at as u32;
        }
    }

    fn clear(&mut self) {
        if self.entries.is_empty() {
            return;
        }
        if self.slots.len() > 2 * KEEP_ENTRIES {
            self.slots.truncate(2 * KEEP_ENTRIES);
            self.slots.shrink_to(2 * KEEP_ENTRIES);
            self.slots.fill(0);
        } else {
            for entry in &self.entries {
                self.slots[entry.slot as usize] = 0;
            }
        }
        self.entries.clear();
        self.entries.shrink_to(KEEP_ENTRIES);
        self.bytes.clear();
        self.bytes.shrink_to(KEEP_BYTES);
    }
}

#[cfg(test)]
pub(crate) fn engine_calls() -> u64 {
    ENGINE_CALLS.with(|n| n.get())
}

#[cfg(test)]
pub(crate) fn measure_table_off(off: bool) {
    TABLE_OFF.with(|o| o.set(off));
}

#[cfg(test)]
pub(crate) fn measured_len() -> usize {
    MEASURED.with(|table| table.borrow().entries.len())
}

#[cfg(test)]
pub(crate) fn passes() -> u32 {
    PASSES.with(|n| n.get())
}

pub fn draw_text(s: &str, x: i32, y: i32, size: i32, weight: i32, color: u32) {
    draw_text_face(s, x, y, size, weight, false, false, Face::Ui, color);
}

pub fn draw_text_face(
    s: &str,
    x: i32,
    y: i32,
    size: i32,
    weight: i32,
    italic: bool,
    strike: bool,
    face: Face,
    color: u32,
) {
    draw_text_in(s, x, y, size, weight, italic, strike, face, 0.0, color, None);
}

pub(crate) fn draw_text_in(
    s: &str,
    x: i32,
    y: i32,
    size: i32,
    weight: i32,
    italic: bool,
    strike: bool,
    face: Face,
    letter_spacing: f32,
    color: u32,
    clip: Option<Rect>,
) {
    #[cfg(feature = "profile")]
    let _profile = crate::profile::Span::new(6);
    crate::stats::work::add(crate::stats::work::DRAWN, 1);
    crate::render::record::with(|record| {
        if let Err(error) = record.text(s, x, y, size, weight, italic, strike, face, letter_spacing, color, clip) {
            external::paint_error(error);
        }
    });
}

pub fn has_cached_image(identity: u64, size: [u32; 2]) -> bool {
    crate::render::record::with(|record| record.has_cached_image(identity, size)).unwrap_or(false)
}

pub fn draw_cached_image(
    identity: u64,
    rect: Rect,
    tint: Option<u32>,
    invert: f32,
    provide: impl FnOnce() -> Option<([u32; 2], std::sync::Arc<Vec<u32>>)>,
) -> bool {
    let tint = tint.map(|c| crate::raster::render_color(c, 1.0));
    crate::render::record::with(|record| {
        record.draw_cached_image(identity, rect, tint, invert, provide)
    })
    .unwrap_or(false)
}

pub(crate) fn draw_backend_bitmap(
    bitmap: &Rc<crate::render::record::Bitmap>,
    rect: Rect,
    tint: Option<u32>,
    invert: f32,
) {
    let tint = tint.map(|c| crate::raster::render_color(c, 1.0));
    crate::render::record::with(|record| {
        use crate::render::Filter;
        if let Err(error) = record.image(bitmap, rect, Filter::Linear, 1.0, tint, invert) {
            external::paint_error(error);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_badge_is_a_disc_with_its_text_in_the_middle() {
        let _recording = Recording::start();
        let px = badge_pixels(&Badge { text: "2", description: "", background: 0xE5484D, color: 0xFFFFFF });
        let at = |x: i32, y: i32| px[(y * BADGE_SIDE + x) as usize];
        assert_eq!((at(0, 0), at(32, 6)), (0, 0xFFE5484D));
        assert!(px.contains(&0xFFFFFFFF), "the text is drawn");
    }

    struct Recording;

    impl Recording {
        fn start() -> Self {
            crate::render::record::start_for_test([200, 200]);
            Recording
        }
    }

    impl Drop for Recording {
        fn drop(&mut self) {
            crate::render::record::stop();
            measure_table_off(false);
        }
    }

    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
    }

    /// (size, weight, italic, strike, face, letter spacing)
    type Style = (i32, i32, bool, bool, Face, f32);

    const FACES: [Face; 5] = [Face::Ui, Face::Mono, Face::Emoji, Face::Named("A"), Face::Named("B")];
    // Zero both ways: the same answer, two keys.
    const SPACINGS: [f32; 4] = [0.0, -0.0, 0.5, 1.5];

    fn any_style(rng: &mut Rng) -> Style {
        let size = [10, 13, 20][rng.below(3)];
        let weight = [400, 600, 700][rng.below(3)];
        (size, weight, rng.below(2) == 0, rng.below(4) == 0, FACES[rng.below(FACES.len())], SPACINGS[rng.below(SPACINGS.len())])
    }

    fn any_texts(rng: &mut Rng) -> Vec<String> {
        let mut texts: Vec<String> = ["", " ", "    ", "let", "lez", "le", "fn", "(", ")", ");", "é", "e\u{301}", "😀", "a😀b", "aé", "ab", "ac"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        const CHARS: [char; 8] = ['a', 'b', ' ', '(', 'é', '😀', '\u{301}', '_'];
        for _ in 0..24 {
            let len = rng.below(12);
            let text: String = (0..len).map(|_| CHARS[rng.below(CHARS.len())]).collect();
            if let Some(last) = text.bytes().last().filter(u8::is_ascii_alphabetic) {
                let mut other = text[..text.len() - 1].to_string();
                other.push(if last == b'a' { 'b' } else { 'a' });
                texts.push(other);
            }
            texts.push(text);
        }
        texts
    }

    fn measure((size, weight, italic, strike, face, spacing): Style, text: &str) -> (i32, i32) {
        measure_text_spaced(text, size, weight, italic, strike, face, spacing)
    }

    fn engine((size, weight, italic, strike, face, spacing): Style, text: &str) -> (i32, i32) {
        crate::render::record::with(|record| record.measure(text, size, weight, italic, strike, face, spacing)).unwrap()
    }

    fn reached(style: Style, text: &str) -> ((i32, i32), u64) {
        let before = engine_calls();
        let answer = measure(style, text);
        (answer, engine_calls() - before)
    }

    #[test]
    fn measures_are_the_engines_answers_and_a_pass_asks_it_once_for_each_text_and_style() {
        let _recording = Recording::start();
        assert_eq!((passes(), measured_len()), (0, 0));
        let mut rng = Rng(0x2545_f491_4f6c_dd1d);
        let texts = any_texts(&mut rng);
        let styles: Vec<Style> = (0..10).map(|_| any_style(&mut rng)).collect();
        for round in 0..8 {
            let inside = round % 2 == 0;
            let pass = inside.then(measuring_pass);
            let mut asked = std::collections::HashSet::new();
            for _ in 0..600 {
                let text = &texts[rng.below(texts.len())];
                let style = styles[rng.below(styles.len())];
                let (answer, calls) = reached(style, text);
                assert_eq!(answer, engine(style, text), "{text:?} {style:?}");
                let first = asked.insert((text.clone(), style.0, style.1, style.2, style.3, style.4, style.5.to_bits()));
                assert_eq!(calls, u64::from(!inside || first), "{text:?} {style:?}, in a pass: {inside}");
            }
            if inside {
                assert_eq!(measured_len(), asked.len());
            }
            drop(pass);
            assert_eq!((passes(), measured_len()), (0, 0), "round {round}");
        }
    }

    #[test]
    fn a_pass_inside_a_pass_shares_its_table_and_only_the_outermost_empties_it() {
        let _recording = Recording::start();
        let style = (13, 400, false, false, Face::Mono, 0.0);
        let outer = measuring_pass();
        assert_eq!(reached(style, "let").1, 1);
        let inner = measuring_pass();
        assert_eq!(reached(style, "let").1, 0);
        assert_eq!(reached(style, "fn").1, 1);
        drop(inner);
        assert_eq!((passes(), measured_len()), (1, 2));
        assert_eq!(reached(style, "fn").1, 0, "the outer pass keeps what the inner one measured");
        drop(outer);
        assert_eq!((passes(), measured_len()), (0, 0));
        assert_eq!(reached(style, "fn").1, 1);
        assert_eq!(reached(style, "fn").1, 1, "outside a pass every measure reaches the engine");
    }

    #[test]
    fn a_pass_that_returns_early_or_panics_ends_its_scope() {
        let _recording = Recording::start();
        let style = (13, 400, false, false, Face::Ui, 0.0);
        fn laid(style: Style, early: bool) -> u32 {
            let _pass = measuring_pass();
            measure(style, "let");
            if early {
                return passes();
            }
            measure(style, "fn");
            passes()
        }
        assert_eq!(laid(style, true), 1);
        assert_eq!((passes(), measured_len()), (0, 0));
        let unwound = std::panic::catch_unwind(move || {
            let _pass = measuring_pass();
            measure(style, "let");
            panic!("a layout that fails");
        });
        assert!(unwound.is_err());
        assert_eq!((passes(), measured_len()), (0, 0));
        assert_eq!(reached(style, "let").1, 1);
    }

    #[test]
    fn without_a_recorder_measures_are_the_estimate_in_and_out_of_a_pass() {
        crate::render::record::stop();
        let estimate = |s: &str, size: i32, spacing: f32| {
            let n = s.chars().count() as i32;
            (n * (size.max(1) / 2).max(1) + (n as f32 * spacing).round() as i32, size.max(1))
        };
        for inside in [false, true] {
            let pass = inside.then(measuring_pass);
            for (text, size, spacing) in [("", 0, 0.0), ("abc", 13, 0.0), ("é😀", 20, 1.5), ("abc", -4, -0.5)] {
                for _ in 0..2 {
                    let before = engine_calls();
                    let answer = measure_text_spaced(text, size, 400, false, false, Face::Ui, spacing);
                    assert_eq!((answer, engine_calls() - before), (estimate(text, size, spacing), 0), "{text:?}");
                }
            }
            assert_eq!(measured_len(), 0, "an estimate is not kept");
            drop(pass);
        }
    }

    fn key(size: i32, face: Face) -> MeasureKey {
        MeasureKey { size, weight: 400, italic: false, strike: false, face, spacing: 0 }
    }

    #[test]
    fn texts_and_styles_that_share_a_hash_are_told_apart_by_their_bytes_and_style() {
        let mut table = Measured::new();
        let cases = [
            ("ab", key(13, Face::Ui)),
            ("ac", key(13, Face::Ui)),
            ("ab", key(14, Face::Ui)),
            ("ab", key(13, Face::Mono)),
            ("ab", key(13, Face::Named("ab"))),
            ("", key(13, Face::Ui)),
            ("a", key(13, Face::Ui)),
            ("é", key(13, Face::Ui)),
        ];
        for (i, (text, k)) in cases.iter().enumerate() {
            assert_eq!(table.get(7, text, k), None);
            table.insert(7, text, *k, (i as i32, -1));
        }
        let words: Vec<String> = (0..200).map(|i| format!("w{i}")).collect();
        for (i, word) in words.iter().enumerate() {
            table.insert(7, word, key(13, Face::Ui), (1000 + i as i32, 0));
        }
        for (i, (text, k)) in cases.iter().enumerate() {
            assert_eq!(table.get(7, text, k), Some((i as i32, -1)), "{text:?}");
        }
        for (i, word) in words.iter().enumerate() {
            assert_eq!(table.get(7, word, &key(13, Face::Ui)), Some((1000 + i as i32, 0)));
        }
        assert_eq!(table.get(7, "ad", &key(13, Face::Ui)), None);
        assert_eq!(table.get(7, "ab", &key(12, Face::Ui)), None);
        table.clear();
        assert!(cases.iter().all(|(text, k)| table.get(7, text, k).is_none()));
        assert!(table.slots.iter().all(|&slot| slot == 0));
    }

    #[test]
    fn a_pass_over_a_huge_text_leaves_no_more_room_than_the_bound() {
        let mut table = Measured::new();
        let style = key(13, Face::Ui);
        for i in 0..3 * KEEP_ENTRIES {
            let text = format!("{i:064}");
            table.insert(hash_of(&text, &style), &text, style, (i as i32, 0));
        }
        assert!(table.entries.capacity() > KEEP_ENTRIES && table.bytes.capacity() > KEEP_BYTES);
        let probe = format!("{:064}", 17);
        assert_eq!(table.get(hash_of(&probe, &style), &probe, &style), Some((17, 0)));
        table.clear();
        assert!(table.entries.capacity() <= KEEP_ENTRIES && table.bytes.capacity() <= KEEP_BYTES);
        assert_eq!(table.slots.len(), 2 * KEEP_ENTRIES);
        assert!(table.slots.iter().all(|&slot| slot == 0));
        assert_eq!(table.get(hash_of(&probe, &style), &probe, &style), None);
        table.insert(hash_of(&probe, &style), &probe, style, (5, 6));
        assert_eq!(table.get(hash_of(&probe, &style), &probe, &style), Some((5, 6)));
    }
}
