use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use crate::clock::Instant;

use crate::damage;
use crate::element::{self, ContainerNode, Element, Rect};
use crate::idhash::{IdMap, IdSet};
use crate::layout;
use crate::leaf::{Leaf, LeafNode};
use crate::raster;
use crate::win;
use crate::window::Scoped;

mod focus;
mod layers;
mod paint;
mod pointer;
mod scroll;
mod update;
#[cfg(test)]
mod tests;

pub use focus::{
    char_input, key, reachable, set_global_char, set_global_key, set_global_key_up, set_ime_rect,
    set_key_capture,
};
pub(crate) use focus::{
    add_window_key, focus_key_of, focus_next, disabled_changed, key_up, leaf_with_key, modal_changed,
    name_focusable, note_focusable, repaint_inputs, set_tab_focus, stop_waiting_for_focus,
    WindowKey,
};
#[cfg(windows)]
pub(crate) use focus::ime_rect;
pub(crate) use layers::{stir_kept, stir_kept_at, stir_kept_twice};
pub(crate) use paint::{defer_damage, flush_deferred_damage, repaint_all, repaint_rect, repaint_rects};
pub use pointer::{
    aux_down, aux_up, aux_up_at, click, click_at, click_count, context_menu, context_menu_at,
    double_click, hover, hover_left, last_click, move_mouse, pointer, pointer_over, release,
};
pub(crate) use pointer::{capture_lost, is_hovered, no_click};
#[cfg(test)]
pub(crate) use pointer::hover_for_test;
pub use scroll::{wheel, wheel_x};
pub(crate) use scroll::{
    anchors_moved, animate, animating, forget_plans, land, plans_laid,
};
pub use update::update_frame;
pub(crate) use update::{laid, moved, scrolled, touching};
#[cfg(test)]
pub(crate) use update::{frame_for_test, update_for_test};

use focus::{settle_focus, tree_unlinked, FocusNames, OpenModal};
use layers::{
    forget_tapes, forget_underlay, release_hidden_caches, release_render_caches, stir_kept_link,
    RowTape, Underlay, Watch,
};
use paint::{paint, repaint_damage};
use pointer::{notify_hover, sample_hover, HoverEntry};
use scroll::{
    capture_known_scrolls, capture_scroll, forget_inks, inks_climb, plans_touched, restore_scroll,
    KeptAnchors, KeptInk, KeptPlan, Landing, ScrollAnimation,
};
use update::build_lazy_rows;

pub(crate) struct Registry<T: ?Sized> {
    nodes: RefCell<Vec<Weak<T>>>,
    sweep_at: Cell<usize>,
}

impl<T: ?Sized> Default for Registry<T> {
    fn default() -> Self {
        Self { nodes: RefCell::new(Vec::new()), sweep_at: Cell::new(16) }
    }
}

impl<T: ?Sized> Registry<T> {
    fn add(&self, node: &Rc<T>) {
        let mut nodes = self.nodes.borrow_mut();
        if nodes.iter().any(|known| std::ptr::addr_eq(known.as_ptr(), Rc::as_ptr(node))) {
            return;
        }
        if nodes.len() >= self.sweep_at.get() {
            nodes.retain(|node| node.strong_count() > 0);
            self.sweep_at.set((nodes.len() * 2).max(16));
        }
        nodes.push(Rc::downgrade(node));
    }

    fn is_empty(&self) -> bool {
        self.nodes.borrow().is_empty()
    }

    fn live(&self) -> Vec<Rc<T>> {
        let mut nodes = self.nodes.borrow_mut();
        nodes.retain(|node| node.strong_count() > 0);
        nodes.iter().filter_map(Weak::upgrade).collect()
    }

    fn for_each_live(&self, mut f: impl FnMut(&Rc<T>)) {
        for weak in self.nodes.borrow().iter() {
            if let Some(rc) = weak.upgrade() {
                f(&rc);
            }
        }
    }

    fn matches<U>(&self, expected: &[(Weak<T>, U)], mut check: impl FnMut(&Rc<T>, &U) -> bool) -> bool {
        let mut idx = 0;
        for weak in self.nodes.borrow().iter() {
            let Some(rc) = weak.upgrade() else { continue };
            let Some((exp, val)) = expected.get(idx) else { return false };
            if !weak.ptr_eq(exp) || !check(&rc, val) {
                return false;
            }
            idx += 1;
        }
        idx == expected.len()
    }
}

struct DefaultTrue(Cell<bool>);

impl Default for DefaultTrue {
    fn default() -> Self {
        Self(Cell::new(true))
    }
}

#[derive(Default)]
pub(crate) struct FrameState {
    dirty: DefaultTrue,
    full: DefaultTrue,
    afresh: Cell<bool>,
    fonts: Cell<u32>,
    // 0 means 1.0.
    scale: Cell<f32>,
    polled: Registry<LeafNode<dyn Leaf>>,
    lazy: Registry<element::LazyList>,
    lazy_pending: Cell<bool>,
    epoch: Cell<u64>,
    structure: Cell<bool>,
    has_backdrops: Cell<bool>,
    blurred: Registry<ContainerNode>,
    blurred_leaves: Registry<LeafNode<dyn Leaf>>,
    uncopyable: Registry<LeafNode<dyn Leaf>>,
    backdrop_reach: Cell<i32>,
    cast_reach: Cell<i32>,
    has_outside_clicks: Cell<bool>,
    has_fixed_backgrounds: Cell<bool>,
    widget_damage: RefCell<damage::Damage>,
    // Deferred damage flushed on present.
    owed: Cell<Option<Rect>>,
    boundaries: RefCell<Vec<Weak<ContainerNode>>>,
}

#[derive(Default)]
pub(crate) struct ScrollState {
    scrollers: Registry<ContainerNode>,
    landing: RefCell<Option<Landing>>,
    scroll_drag: RefCell<Option<(Rc<ContainerNode>, i32)>>,
    scrolls: RefCell<Vec<ScrollAnimation>>,
    anchors: RefCell<Option<KeptAnchors>>,
    anchor_epoch: Cell<u64>,
    plans: RefCell<IdMap<usize, KeptPlan>>,
    inks: RefCell<IdMap<usize, KeptInk>>,
    inks_sweep_at: Cell<usize>,
}

