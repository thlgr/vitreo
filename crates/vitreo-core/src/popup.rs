//! The window's top layer (CSS `position: fixed` in the top layer) and popovers anchored to
//! another element's laid-out rect, with flip and clamp like a web popover positioner.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use crate::element::{ContainerNode, Element, Rect, WeakElement};
use crate::leaf::Leaf;
use crate::style::{keys, BoxStyle, Property};
use crate::window::Scoped;

/// Which side of the anchor a popover opens on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Top,
    Bottom,
    Left,
    Right,
}

/// Alignment along the anchor's edge: `Start` lines up the left (or top) edges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Start,
    Center,
    End,
}

/// Where a popover sits relative to its anchor (Base UI `side`/`align`/`sideOffset`;
/// `padding` is the collision padding kept from the window edges).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub side: Side,
    pub align: Align,
    pub offset: i32,
    pub padding: i32,
}

impl Placement {
    /// `side`/`align` with Base UI's defaults: a 4px gap and 5px collision padding.
    pub const fn new(side: Side, align: Align) -> Self {
        Self { side, align, offset: 4, padding: 5 }
    }

    pub const fn offset(self, offset: i32) -> Self {
        Self { offset, ..self }
    }

    pub const fn padding(self, padding: i32) -> Self {
        Self { padding, ..self }
    }
}

#[derive(Default)]
pub(crate) struct WindowState {
    root: RefCell<Option<Rc<ContainerNode>>>,
    pending: RefCell<Vec<(Element, SlotRef)>>,
    // Each top-layer element with the life of its placeholder.
    placed: RefCell<Vec<(usize, SlotRef)>>,
    anchors: RefCell<Vec<(usize, Rect, Placement)>>,
    tip: RefCell<Option<Tip>>,
}

const ROOT: Scoped<RefCell<Option<Rc<ContainerNode>>>> = Scoped::new(|window| &window.popup.root);
const PENDING: Scoped<RefCell<Vec<(Element, SlotRef)>>> = Scoped::new(|window| &window.popup.pending);
const PLACED: Scoped<RefCell<Vec<(usize, SlotRef)>>> = Scoped::new(|window| &window.popup.placed);
const TIP: Scoped<RefCell<Option<Tip>>> = Scoped::new(|window| &window.popup.tip);
const ANCHORS: Scoped<RefCell<Vec<(usize, Rect, Placement)>>> = Scoped::new(|window| &window.popup.anchors);

thread_local! {
    static EVENT_RECT: Cell<Rect> = const { Cell::new(Rect { x: 0, y: 0, w: 0, h: 0 }) };
}

/// The window rect of the element whose handler is running (`on_click`, `on_pointer_down`,
/// `on_context_menu`, `on_hover`, `on_key`, an input's `on_change` and `on_submit`): the trigger
/// a popover anchors to.
pub fn event_rect() -> Rect {
    EVENT_RECT.with(Cell::get)
}

pub(crate) fn set_event_rect(r: Rect) {
    EVENT_RECT.with(|c| c.set(r));
}

/// Placeholder keeping a top-layer element alive while mounted in the tree.
struct Slot {
    _el: Element,
    /// Whoever holds it without having it among its children (`hang`).
    holder: RefCell<Option<WeakElement>>,
}

type SlotRef = Weak<crate::leaf::LeafNode<dyn Leaf>>;

impl Leaf for Slot {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn natural_width(&self, _box: &BoxStyle) -> i32 {
        0
    }
    fn layout_height(&self, _box: &BoxStyle, _width: i32, _offered: Option<i32>) -> i32 {
        0
    }
    fn paint(&self, _box: &BoxStyle, _fg: u32) {}
}

impl Element {
    /// Moves this element into the window's top layer (CSS top layer / `position: fixed`): it
    /// paints above everything, is hit first, is never clipped by the ancestors it is written
    /// in, and its `abs_*` edges are relative to the window. Returns a hidden placeholder to
    /// put where the element was written. Give the element its own `.visible(...)`: the
    /// placeholder's ancestors do not hide it.
    pub fn top_layer(self) -> Element {
        // The pass that follows adds it to the top layer and links it there (`flush`): nothing
        // else in the tree has to be looked at.
        crate::engine::request_update();
        crate::engine::note_structure();
        let slot = crate::leaf::leaf(Slot { _el: self.clone(), holder: RefCell::default() });
        slot.with_box(|s| s.shown.set(false));
        if let Element::Leaf(node) = &slot {
            PENDING.with(|p| p.borrow_mut().push((self, Rc::downgrade(node))));
        }
        slot
    }

    /// `top_layer` positioned next to `anchor` (a window rect, e.g. `vitreo::event_rect()` saved
    /// by the trigger's handler) on `placement.side`, flipping to the opposite side or
    /// alignment when it would leave the window, then clamped inside it.
    pub fn popover(self, anchor: impl Into<Property<Rect>>, placement: Placement) -> Element {
        fn one(this: Element, anchor: Property<Rect>, placement: Placement) -> Element {
            let anchor = match anchor.into() {
                Property::Value(rect) => Property::Value((rect, placement)),
                Property::Dynamic(mut rect) => Property::Dynamic(Box::new(move || (rect(), placement))),
            };
            this.popover_at(anchor)
        }
        one(self, anchor.into(), placement)
    }

    fn popover_at(self, anchor: Property<(Rect, Placement)>) -> Element {
        let id = crate::engine::id_of(&self);
        self.property(anchor, keys::ANCHOR, true, move |_, (rect, placement), _| set_anchor(id, rect, placement))
            .top_layer()
    }

    /// A tooltip: after a hover delay (600 ms; instant right after another tooltip closed) the
    /// window's single tooltip shows `text` above this element (`tooltip_side` for another
    /// side). Leaving or pressing hides it. `text` may be a closure (live while shown) and may
    /// hold `\n` line breaks.
    pub fn tooltip(self, text: impl Into<Property<String>>) -> Element {
        self.tooltip_side(Side::Top, text)
    }

    pub fn tooltip_side(self, side: Side, text: impl Into<Property<String>>) -> Element {
        self.tooltip_as(side, false, text.into())
    }

    /// A `tooltip` the pointer may go onto, which keeps it open: it stays for 100 ms after the
    /// pointer leaves the element.
    pub fn tooltip_hoverable(self, text: impl Into<Property<String>>) -> Element {
        self.tooltip_as(Side::Top, true, text.into())
    }

    fn tooltip_as(self, side: Side, holds: bool, text: Property<String>) -> Element {
        fn one(this: Element, side: Side, holds: bool, text: Property<String>) -> Element {
            let source = crate::access::source(text);
            this.access_tip(source.clone());
            let of = this.target().downgrade();
            let told = move |inside: bool| tip_hover(inside.then(|| TipOf::Element(of.clone())), &source, side, holds);
            this.with_box(|s| *s.cold_mut().borrow_mut(|c| &c.on_tip) = Some(Box::new(told)));
            this
        }
        one(self, side, holds, text)
    }
}

use crate::access::Source;

enum TipOf {
    Element(crate::element::WeakElement),
    Place(Rect),
}

impl TipOf {
    fn rect(&self) -> Option<Rect> {
        match self {
            TipOf::Element(el) => el.upgrade().map(|el| el.rect()),
            TipOf::Place(rect) => Some(*rect),
        }
    }
}

#[derive(Clone)]
struct Tip {
    open: crate::Signal<bool>,
    at: crate::Signal<(Rect, Placement)>,
    version: crate::Signal<u64>,
    source: Rc<RefCell<Option<Source>>>,
    of: Rc<RefCell<Option<TipOf>>>,
    serial: Rc<Cell<u64>>,
    closed: Rc<Cell<Option<crate::clock::Instant>>>,
    /// The pointer may go onto the one shown (`tooltip_hoverable`).
    holds: crate::Signal<bool>,
    /// The tooltip box in the top layer, kept above every popover opened after it.
    id: usize,
    _slot: Rc<Element>,
}