#[derive(Clone, Copy)]
struct LastPress {
    at: Instant,
    x: i32,
    y: i32,
    count: u32,
}

#[derive(Clone)]
struct WaitingFocus {
    key: String,
    since: Instant,
}

struct ModalFocusCache {
    key: String,
    epoch: u64,
    answer: bool,
}

#[derive(Default)]
pub(crate) struct PointerState {
    hover: RefCell<Vec<HoverEntry>>,
    hover_ids: RefCell<IdSet<usize>>,
    pointer: Cell<Option<(i32, i32)>>,
    drag: RefCell<Option<Element>>,
    move_drag: RefCell<Option<(Element, i32, i32)>>,
    last_click: Cell<Option<(i32, i32)>>,
    deferred_click: Cell<Option<(i32, i32)>>,
    last_press: Cell<Option<LastPress>>,
    click_count: Cell<u32>,
    aux_down: Cell<[Option<(i32, i32)>; 3]>,
}

#[derive(Default)]
pub(crate) struct FocusState {
    focused: RefCell<Option<Weak<LeafNode<dyn Leaf>>>>,
    modals: Registry<ContainerNode>,
    open_modals: RefCell<Vec<OpenModal>>,
    settled_focus: RefCell<Option<String>>,
    waiting_focus: RefCell<Option<WaitingFocus>>,
    focusable: Registry<LeafNode<dyn Leaf>>,
    modal_focus: RefCell<Option<ModalFocusCache>>,
    global_key: RefCell<Option<Box<dyn Fn(u32) -> bool>>>,
    global_key_up: RefCell<Option<Box<dyn Fn(u32) -> bool>>>,
    key_capture: RefCell<Option<Box<dyn Fn(u32) -> bool>>>,
    window_keys: Registry<WindowKey>,
    ime_rect: RefCell<Option<Box<dyn Fn() -> Option<Rect>>>>,
    global_char: RefCell<Option<Box<dyn Fn(char) -> bool>>>,
    has_focusable: Cell<bool>,
    tab_focus: Cell<bool>,
    focus_names: RefCell<FocusNames>,
}

#[derive(Default)]
pub(crate) struct CacheState {
    underlay: RefCell<Option<Underlay>>,
    underlay_cover: Cell<usize>,
    underlay_stirred: Cell<bool>,
    kept_veil: Cell<usize>,
    layer_watch: RefCell<IdMap<usize, Watch>>,
    // Re-stir kept caches on the next frame after layout-dependent changes.
    stir_again: Cell<bool>,
    tapes: RefCell<IdMap<usize, RowTape>>,
    tape_bytes: Cell<usize>,
    tapes_sweep_at: Cell<usize>,
    tape_epoch: Cell<u64>,
}

#[derive(Default)]
pub(crate) struct WindowState {
    frame: FrameState,
    scroll: ScrollState,
    pointer: PointerState,
    focus: FocusState,
    cache: CacheState,
}

const OWED: Scoped<Cell<Option<Rect>>> = Scoped::new(|w| &w.engine.frame.owed);
const DIRTY: Scoped<Cell<bool>> = Scoped::new(|w| &w.engine.frame.dirty.0);
const FULL: Scoped<Cell<bool>> = Scoped::new(|w| &w.engine.frame.full.0);
const AFRESH: Scoped<Cell<bool>> = Scoped::new(|w| &w.engine.frame.afresh);
const FONTS: Scoped<Cell<u32>> = Scoped::new(|w| &w.engine.frame.fonts);
const SCALE: Scoped<Cell<f32>> = Scoped::new(|w| &w.engine.frame.scale);
const POLLED: Scoped<Registry<LeafNode<dyn Leaf>>> = Scoped::new(|w| &w.engine.frame.polled);
const LAZY: Scoped<Registry<element::LazyList>> = Scoped::new(|w| &w.engine.frame.lazy);
const LAZY_PENDING: Scoped<Cell<bool>> = Scoped::new(|w| &w.engine.frame.lazy_pending);
const EPOCH: Scoped<Cell<u64>> = Scoped::new(|w| &w.engine.frame.epoch);
const STRUCTURE: Scoped<Cell<bool>> = Scoped::new(|w| &w.engine.frame.structure);
const HAS_BACKDROPS: Scoped<Cell<bool>> = Scoped::new(|w| &w.engine.frame.has_backdrops);
const BACKDROP_REACH: Scoped<Cell<i32>> = Scoped::new(|w| &w.engine.frame.backdrop_reach);
const CAST_REACH: Scoped<Cell<i32>> = Scoped::new(|w| &w.engine.frame.cast_reach);
const BLURRED: Scoped<Registry<ContainerNode>> = Scoped::new(|w| &w.engine.frame.blurred);
const BLURRED_LEAVES: Scoped<Registry<LeafNode<dyn Leaf>>> = Scoped::new(|w| &w.engine.frame.blurred_leaves);
const UNCOPYABLE: Scoped<Registry<LeafNode<dyn Leaf>>> = Scoped::new(|w| &w.engine.frame.uncopyable);
const HAS_OUTSIDE_CLICKS: Scoped<Cell<bool>> = Scoped::new(|w| &w.engine.frame.has_outside_clicks);
const HAS_FIXED_BACKGROUNDS: Scoped<Cell<bool>> = Scoped::new(|w| &w.engine.frame.has_fixed_backgrounds);
const WIDGET_DAMAGE: Scoped<RefCell<damage::Damage>> = Scoped::new(|w| &w.engine.frame.widget_damage);
const BOUNDARIES: Scoped<RefCell<Vec<Weak<ContainerNode>>>> = Scoped::new(|w| &w.engine.frame.boundaries);

const SCROLLERS: Scoped<Registry<ContainerNode>> = Scoped::new(|w| &w.engine.scroll.scrollers);
const LANDING: Scoped<RefCell<Option<Landing>>> = Scoped::new(|w| &w.engine.scroll.landing);
const SCROLL_DRAG: Scoped<RefCell<Option<(Rc<ContainerNode>, i32)>>> = Scoped::new(|w| &w.engine.scroll.scroll_drag);
const SCROLLS: Scoped<RefCell<Vec<ScrollAnimation>>> = Scoped::new(|w| &w.engine.scroll.scrolls);
const KEPT_ANCHORS: Scoped<RefCell<Option<KeptAnchors>>> = Scoped::new(|w| &w.engine.scroll.anchors);
const ANCHOR_EPOCH: Scoped<Cell<u64>> = Scoped::new(|w| &w.engine.scroll.anchor_epoch);
const PLANS: Scoped<RefCell<IdMap<usize, KeptPlan>>> = Scoped::new(|w| &w.engine.scroll.plans);
const INKS: Scoped<RefCell<IdMap<usize, KeptInk>>> = Scoped::new(|w| &w.engine.scroll.inks);
const INKS_SWEEP_AT: Scoped<Cell<usize>> = Scoped::new(|w| &w.engine.scroll.inks_sweep_at);

const HOVER: Scoped<RefCell<Vec<HoverEntry>>> = Scoped::new(|w| &w.engine.pointer.hover);
const HOVER_IDS: Scoped<RefCell<IdSet<usize>>> = Scoped::new(|w| &w.engine.pointer.hover_ids);
const POINTER: Scoped<Cell<Option<(i32, i32)>>> = Scoped::new(|w| &w.engine.pointer.pointer);
const DRAG: Scoped<RefCell<Option<Element>>> = Scoped::new(|w| &w.engine.pointer.drag);
const MOVE_DRAG: Scoped<RefCell<Option<(Element, i32, i32)>>> = Scoped::new(|w| &w.engine.pointer.move_drag);
const LAST_CLICK: Scoped<Cell<Option<(i32, i32)>>> = Scoped::new(|w| &w.engine.pointer.last_click);
const LAST_PRESS: Scoped<Cell<Option<LastPress>>> = Scoped::new(|w| &w.engine.pointer.last_press);
const CLICK_COUNT: Scoped<Cell<u32>> = Scoped::new(|w| &w.engine.pointer.click_count);
const DEFERRED_CLICK: Scoped<Cell<Option<(i32, i32)>>> = Scoped::new(|w| &w.engine.pointer.deferred_click);
const AUX_DOWN: Scoped<Cell<[Option<(i32, i32)>; 3]>> = Scoped::new(|w| &w.engine.pointer.aux_down);

const MODALS: Scoped<Registry<ContainerNode>> = Scoped::new(|w| &w.engine.focus.modals);
const FOCUSABLE: Scoped<Registry<LeafNode<dyn Leaf>>> = Scoped::new(|w| &w.engine.focus.focusable);
const FOCUSED: Scoped<RefCell<Option<Weak<LeafNode<dyn Leaf>>>>> = Scoped::new(|w| &w.engine.focus.focused);
const OPEN_MODALS: Scoped<RefCell<Vec<OpenModal>>> = Scoped::new(|w| &w.engine.focus.open_modals);
const SETTLED_FOCUS: Scoped<RefCell<Option<String>>> = Scoped::new(|w| &w.engine.focus.settled_focus);
const WAITING_FOCUS: Scoped<RefCell<Option<WaitingFocus>>> = Scoped::new(|w| &w.engine.focus.waiting_focus);
const MODAL_FOCUS: Scoped<RefCell<Option<ModalFocusCache>>> = Scoped::new(|w| &w.engine.focus.modal_focus);
const GLOBAL_KEY: Scoped<RefCell<Option<Box<dyn Fn(u32) -> bool>>>> = Scoped::new(|w| &w.engine.focus.global_key);
const KEY_CAPTURE: Scoped<RefCell<Option<Box<dyn Fn(u32) -> bool>>>> = Scoped::new(|w| &w.engine.focus.key_capture);
const WINDOW_KEYS: Scoped<Registry<WindowKey>> = Scoped::new(|w| &w.engine.focus.window_keys);
const GLOBAL_KEY_UP: Scoped<RefCell<Option<Box<dyn Fn(u32) -> bool>>>> = Scoped::new(|w| &w.engine.focus.global_key_up);
const IME_RECT: Scoped<RefCell<Option<Box<dyn Fn() -> Option<Rect>>>>> = Scoped::new(|w| &w.engine.focus.ime_rect);
const GLOBAL_CHAR: Scoped<RefCell<Option<Box<dyn Fn(char) -> bool>>>> = Scoped::new(|w| &w.engine.focus.global_char);
const HAS_FOCUSABLE: Scoped<Cell<bool>> = Scoped::new(|w| &w.engine.focus.has_focusable);
const TAB_FOCUS: Scoped<Cell<bool>> = Scoped::new(|w| &w.engine.focus.tab_focus);
const FOCUS_NAMES: Scoped<RefCell<FocusNames>> = Scoped::new(|w| &w.engine.focus.focus_names);

const UNDERLAY: Scoped<RefCell<Option<Underlay>>> = Scoped::new(|w| &w.engine.cache.underlay);
const UNDERLAY_COVER: Scoped<Cell<usize>> = Scoped::new(|w| &w.engine.cache.underlay_cover);
const UNDERLAY_STIRRED: Scoped<Cell<bool>> = Scoped::new(|w| &w.engine.cache.underlay_stirred);
const KEPT_VEIL: Scoped<Cell<usize>> = Scoped::new(|w| &w.engine.cache.kept_veil);
const LAYER_WATCH: Scoped<RefCell<IdMap<usize, Watch>>> = Scoped::new(|w| &w.engine.cache.layer_watch);
const STIR_AGAIN: Scoped<Cell<bool>> = Scoped::new(|w| &w.engine.cache.stir_again);
const TAPES: Scoped<RefCell<IdMap<usize, RowTape>>> = Scoped::new(|w| &w.engine.cache.tapes);
const TAPE_BYTES: Scoped<Cell<usize>> = Scoped::new(|w| &w.engine.cache.tape_bytes);
const TAPES_SWEEP_AT: Scoped<Cell<usize>> = Scoped::new(|w| &w.engine.cache.tapes_sweep_at);
const TAPE_EPOCH: Scoped<Cell<u64>> = Scoped::new(|w| &w.engine.cache.tape_epoch);

pub(crate) fn note_lazy(list: &Rc<element::LazyList>) {
    LAZY.with(|lists| lists.add(list));
}

#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn epoch() -> u64 {
    EPOCH.get()
}

pub(crate) fn note_structure() {
    STRUCTURE.set(true);
    EPOCH.set(EPOCH.get() + 1);
}