const TIP_DELAY_MS: u32 = 600;
const TIP_GROUP_MS: u128 = 400;
const TIP_GRACE_MS: u32 = 100;

thread_local! {
    static TIP_STYLE: RefCell<Option<Rc<dyn Fn(Element) -> Element>>> = const { RefCell::new(None) };
    static TIP_LINE: RefCell<Option<Rc<dyn Fn(&str) -> Element>>> = const { RefCell::new(None) };
}

/// Builds each `\n` line of a tooltip's text (default: a 12/16 label that wraps), so an app can
/// give some lines another ink or weight. Call before the first hover.
pub fn set_tooltip_line(f: impl Fn(&str) -> Element + 'static) {
    TIP_LINE.with(|s| *s.borrow_mut() = Some(Rc::new(f)));
}

/// Styles the tooltip box (built once per window on first use; call before the first hover).
/// The function gets the box with the text inside and returns it styled.
pub fn set_tooltip_style(f: impl Fn(Element) -> Element + 'static) {
    TIP_STYLE.with(|s| *s.borrow_mut() = Some(Rc::new(f)));
}

fn tip() -> Tip {
    if let Some(tip) = TIP.with(|t| t.borrow().clone()) {
        return tip;
    }
    let open = crate::signal(false);
    let at = crate::signal((Rect::default(), Placement::new(Side::Top, Align::Center)));
    let version = crate::signal(0u64);
    let source: Rc<RefCell<Option<Source>>> = Rc::new(RefCell::new(None));
    let (read, peek) = (source.clone(), source.clone());
    let says = move || {
        version.get();
        let current = peek.borrow().clone();
        current.is_some_and(|f| !(f.borrow_mut())().is_empty())
    };
    let label = crate::element::reactive(move || {
        version.get();
        let current = read.borrow().clone();
        let text = current.map(|f| (f.borrow_mut())()).unwrap_or_default();
        let custom = TIP_LINE.with(|s| s.borrow().clone());
        crate::element::column(text.split('\n').map(|line| match &custom {
            Some(build) => build(line),
            None => crate::element::label(line).font_size(12).line_height(16).white_space(crate::WhiteSpace::Normal),
        }))
    });
    let body = crate::element::column([label]).padding_x(8).padding_y(4).max_width(320);
    let styled = match TIP_STYLE.with(|s| s.borrow().clone()) {
        Some(style) => style(body),
        None => {
            body.with_box(|s| s.look.set(crate::look::Look::Tip));
            body.radius(6)
        }
    };
    let holds = crate::signal(false);
    let boxed = styled.pointer_events(move || holds.get()).on_hover(move |inside| {
        let Some(tip) = TIP.with(|t| t.borrow().clone()) else { return };
        if inside {
            tip.serial.set(tip.serial.get() + 1);
        } else {
            leave(&tip);
        }
    });
    let boxed = boxed.visible(move || open.get() && says());
    let id = crate::engine::id_of(&boxed);
    let slot = boxed.popover_at(Property::Dynamic(Box::new(move || at.get())));
    let tip = Tip { open, at, version, source, of: Rc::default(), serial: Rc::new(Cell::new(0)), closed: Rc::new(Cell::new(None)), holds, id, _slot: Rc::new(slot) };
    TIP.with(|t| *t.borrow_mut() = Some(tip.clone()));
    tip
}

/// The window's tooltip for what is not an element, such as a part of an embedded view: `Some` with the
/// place of what the pointer entered and its text, `None` when it left.
pub fn tooltip_at(entered: Option<(Rect, String)>) {
    let (anchor, text) = entered.unzip();
    let source = crate::access::source(Property::Value(text.unwrap_or_default()));
    tip_hover(anchor.map(TipOf::Place), &source, Side::Top, false);
}