pub(crate) fn note_boundary(c: &Rc<ContainerNode>) {
    BOUNDARIES.with(|noted| {
        let mut noted = noted.borrow_mut();
        let c = Rc::downgrade(c);
        if !noted.iter().any(|known| known.ptr_eq(&c)) { noted.push(c); }
    });
}

pub(crate) fn take_boundaries() -> Vec<Rc<ContainerNode>> {
    BOUNDARIES.take().iter().filter_map(Weak::upgrade).collect()
}

pub(crate) fn enable_backdrops(el: &Element, blur: i32) {
    HAS_BACKDROPS.set(true);
    BACKDROP_REACH.set(BACKDROP_REACH.get().max(raster::blur_support(blur)));
    note_blurred(el);
}

fn note_blurred(el: &Element) {
    match el {
        Element::Show(n) => note_blurred(&n.inner),
        Element::Reactive(n) => note_blurred(&n.inner.borrow()),
        Element::Container(c) => BLURRED.with(|list| list.add(c)),
        Element::Leaf(leaf) => BLURRED_LEAVES.with(|list| list.add(leaf)),
    }
}
pub(crate) fn enable_fixed_backgrounds() { HAS_FIXED_BACKGROUNDS.set(true); }
pub(crate) fn enable_outside_clicks() { HAS_OUTSIDE_CLICKS.set(true); }

pub(crate) fn invalidate() {
    FULL.set(true);
    forget_inks();
    stir_kept();
    request_update();
}

pub(crate) fn scale() -> f32 {
    match SCALE.get() {
        0.0 => 1.0,
        scale => scale,
    }
}

pub(crate) fn take_fonts() -> bool {
    let now = crate::text::changes();
    if FONTS.replace(now) == now {
        return false;
    }
    SCALE.set(crate::text::scale());
    crate::render::record::with(|record| record.fonts_changed(scale()));
    true
}

pub(crate) fn start_over() {
    AFRESH.set(true);
    invalidate();
}

fn forget_measures(root: &Element) {
    fn walk(el: &Element) {
        match el {
            Element::Show(n) => walk(&n.inner),
            Element::Reactive(n) => walk(&n.inner.borrow()),
            Element::Container(c) => {
                c.forget_layout();
                c.children.borrow().iter().for_each(walk);
            }
            Element::Leaf(leaf) => leaf.state.forget_measures(),
        }
    }
    walk(root);
    release_render_caches(root);
    forget_plans();
    forget_tapes();
    forget_underlay();
    note_structure();
}

pub(crate) fn request_update() {
    if !DIRTY.replace(true) && crate::window::current().is_some() {
        win::request_frame();
    }
}

thread_local! {
    static WITHIN: Cell<usize> = const { Cell::new(0) };
}

/// Scopes invalidations under `upto` so keyed-list row updates don't re-dirty up to root.
pub(crate) fn within(upto: &Element, f: impl FnOnce()) {
    struct Restore(usize);
    impl Drop for Restore {
        fn drop(&mut self) {
            WITHIN.set(self.0);
        }
    }
    let _restore = Restore(WITHIN.replace(id_of(upto)));
    f()
}

fn ends_at_root(top: Option<&Element>, link: &element::Link, none_root_ok: bool) -> bool {
    match (top, win::root()) {
        (Some(top), Some(root)) => top.same(&root),
        (None, Some(root)) => std::ptr::eq(link, root.link()),
        (_, None) => none_root_ok,
    }
}

pub(crate) fn invalidate_link(link: &element::Link) {
    plans_touched(link);
    inks_climb(link);
    let upto = WITHIN.get();
    if upto != 0 && mark_within(link, upto) {
        return;
    }
    stir_kept_link(link);
    let mut was = link.dirty.replace(true);
    let mut parent = link.parent();
    let mut top = None;
    let mut joined = false;
    while let Some(node) = parent {
        // Already marked with a holder above it: the rest of the path is marked too.
        if was { joined = true; break; }
        if let Element::Container(c) = &node {
            c.mark_child(top.as_ref().map_or(link, |below: &Element| below.link()));
        }
        was = node.link().dirty.replace(true);
        parent = node.link().parent();
        top = Some(node);
    }
    if !joined && !ends_at_root(top.as_ref(), link, false) {
        // The chain must end at the window's root; a node not walked yet has no holder recorded.
        FULL.set(true);
        stir_kept();
    }
    request_update();
}

pub(crate) fn invalidate_within(link: &element::Link, upto: &Element) {
    within(upto, || invalidate_link(link));
}

fn mark_within(link: &element::Link, upto: usize) -> bool {
    if !under(link, upto) {
        return false;
    }
    stir_kept_link(link);
    link.dirty.set(true);
    let mut below: Option<Element> = None;
    let mut parent = link.parent();
    while let Some(node) = parent {
        if let Element::Container(c) = &node {
            c.mark_child(below.as_ref().map_or(link, |el: &Element| el.link()));
        }
        node.link().dirty.set(true);
        if id_of(&node) == upto { break; }
        parent = node.link().parent();
        below = Some(node);
    }
    true
}

fn under(link: &element::Link, upto: usize) -> bool {
    let mut parent = link.parent();
    while let Some(node) = parent {
        if id_of(&node) == upto { return true; }
        parent = node.link().parent();
    }
    false
}

/// Links unparented nodes under `el` to `parent`; propagates pre-adoption dirty marks upward.
pub(crate) fn link_subtree(el: &Element, parent: &Element) -> bool {
    if !el.link().adopt(parent) { return false; }
    crate::stats::work::add(crate::stats::work::ADOPTED, 1);
    if el.link().casts.get() { tell_casts(parent); }
    link_children(el);
    true
}