fn tip_hover(of: Option<TipOf>, source: &Source, side: Side, holds: bool) {
    let tip = tip();
    let serial = tip.serial.get() + 1;
    tip.serial.set(serial);
    let Some(of) = of else {
        leave(&tip);
        return;
    };
    let show = {
        let tip = tip.clone();
        let source = source.clone();
        move || {
            if tip.serial.get() != serial {
                return;
            }
            // Where it stands now: what was under the pointer may have scrolled since.
            let Some(anchor) = of.rect() else { return };
            *tip.of.borrow_mut() = Some(of);
            if tip.holds.get_untracked() != holds {
                tip.holds.set(holds);
            }
            *tip.source.borrow_mut() = Some(source.clone());
            tip.version.set(tip.version.get() + 1);
            tip.at.set((anchor, Placement::new(side, Align::Center)));
            tip.open.set(true);
        }
    };
    let warm = tip.open.get_untracked() || tip.closed.get().is_some_and(|t| t.elapsed().as_millis() < TIP_GROUP_MS);
    if warm {
        show();
    } else {
        crate::win::after(TIP_DELAY_MS, show);
    }
}

pub(crate) fn follow_tooltip() {
    let Some(tip) = TIP.with(|t| t.borrow().clone()).filter(|tip| tip.open.get_untracked()) else { return };
    let now = tip.of.borrow().as_ref().and_then(TipOf::rect);
    let (was, placement) = tip.at.get_untracked();
    if let Some(now) = now.filter(|now| *now != was) {
        tip.at.set((now, placement));
    }
}

fn leave(tip: &Tip) {
    if !tip.holds.get_untracked() || !tip.open.get_untracked() {
        return hide(tip);
    }
    let serial = tip.serial.get() + 1;
    tip.serial.set(serial);
    let tip = tip.clone();
    crate::win::after(TIP_GRACE_MS, move || {
        if tip.serial.get() == serial {
            hide(&tip);
        }
    });
}

fn hide(tip: &Tip) {
    if tip.open.get_untracked() {
        tip.open.set(false);
        tip.closed.set(Some(crate::clock::Instant::now()));
    }
}

pub(crate) fn dismiss_tooltip() {
    if let Some(tip) = TIP.with(|t| t.borrow().clone()) {
        tip.serial.set(tip.serial.get() + 1);
        hide(&tip);
        tip.closed.set(None);
    }
}

fn set_anchor(id: usize, rect: Rect, placement: Placement) {
    ANCHORS.with(|a| {
        let mut list = a.borrow_mut();
        match list.iter_mut().find(|e| e.0 == id) {
            Some(entry) => *entry = (id, rect, placement),
            None => list.push((id, rect, placement)),
        }
    });
}

pub(crate) fn anchor_of(id: usize) -> Option<(Rect, Placement)> {
    ANCHORS.with(|a| a.borrow().iter().find(|e| e.0 == id).map(|e| (e.1, e.2)))
}

/// Wraps the app's root with the top layer: the app is its first child, top-layer elements
/// follow as absolute children.
pub fn wrap_root(app: Element) -> Element {
    let root = crate::element::column([app.flex(1)]);
    let Element::Container(c) = &root else { unreachable!() };
    c.top_layer.set(true);
    ROOT.with(|r| *r.borrow_mut() = Some(c.clone()));
    flush();
    root
}

pub(crate) fn app_root(root: &Element) -> Option<Element> {
    match root {
        Element::Container(c) if c.top_layer.get() => c.children.borrow().first().cloned(),
        _ => None,
    }
}

/// Logical ancestor chain (via placeholder slots) of the topmost popup at `(x, y)`.
pub(crate) fn holders_at(x: i32, y: i32) -> crate::idhash::IdSet<usize> {
    let mut holds = crate::idhash::IdSet::default();
    let Some(root) = ROOT.with(|r| r.borrow().clone()) else { return holds };
    let kids = root.children.borrow();
    let is_popup = |el: &Element| PLACED.with(|p| p.borrow().iter().any(|(id, _)| *id == crate::engine::id_of(el)));
    let takes = |el: &Element| !el.hidden() && el.rect().contains(x, y) && el.with_box(|s| s.pointer_events.get());
    let top = crate::engine::stacked(&root, &kids).rev().find(|el| is_popup(el) && takes(el));
    let mut next = top.cloned();
    while let Some(el) = next {
        if !holds.insert(crate::engine::id_of(&el)) { break; }
        next = slot_of(&el).or_else(|| el.link().parent());
    }
    holds
}