fn link_children(el: &Element) {
    let mark = |child: &Element| {
        if link_subtree(child, el) && child.link().dirty.get() { el.link().dirty.set(true); }
    };
    match el {
        Element::Container(c) => {
            if c.scroll.get().is_some() { SCROLLERS.with(|list| list.add(c)); }
            if c.modal.get() { MODALS.with(|list| list.add(c)); }
            if c.backdrop_blur.get() > 0 { BLURRED.with(|list| list.add(c)); }
            for (index, child) in c.children.borrow().iter().enumerate() {
                child.link().slot.set(index as u32);
                if link_subtree(child, el) && child.link().dirty.get() {
                    el.link().dirty.set(true);
                    c.mark_child(child.link());
                }
            }
        }
        Element::Show(n) => mark(&n.inner),
        Element::Reactive(n) => mark(&n.inner.borrow()),
        Element::Leaf(leaf) => {
            if leaf.state.polls() { POLLED.with(|list| list.add(leaf)); }
            if leaf.state.focus_key().is_some() { FOCUSABLE.with(|list| list.add(leaf)); }
            if leaf.box_.backdrop_blur.get() > 0 { BLURRED_LEAVES.with(|list| list.add(leaf)); }
            if !leaf.state.scroll_copy_safe() { UNCOPYABLE.with(|list| list.add(leaf)); }
        }
    }
}

fn mark_polled() {
    if POLLED.with(Registry::is_empty) { return; }
    for leaf in POLLED.with(Registry::live) {
        // Already-dirty leaves are hidden and will be visited when shown.
        if !leaf.box_.link.dirty.get() && leaf.state.poll_due(&leaf.box_) { invalidate_link(&leaf.box_.link); }
    }
}

/// On cross-thread wakeup, signal listeners already dirtied their nodes; only polled leaves need marking.
pub(crate) fn woke() {
    mark_polled();
}

pub(crate) fn listener(f: impl Fn() + 'static) -> crate::signal::Listener {
    match crate::window::current() {
        Some(owner) => crate::signal::listener(move || {
            if let Some(owner) = owner.upgrade() {
                crate::window::enter(&owner, &f);
            }
        }),
        None => crate::signal::listener(f),
    }
}

pub(crate) fn invalidate_region(rect: Rect) {
    stir_kept();
    damage_region(rect);
}

pub(crate) fn invalidate_region_of(el: &Element, rect: Rect) {
    stir_kept_at(el);
    damage_region(rect);
}

fn damage_region(rect: Rect) {
    let wake = WIDGET_DAMAGE.with(|damage| {
        let mut damage = damage.borrow_mut();
        let wake = damage.rects.is_empty();
        damage.add(rect);
        wake && !damage.rects.is_empty()
    });
    if wake {
        win::request_frame();
    }
}

pub(crate) fn root_bg(root: &Element) -> u32 {
    root.with_box(|s| s.bg.get())
        .or_else(|| crate::popup::app_root(root).and_then(|app| app.with_box(|s| s.bg.get())))
        .unwrap_or_else(crate::look::window)
}

pub(crate) fn host_root_bg() -> u32 {
    crate::win::root().as_ref().map(root_bg).unwrap_or_else(crate::look::window)
}

pub(crate) fn id_of(el: &Element) -> usize {
    match el {
        Element::Container(n) => Rc::as_ptr(n) as usize,
        Element::Show(n) => Rc::as_ptr(n) as usize,
        Element::Reactive(n) => Rc::as_ptr(n) as usize,
        Element::Leaf(n) => Rc::as_ptr(n) as *const () as usize,
    }
}

pub(crate) const DEFAULT_FG: u32 = crate::look::AUTO;

pub(crate) fn mix(fg: u32, bg: u32, a: f32) -> u32 {
    let a = a.clamp(0.0, 1.0);
    let r = (((fg >> 16) & 0xFF) as f32 * a + ((bg >> 16) & 0xFF) as f32 * (1.0 - a)) as u32;
    let g = (((fg >> 8) & 0xFF) as f32 * a + ((bg >> 8) & 0xFF) as f32 * (1.0 - a)) as u32;
    let b = ((fg & 0xFF) as f32 * a + (bg & 0xFF) as f32 * (1.0 - a)) as u32;
    (r << 16) | (g << 8) | b
}

#[derive(Clone)]
pub(crate) enum PaintOrder<'a> {
    Plain(std::slice::Iter<'a, Element>),
    Sorted { children: &'a [Element], order: Rc<[u32]>, run: std::ops::Range<usize>, at: std::ops::Range<usize> },
}

impl<'a> Iterator for PaintOrder<'a> {
    type Item = &'a Element;
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Plain(items) => items.next(),
            Self::Sorted { children, order, run, at } => {
                at.map(|i| order[i] as usize).find(|child| run.contains(child)).map(|child| &children[child])
            }
        }
    }
}

impl DoubleEndedIterator for PaintOrder<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        match self {
            Self::Plain(items) => items.next_back(),
            Self::Sorted { children, order, run, at } => {
                at.rev().map(|i| order[i] as usize).find(|child| run.contains(child)).map(|child| &children[child])
            }
        }
    }
}

pub(crate) fn restack(el: &Element) {
    let mut parent = el.link().parent();
    while let Some(node) = parent {
        if let Element::Container(c) = &node {
            c.forget_children();
            return;
        }
        parent = node.link().parent();
    }
}

pub(crate) fn stacked<'a>(c: &ContainerNode, children: &'a [Element]) -> PaintOrder<'a> {
    stacked_run(c, children, 0..children.len())
}

pub(crate) fn stacked_run<'a>(c: &ContainerNode, children: &'a [Element], run: std::ops::Range<usize>) -> PaintOrder<'a> {
    if c.in_order() { return PaintOrder::Plain(children[run].iter()); }
    let (children, run, order) = if run.len() < children.len() && children.len() > SORTED_WHOLE {
        let children = &children[run];
        (children, 0..children.len(), paint_order(children))
    } else {
        let order = c.order_of(children);
        debug_assert!(order == paint_order(children), "children stack differently and their holder was not told (engine::restack)");
        (children, run, order)
    };
    match order {
        None => PaintOrder::Plain(children[run].iter()),
        Some(order) => PaintOrder::Sorted { at: 0..order.len(), children, order, run },
    }
}

/// A list of more children than this is not kept sorted: what is asked of it is a few rows.
const SORTED_WHOLE: usize = 64;

fn height_of(el: &Element) -> (i32, bool) {
    el.with_box(|s| (s.z_index.get(), s.abs.get().is_some()))
}

pub(crate) fn paint_order(children: &[Element]) -> Option<Rc<[u32]>> {
    let mut previous = (i32::MIN, false);
    let sorted = children.iter().all(|child| {
        let next = height_of(child);
        next >= std::mem::replace(&mut previous, next)
    });
    if sorted { return None; }
    let mut order: Vec<u32> = (0..children.len() as u32).collect();
    order.sort_by_cached_key(|&i| height_of(&children[i as usize]));
    Some(order.into())
}