/// Where the popup was written: its placeholder, or what that hangs on.
fn slot_of(popup: &Element) -> Option<Element> {
    let id = crate::engine::id_of(popup);
    let slot = PLACED.with(|p| p.borrow().iter().find(|(at, _)| *at == id).and_then(|(_, slot)| slot.upgrade()))?;
    let holder = slot.state.as_any().downcast_ref::<Slot>().and_then(|slot| slot.holder.borrow().as_ref()?.upgrade());
    Some(holder.unwrap_or(Element::Leaf(slot)))
}

/// Has `holder`, which takes no children, keep the placeholder of a popup.
pub(crate) fn hang(holder: &Element, slot: Element) {
    slot.with_leaf::<Slot, _>(|_, slot| *slot.holder.borrow_mut() = Some(holder.downgrade()));
    holder.with_box(|s| s.cold_mut().borrow_mut(|c| &c.kept).push(Box::new(slot)));
}

/// Puts a popup over all that opened before it; only the tooltip stays above.
pub(crate) fn raise(popup: &Element) {
    let Some(root) = ROOT.with(|r| r.borrow().clone()) else { return };
    let mut kids = root.children.borrow_mut();
    let Some(at) = kids.iter().position(|k| k.with_target(|k| k.same(popup))) else { return };
    let tip = TIP.with(|t| t.borrow().as_ref().map(|t| t.id));
    let end = kids.len() - usize::from(kids.last().is_some_and(|k| Some(crate::engine::id_of(k)) == tip));
    if at + 1 >= end { return; }
    kids[at..end].rotate_left(1);
    for (index, k) in kids.iter().enumerate() { k.link().slot.set(index as u32); }
    drop(kids);
    root.forget_children();
    root.forget_layout();
    crate::engine::note_structure();
}

pub(crate) fn flush() -> bool {
    if PENDING.with(|p| p.borrow().is_empty()) && PLACED.with(|p| p.borrow().is_empty()) {
        return false;
    }
    let Some(root) = ROOT.with(|r| r.borrow().clone()) else { return false };
    let pending = PENDING.with(|p| std::mem::take(&mut *p.borrow_mut()));
    let mut changed = false;
    let mut kids = root.children.borrow_mut();
    // Not by counting who holds the element: the hover under the pointer holds it too.
    let alive = |k: &Element| {
        let id = crate::engine::id_of(k);
        PLACED.with(|p| p.borrow().iter().any(|(at, slot)| *at == id && slot.strong_count() > 0))
    };
    let before = kids.len();
    let holder = Element::Container(root.clone());
    let mut index = 0;
    kids.retain(|k| {
        index += 1;
        let keep = index == 1 || alive(k);
        if !keep {
            // Nothing in the tree stands for it any more, so what it painted is asked for here.
            crate::engine::invalidate_region(crate::engine::ink_rect(k));
            k.link().release(&holder);
        }
        keep
    });
    if kids.len() != before {
        changed = true;
        let stays = |id: usize| kids.iter().any(|k| crate::engine::id_of(k) == id);
        ANCHORS.with(|a| a.borrow_mut().retain(|e| stays(e.0) || pending.iter().any(|(el, _)| crate::engine::id_of(el) == e.0)));
        PLACED.with(|p| p.borrow_mut().retain(|e| stays(e.0)));
    }
    let mut marked = false;
    for (el, slot) in pending {
        if slot.strong_count() > 0 {
            PLACED.with(|p| p.borrow_mut().push((crate::engine::id_of(&el), slot)));
            let el = el.abs_default();
            // Joins the tree here, after the pass: one already marked is visited by the next.
            marked |= crate::engine::link_subtree(&el, &holder) && el.link().dirty.get();
            kids.push(el);
            changed = true;
        }
    }
    // The tooltip paints over the popover it was asked from, which may have opened after it.
    if changed {
        if let Some(tip) = TIP.with(|t| t.borrow().as_ref().map(|t| t.id)) {
            if let Some(at) = kids.iter().position(|k| crate::engine::id_of(k) == tip) {
                let el = kids.remove(at);
                kids.push(el);
            }
        }
    }
    for (index, k) in kids.iter().enumerate() { k.link().slot.set(index as u32); }
    drop(kids);
    if marked {
        root.marked.set((0, u32::MAX));
        crate::engine::invalidate_link(&root.box_.link);
    }
    if changed {
        root.forget_children();
        root.forget_layout();
    }
    changed
}