/// (elements, property bindings) in the current window's tree, hidden subtrees included.
pub(crate) fn tree_counts() -> (u64, u64) {
    fn walk(el: &Element, counts: &mut (u64, u64)) {
        counts.0 += 1;
        if let Some(style) = el.box_style() { counts.1 += style.bindings.len() as u64; }
        match el {
            Element::Container(c) => for child in c.children.borrow().iter() { walk(child, counts); },
            Element::Show(n) => walk(&n.inner, counts),
            Element::Reactive(n) => walk(&n.inner.borrow(), counts),
            _ => {}
        }
    }
    let mut counts = (0, 0);
    if let Some(root) = win::root() { walk(&root, &mut counts); }
    counts
}

pub(crate) fn tree_census() -> u64 {
    fn size(el: &Element) -> u64 {
        1 + match el {
            Element::Container(c) => c.children.borrow().iter().map(size).sum(),
            Element::Show(n) => size(&n.inner),
            Element::Reactive(n) => size(&n.inner.borrow()),
            Element::Leaf(_) => 0,
        }
    }
    fn first_text(el: &Element) -> Option<String> {
        match el {
            Element::Container(c) => c.children.borrow().iter().find_map(first_text),
            Element::Show(n) => first_text(&n.inner),
            Element::Reactive(n) => first_text(&n.inner.borrow()),
            Element::Leaf(_) => el
                .with_leaf::<element::TextNode, _>(|_, n| n.value.borrow().chars().take(32).collect::<String>())
                .filter(|text| !text.trim().is_empty()),
        }
    }
    fn walk(el: &Element, depth: usize, floor: u64, out: &mut String) {
        use std::fmt::Write;
        let count = size(el);
        if count < floor { return; }
        let kind = match el {
            Element::Container(c) => format!("{} of {}", if c.vertical { "column" } else { "row" }, c.children.borrow().len()),
            Element::Show(_) => "show".into(),
            Element::Reactive(_) => "reactive".into(),
            Element::Leaf(_) => "leaf".into(),
        };
        let r = el.rect();
        let hidden = if el.hidden() { " hidden" } else { "" };
        let text = first_text(el).unwrap_or_default();
        let _ = writeln!(out, "census {:depth$}{count} {kind}{hidden} [{},{} {}x{}] {text:?}", "", r.x, r.y, r.w, r.h);
        match el {
            Element::Container(c) => for child in c.children.borrow().iter() { walk(child, depth + 1, floor, out); },
            Element::Show(n) => walk(&n.inner, depth + 1, floor, out),
            Element::Reactive(n) => walk(&n.inner.borrow(), depth + 1, floor, out),
            Element::Leaf(_) => {}
        }
    }
    let Some(root) = win::root() else { return 0 };
    let total = size(&root);
    let mut out = String::new();
    walk(&root, 0, (total / 100).max(1), &mut out);
    eprint!("{out}");
    total
}

#[cfg(test)]
thread_local! {
    static TEST_WINDOW: Cell<(i32, i32)> = const { Cell::new((1 << 20, 1 << 20)) };
    static NOTED: Cell<u64> = const { Cell::new(0) };
    static MADE_PLANS: Cell<u64> = const { Cell::new(0) };
    static INK_WALKS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    static REUSED_ANCHORS: Cell<u64> = const { Cell::new(0) };
    static TAPES_OFF: Cell<bool> = const { Cell::new(false) };
    static REPLAYED_ROWS: Cell<u64> = const { Cell::new(0) };
    static TAPE_CHECK_ON: Cell<bool> = const { Cell::new(false) };
    static TAPE_CHECK_FAILS: Cell<u64> = const { Cell::new(0) };
    static MOVED: RefCell<Vec<(Rect, i32)>> = const { RefCell::new(Vec::new()) };
    static HANDED: RefCell<Vec<Vec<Rect>>> = const { RefCell::new(Vec::new()) };
    static FROM_ROOT: RefCell<Vec<Rect>> = const { RefCell::new(Vec::new()) };
    static ALONE_DRAWN: RefCell<Vec<Rect>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn window_rect() -> Rect {
    #[cfg(test)]
    let (w, h) = if crate::window::current().is_none() { TEST_WINDOW.get() } else { win::size() };
    #[cfg(not(test))]
    let (w, h) = win::size();
    Rect { x: 0, y: 0, w, h }
}

pub(crate) fn add_rect(dmg: &mut damage::Damage, r: Rect) {
    let r = r.intersect(window_rect());
    if r.w > 0 && r.h > 0 {
        dmg.add(r);
    }
}

fn edge_ink(el: &Element) -> i32 {
    let Some(s) = el.box_style() else { return 0 };
    if s.background_image.get().is_some() || s.background_linear.borrow().is_some() {
        return i32::MAX / 2;
    }
    let borders = [s.ring.get(), s.b_top.get(), s.b_right.get(), s.b_bottom.get(), s.b_left.get()];
    borders.iter().flatten().map(|(width, _)| *width).fold(s.radius.get(), i32::max)
}

fn add_rect_change(dmg: &mut damage::Damage, old: Rect, new: Rect, edge: i32) {
    if old == new {
        return;
    }
    if old.w <= 0 || old.h <= 0 {
        add_rect(dmg, new.inflate(1));
        return;
    }
    if new.w <= 0 || new.h <= 0 {
        add_rect(dmg, old.inflate(1));
        return;
    }
    if old.x == new.x && old.y == new.y && old.w == new.w {
        let top = (old.h.min(new.h) - edge).max(0);
        let bottom = old.h.max(new.h);
        if bottom > top {
            dmg.add(Rect { x: old.x, y: old.y + top, w: old.w, h: bottom - top });
        }
    } else if old.x == new.x && old.y == new.y && old.h == new.h {
        let left = (old.w.min(new.w) - edge).max(0);
        let right = old.w.max(new.w);
        if right > left {
            dmg.add(Rect { x: old.x + left, y: old.y, w: right - left, h: old.h });
        }
    } else {
        dmg.add(old.inflate(1));
        dmg.add(new.inflate(1));
    }
}

#[cfg(test)]
thread_local! {
    static LOOKS: Cell<u64> = const { Cell::new(0) };
}

pub(crate) const INDEXED_CHILDREN: usize = 32;

pub(crate) fn child_range(c: &ContainerNode, kids: &[Element], clip: Rect) -> std::ops::Range<usize> {
    if !c.vertical || kids.len() < INDEXED_CHILDREN { return 0..kids.len(); }
    let offset = c.scroll_shift.borrow().as_ref().map_or(0, |shift| -shift.y.get());
    let origin = c.rect.get().y - offset;
    let mut cached = c.cold_mut().borrow_mut(|c| &c.child_y);
    let index = cached.get_or_insert_with(Default::default);
    if index.count != kids.len() {
        *index = crate::style::ChildEdges { edges: Vec::with_capacity(kids.len()), count: kids.len(), unordered: false };
    }
    // Incrementally extend the index so edits near the end keep the known prefix.
    if !index.unordered && index.edges.len() < kids.len() {
        let (mut top, mut end) = index.edges.last().copied().unwrap_or((i32::MIN, i32::MIN));
        for child in &kids[index.edges.len()..] {
            if !child.hidden() {
                let rect = cast_rect(child);
                let next = rect.y - origin;
                if next < top {
                    index.edges.clear();
                    index.unordered = true;
                    break;
                }
                top = next;
                end = end.max(next + rect.h);
            }
            index.edges.push((top, end));
        }
    }
    if index.unordered { return 0..kids.len(); }
    let edges = &index.edges;
    let top = clip.y - origin;
    let bottom = top + clip.h;
    let start = edges.partition_point(|edge| edge.1 <= top);
    let end = edges.partition_point(|edge| edge.0 < bottom);
    start.min(end)..end
}

/// Like `union_rect`, but also includes overflowing in-flow children (used when an element disappears).
pub(crate) fn ink_rect(el: &Element) -> Rect {
    let mut r = union_rect(el);
    let mut grow = |child: &Element| {
        if child.hidden() { return; }
        let c = ink_rect(child);
        if c.w <= 0 || c.h <= 0 { return; }
        r = if r.w <= 0 || r.h <= 0 { c } else { r.union(c) };
    };
    match el {
        Element::Container(c) if !c.clips() => {
            for child in c.children.borrow().iter() { grow(child); }
        }
        Element::Show(n) if n.value.get() => grow(&n.inner),
        Element::Reactive(n) => grow(&n.inner.borrow()),
        _ => {}
    }
    r
}

pub(crate) fn union_rect(el: &Element) -> Rect {
    let r = local_union_rect(el);
    match el.box_style().map(|s| s.transform.get()) {
        Some(t) if !t.is_identity() => t.bounds(el.rect(), r),
        _ => r,
    }
}

fn inks_in(el: &Element, r: Rect) -> bool {
    let (style, holds_abs) = match el {
        Element::Show(n) if n.value.get() => return inks_in(&n.inner, r),
        Element::Show(_) => return intersects(union_rect(el), r),
        Element::Reactive(n) => return inks_in(&n.inner.borrow(), r),
        Element::Container(c) => (&c.box_, c.may_hold_abs() && !c.clips()),
        Element::Leaf(n) => (&n.box_, false),
    };
    let cold = style.has_cold();
    if cold && !style.transform.get().is_identity() { return intersects(union_rect(el), r); }
    if intersects(style.rect.get(), r) { return true; }
    (holds_abs || cold && !style.shadows.borrow().is_empty()) && intersects(local_union_rect(el), r)
}

pub(crate) fn local_union_rect(el: &Element) -> Rect {
    let mut r = el.rect();
    match el {
        Element::Container(c) => {
            if c.may_hold_abs() && !c.clips() {
                for child in c.children.borrow().iter() {
                    if child.abs().is_some() && !child.hidden() {
                        r = r.union(union_rect(child));
                    }
                }
            }
        }
        Element::Show(n) => {
            if n.value.get() {
                return union_rect(&n.inner);
            }
        }
        Element::Reactive(n) => return union_rect(&n.inner.borrow()),
        _ => {}
    }
    el.with_box(|s| s.shadows.borrow().iter().fold(r, |all, shadow| all.union(shadow.reach(s.rect.get()))))
}

/// `union_rect` expanded with drop shadows cast by in-flow descendants.
pub(crate) fn cast_rect(el: &Element) -> Rect {
    let r = local_cast_rect(el);
    match el.box_style().map(|s| s.transform.get()) {
        Some(t) if !t.is_identity() => t.bounds(el.rect(), r),
        _ => r,
    }
}

fn local_cast_rect(el: &Element) -> Rect {
    let r = local_union_rect(el);
    if !el.link().casts.get() { return r; }
    match el {
        Element::Show(n) if n.value.get() => cast_rect(&n.inner),
        Element::Reactive(n) => cast_rect(&n.inner.borrow()),
        Element::Container(c) if !c.clips() => c.children.borrow().iter()
            .filter(|child| child.link().casts.get() && !child.hidden())
            .map(cast_rect)
            .filter(|cast| cast.w > 0 && cast.h > 0)
            .fold(r, |all, cast| all.union(cast)),
        _ => r,
    }
}

fn casts_in(el: &Element, r: Rect) -> bool {
    if inks_in(el, r) { return true; }
    if !el.link().casts.get() || !intersects(union_rect(el).inflate(CAST_REACH.get()), r) { return false; }
    match el {
        Element::Show(n) => n.value.get() && casts_in(&n.inner, r),
        Element::Reactive(n) => casts_in(&n.inner.borrow(), r),
        Element::Container(c) if c.clips() => false,
        Element::Container(c) if c.transform.get().is_identity() => c.children.borrow().iter()
            .any(|child| child.link().casts.get() && !child.hidden() && casts_in(child, r)),
        _ => intersects(cast_rect(el), r),
    }
}

fn tell_casts(el: &Element) {
    let mut node = Some(el.clone());
    while let Some(el) = node {
        if el.link().casts.replace(true) { return; }
        node = el.link().parent();
    }
}

pub(crate) fn shadows_changed(el: &Element, shadows: &crate::Shadows) {
    match el {
        Element::Show(n) => return shadows_changed(&n.inner, shadows),
        Element::Reactive(n) => return shadows_changed(&n.inner.borrow(), shadows),
        _ => {}
    }
    for shadow in shadows.iter().filter(|shadow| !shadow.inset) {
        let far = shadow.x.abs().max(shadow.y.abs()) + shadow.spread + raster::blur_support(shadow.blur);
        CAST_REACH.set(CAST_REACH.get().max(far));
        tell_casts(el);
    }
    if el.link().casts.get() { recast(el.link()); }
}

/// Clears ancestor child indices up to the first clipper because descendant shadow bounds changed.
pub(crate) fn recast(link: &element::Link) {
    let mut parent = link.parent();
    while let Some(node) = parent {
        if let Element::Container(c) = &node {
            c.clear_child_index();
            if c.clips() { return; }
        }
        parent = node.link().parent();
    }
}

fn hover_paints(el: &Element) -> bool {
    el.with_box(|s| crate::look::answers(s) || !s.hover.borrow().is_empty())
}

fn resolved_style(s: &crate::style::BoxStyle, hovered: bool) -> crate::element::Style {
    resolved(s, hovered, false)
}

fn resolved(s: &crate::style::BoxStyle, hovered: bool, focused: bool) -> crate::element::Style {
    let hovered = hovered && !s.disabled.get();
    let bg = s.bg.get().or_else(|| crate::look::background(s, hovered, focused));
    let mut st = crate::element::Style {
        bg,
        bg_alpha: s.bg_alpha.get(),
        fg: s.fg.get(),
        radius: s.radius.get(),
        ring: match s.ring.get() {
            Some((width, crate::look::AUTO)) => Some((width, crate::look::on(s.parent_bg.get()).accent)),
            ring => ring.or_else(|| crate::look::outline(s)),
        },
    };
    if hovered {
        for patch in s.hover.borrow().iter() {
            (patch.run)(&mut st);
        }
    }
    st
}

pub(crate) fn resolved_style_with_focus(el: &Element, s: &crate::style::BoxStyle, hovered: bool) -> crate::element::Style {
    let ring = match el {
        Element::Leaf(leaf) => leaf.state.focus_ring(),
        _ => None,
    };
    let mut st = resolved(s, hovered, ring.is_some());
    st.ring = match ring.flatten() {
        // The app's border stays, and a field it left bare has no box to draw a ring around.
        Some((width, crate::look::AUTO)) => st.ring.or_else(|| {
            let boxed = st.bg.is_some() && st.bg_alpha > 0.0;
            boxed.then(|| (width, crate::look::on(s.parent_bg.get()).accent))
        }),
        ring => ring.or(st.ring),
    };
    st
}

fn intersects(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

fn shows_in(el: &Element, root: &Element, region: Rect) -> bool {
    if el.hidden() { return false; }
    let mut node = el.clone();
    while !node.same(root) {
        let Some(holder) = node.link().parent() else { return false };
        if !holds(&holder, &node) { return false; }
        match &holder {
            Element::Show(n) if !n.value.get() => return false,
            Element::Container(c) => {
                if !c.shown.get() || (c.clips() && !intersects(c.rect.get(), region)) { return false; }
            }
            _ => {}
        }
        node = holder;
    }
    true
}

/// Whether `holder` still holds `node`: one that left the tree keeps the holder it had.
fn holds(holder: &Element, node: &Element) -> bool {
    match holder {
        Element::Container(c) => {
            let children = c.children.borrow();
            children.get(node.link().slot.get() as usize).is_some_and(|at| at.same(node))
                || children.iter().any(|at| at.same(node))
        }
        Element::Show(n) => n.inner.same(node),
        Element::Reactive(n) => n.inner.borrow().same(node),
        Element::Leaf(_) => false,
    }
}

pub fn mount() {
    take_fonts();
    crate::look::follow_system();
    forget_underlay();
    invalidate();
    EPOCH.set(EPOCH.get() + 1);
    KEPT_ANCHORS.set(None);
    forget_plans();
    forget_inks();
    forget_tapes();
    let Some(root) = win::root() else { return };
    release_hidden_caches(&root);
    SCROLL_DRAG.with(|d| *d.borrow_mut() = None);
    MOVE_DRAG.with(|d| *d.borrow_mut() = None);
    SCROLLS.with(|s| s.borrow_mut().clear());
    let (w, h) = win::size();
    let bg = root_bg(&root);
    settle_focus(&root, true);
    let old = HOVER.with(|h| std::mem::take(&mut *h.borrow_mut()));
    HOVER_IDS.with(|h| h.borrow_mut().clear());
    notify_hover(old.iter().map(|e| &e.el), false);
    raster::fill(Rect { x: 0, y: 0, w, h }, bg);
    layout::layout_root(&root, w, h, bg);
    // Link parents before building lazy rows so lazy lists can find their containers on first mount.
    link_children(&root);
    build_lazy_rows(&root, bg, &mut damage::Damage::new(), &mut Vec::new(), &mut Vec::new(), None);
    paint(&root, bg, DEFAULT_FG, false);
    win::blit(Rect { x: 0, y: 0, w, h });
    if let Some((x, y)) = POINTER.with(|p| p.get()) {
        hover(x, y);
    }
}

pub(crate) fn resize_surface() {
    let Some(root) = win::root() else { return };
    win::note_viewport();
    let (w, h) = win::size();
    let bg = root_bg(&root);
    let anchors = if tree_unlinked() {
        let mut anchors = Vec::new();
        capture_scroll(&root, &mut anchors);
        anchors
    } else {
        capture_known_scrolls(&root)
    };
    // This layout notes nothing it writes.
    forget_inks();
    layout::layout_root(&root, w, h, bg);
    let mut damage = damage::Damage::new();
    restore_scroll(&root, anchors, &mut damage);
    build_lazy_rows(&root, bg, &mut damage, &mut Vec::new(), &mut Vec::new(), None);
    if let Some((x, y)) = POINTER.with(|p| p.get()) {
        sample_hover(&root, x, y, false);
    }
    damage.add(Rect { x: 0, y: 0, w, h });
    repaint_damage(&root, bg, &damage);
    // What follows `win::viewport` goes into this frame, not the next.
    if DIRTY.get() { update_frame(); }
}

/// Lays out `root` into a viewport of `w` by `h` pixels (for headless testing).
pub fn layout_tree(root: &Element, w: i32, h: i32) -> i32 {
    forget_inks();
    layout::layout_root(root, w, h, root_bg(root))
}