impl Element {
    /// Top-layer elements without edges sit at the window's top-left corner.
    fn abs_default(self) -> Element {
        if self.abs().is_none() {
            crate::engine::restack(&self);
            self.with_box(|s| s.cold_mut().set(|c| &c.abs, Some(crate::element::Abs { left: None, top: None, right: None, bottom: None })));
        }
        self
    }
}

/// Top-left corner of a `size` box placed next to `anchor` inside `view`.
pub fn place(anchor: Rect, size: (i32, i32), view: Rect, p: Placement) -> (i32, i32) {
    let (w, h) = size;
    let vertical = matches!(p.side, Side::Top | Side::Bottom);
    // Main axis: (anchor start, anchor end, popup size, view start, view end).
    let (a0, a1, len, v0, v1) = if vertical {
        (anchor.y, anchor.y + anchor.h, h, view.y + p.padding, view.y + view.h - p.padding)
    } else {
        (anchor.x, anchor.x + anchor.w, w, view.x + p.padding, view.x + view.w - p.padding)
    };
    let after = matches!(p.side, Side::Bottom | Side::Right);
    let at = |after: bool| if after { a1 + p.offset } else { a0 - p.offset - len };
    let fits = |pos: i32| pos >= v0 && pos + len <= v1;
    let room = |after: bool| if after { v1 - (a1 + p.offset) } else { (a0 - p.offset) - v0 };
    let mut main = at(after);
    if !fits(main) && (fits(at(!after)) || room(!after) > room(after)) {
        main = at(!after);
    }
    main = main.min(v1 - len).max(v0);

    let (c0, c1, cross, u0, u1) = if vertical {
        (anchor.x, anchor.x + anchor.w, w, view.x + p.padding, view.x + view.w - p.padding)
    } else {
        (anchor.y, anchor.y + anchor.h, h, view.y + p.padding, view.y + view.h - p.padding)
    };
    let align_at = |align: Align| match align {
        Align::Start => c0,
        Align::Center => c0 + (c1 - c0 - cross) / 2,
        Align::End => c1 - cross,
    };
    let inside = |pos: i32| pos >= u0 && pos + cross <= u1;
    let mut pos = align_at(p.align);
    if !inside(pos) {
        let flipped = match p.align {
            Align::Start => Align::End,
            Align::End => Align::Start,
            Align::Center => Align::Center,
        };
        if inside(align_at(flipped)) {
            pos = align_at(flipped);
        }
    }
    pos = pos.min(u1 - cross).max(u0);
    if vertical { (pos, main) } else { (main, pos) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: Rect = Rect { x: 0, y: 0, w: 400, h: 300 };

    #[test]
    fn a_hoverable_tooltip_outlives_the_way_onto_it() {
        let source = crate::access::source(Property::Value("said".into()));
        let tip = tip();
        tip.open.set(true);
        tip_hover(Some(TipOf::Place(VIEW)), &source, Side::Top, true);
        tip_hover(None, &source, Side::Top, true);
        assert!(tip.open.get_untracked());
        tip_hover(Some(TipOf::Place(VIEW)), &source, Side::Top, false);
        assert!(tip.open.get_untracked());
        tip_hover(None, &source, Side::Top, false);
        assert!(!tip.open.get_untracked());
        tip_hover(Some(TipOf::Place(VIEW)), &source, Side::Top, true);
        assert!(tip.open.get_untracked());
        dismiss_tooltip();
        assert!(!tip.open.get_untracked());
    }

    #[test]
    fn a_tooltip_shows_where_its_element_is_and_goes_along_with_it() {
        let top = crate::signal(40);
        let el = crate::canvas(20, 20, |_| {}).tooltip("said").abs_left(10).abs_top(move || top.get());
        let root = crate::column([el.clone()]);
        let laid = |y: i32| {
            top.set(y);
            crate::engine::update_for_test(&root);
            crate::engine::layout_tree(&root, 200, 200);
        };
        laid(40);
        let tip = tip();
        // Another one was just open, so this one shows at once.
        tip.open.set(true);
        el.with_box(|s| s.on_tip.borrow().as_ref().map(|told| told(true)));
        assert_eq!(tip.at.get_untracked().0, el.rect());
        laid(90);
        follow_tooltip();
        assert_eq!(tip.at.get_untracked().0, Rect { x: 10, y: 90, w: 20, h: 20 });
        dismiss_tooltip();
        laid(10);
        follow_tooltip();
        assert_eq!(tip.at.get_untracked().0.y, 90, "it is closed");
    }

    #[test]
    fn menu_opens_under_its_button() {
        let button = Rect { x: 100, y: 40, w: 20, h: 20 };
        let at = place(button, (80, 50), VIEW, Placement::new(Side::Bottom, Align::Start));
        assert_eq!(at, (100, 64));
        let at = place(button, (80, 50), VIEW, Placement::new(Side::Bottom, Align::End));
        assert_eq!(at, (40, 64));
        let at = place(button, (80, 50), VIEW, Placement::new(Side::Bottom, Align::Center));
        assert_eq!(at, (70, 64));
    }

    #[test]
    fn flips_side_and_alignment_before_clamping() {
        let low = Rect { x: 100, y: 270, w: 20, h: 20 };
        assert_eq!(place(low, (80, 50), VIEW, Placement::new(Side::Bottom, Align::Start)), (100, 216));
        let left = Rect { x: 10, y: 40, w: 20, h: 20 };
        assert_eq!(place(left, (80, 50), VIEW, Placement::new(Side::Bottom, Align::End)), (10, 64));
        let row = Rect { x: 300, y: 100, w: 80, h: 30 };
        assert_eq!(place(row, (60, 40), VIEW, Placement::new(Side::Right, Align::Start)), (236, 100));
    }

    #[test]
    fn popover_escapes_clipping_is_hit_first_and_leaves_with_its_placeholder() {
        use crate::{canvas, column, row, signal};
        let anchor = signal(Rect::default());
        let picked = signal(Rect::default());
        let menu_hits = signal(0);
        let button = canvas(20, 20, |_| {}).on_click(move || picked.set(event_rect()));
        let menu = column([canvas(80, 50, |_| {})])
            .on_click(move || menu_hits.set(menu_hits.get() + 1))
            .popover(move || anchor.get(), Placement::new(Side::Bottom, Align::Start));
        let clip = row([button.clone(), menu]).width(60).height(30).overflow_hidden().abs_left(100).abs_top(40);
        let app = column([clip.clone()]).background(0x123456);
        let root = wrap_root(app.clone());
        crate::engine::layout_tree(&root, 400, 300);
        assert_eq!((app.rect().w, app.rect().h), (400, 300));
        assert_eq!(crate::engine::root_bg(&root), 0x123456);

        assert!(crate::engine::click_at(&root, 105, 45));
        assert_eq!(picked.get(), button.rect());
        anchor.set(picked.get());
        let Element::Container(wrapper) = &root else { unreachable!() };
        let popup = wrapper.children.borrow()[1].clone();
        assert!(popup.update_properties().1);
        wrapper.layout_key.set(None);
        crate::engine::layout_tree(&root, 400, 300);
        assert_eq!((popup.rect().x, popup.rect().y), (100, 64));
        assert!(crate::engine::click_at(&root, 150, 100));
        assert_eq!(menu_hits.get(), 1);

        let popup_id = crate::engine::id_of(&popup);
        drop(popup);
        assert!(!flush());
        let Element::Container(row) = &clip else { unreachable!() };
        row.children.borrow_mut().pop();
        assert!(flush());
        assert_eq!(wrapper.children.borrow().len(), 1);
        assert!(anchor_of(popup_id).is_none());
    }

    #[test]
    fn a_press_in_a_submenu_is_inside_the_menu_it_opened_from() {
        use crate::{canvas, column, signal};
        let closed = signal(Vec::new());
        let note = move |name: &'static str| move || closed.update(|c| c.push(name));
        let at = |x| Rect { x, y: 0, w: 10, h: 10 };
        let below = Placement::new(Side::Bottom, Align::Start);
        let sub = column([canvas(50, 50, |_| {})]).on_click_outside(note("sub")).popover(at(200), below);
        let menu = column([canvas(50, 50, |_| {}), sub]).on_click_outside(note("menu")).popover(at(100), below);
        let other = column([canvas(10, 10, |_| {})]).on_click_outside(note("other"));
        let root = wrap_root(column([other, menu]));
        // The menu joins the top layer first, then what it holds.
        crate::engine::layout_tree(&root, 400, 300);
        crate::engine::layout_tree(&root, 400, 300);
        let press = |x, y| {
            closed.set(Vec::new());
            crate::engine::click_at(&root, x, y);
            closed.get()
        };
        assert_eq!(press(210, 30), ["other"]);
        assert_eq!(press(110, 30), ["sub", "other"]);
        assert_eq!(press(390, 290), ["menu", "sub", "other"]);
    }

    #[test]
    fn a_tooltip_and_on_hover_do_not_take_each_others_place() {
        use crate::{canvas, signal};
        let hovered = signal(false);
        for el in [
            canvas(9, 9, |_| {}).tooltip("a").on_hover(move |on| hovered.set(on)),
            canvas(9, 9, |_| {}).on_hover(move |on| hovered.set(on)).tooltip("a"),
        ] {
            hovered.set(false);
            el.with_box(|s| {
                assert!(s.on_tip.borrow().is_some());
                s.on_hover.borrow().as_ref().expect("kept")(true);
            });
            assert!(hovered.get());
        }
    }

    #[test]
    fn the_tooltip_stays_above_a_popover_opened_after_it() {
        use crate::{canvas, column};
        let root = wrap_root(column([canvas(10, 10, |_| {})]));
        let tip_id = tip().id;
        assert!(flush());
        let menu = column([canvas(80, 50, |_| {}).tooltip("disabled")]).popover(Rect { x: 10, y: 10, w: 10, h: 10 }, Placement::new(Side::Bottom, Align::Start));
        let app = column([menu]);
        let _keep = app.clone();
        assert!(flush());
        let Element::Container(wrapper) = &root else { unreachable!() };
        let order: Vec<usize> = crate::engine::stacked(wrapper, &wrapper.children.borrow()).map(crate::engine::id_of).collect();
        assert_eq!(order.len(), 3);
        assert_eq!(*order.last().unwrap(), tip_id, "the tooltip paints last");
        TIP.with(|t| t.borrow_mut().take());
    }

    #[test]
    fn clamps_inside_the_padding_when_nothing_fits() {
        let wide = Rect { x: 0, y: 0, w: 400, h: 10 };
        let at = place(wide, (500, 400), VIEW, Placement::new(Side::Bottom, Align::Start));
        assert_eq!(at, (5, 5));
        let at = place(Rect { x: 390, y: 10, w: 5, h: 5 }, (100, 20), VIEW, Placement::new(Side::Bottom, Align::Center));
        assert_eq!(at, (295, 19));
    }
}
