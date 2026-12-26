use std::cell::{Cell, RefCell};
use std::ops::Deref;
use std::rc::{Rc, Weak};

use crate::leaf::{Leaf, LeafNode};
use crate::signal::Listener;
use crate::style::{BoxStyle, RectCell};

mod choices;
mod controls;
mod each;
mod focus;
mod grid;
mod input;
mod props;
mod text;
#[cfg(test)]
#[path = "tests.rs"]
mod input_tests;

pub use choices::{checkbox, switch, tabs, ChoiceKind, ChoiceNode};
pub(crate) use choices::choice;
pub use controls::{button, canvas, slider, ButtonNode, CanvasNode, SliderNode};
pub use grid::{grid, table, tbody, td, th, thead, tr, GridItem, GridSpec, GridTracks, IntoCell, Track};
pub(crate) use each::LazyList;
pub(crate) use focus::{by_keyboard, note_modality, ringed, WindowState};
pub use focus::{
    blur, caret_line, caret_of, focus, focus_key, focus_next, focus_ring, focus_signal, focused,
    forget_input, replace_in, select_all, selection_of, set_caret, set_tab_focus, typing,
};
pub use input::{input, Inline, InputNode, InputValue};
pub use text::{label, text, TextNode};
pub(crate) use text::hash_with;
#[cfg(test)]
pub(crate) use text::{ALL_LINES, WRAP_MEASURES};

pub const BASE_FONT: i32 = 15;

pub use crate::{Face, Rect};

#[derive(Clone, Copy, PartialEq)]
pub enum Align {
    Start,
    Center,
    End,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Justify {
    Start,
    Center,
    Between,
}

/// A mouse button other than the left and the right one, for `Element::on_aux_click`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuxButton {
    Middle,
    /// The first thumb button (XBUTTON1, DOM button 3).
    Back,
    /// The second thumb button (XBUTTON2, DOM button 4).
    Forward,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cursor { Auto, Default, Pointer, Text, EwResize, NsResize, NwseResize, NeswResize }

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WhiteSpace { NoWrap, Normal }

/// How wrapped text spreads over its lines (CSS `text-wrap`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TextWrap {
    /// Each line as full as it gets.
    #[default]
    Wrap,
    /// The same, but a short word is not left alone on the last line.
    Pretty,
    /// Lines about as long as each other.
    Balance,
}

/// Where a line of text too long for its box is cut (`Element::text_ellipsis_at`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Ellipsis {
    #[default]
    End,
    /// "…onfig.json": the end stays.
    Start,
    /// "feat…name": the last so many characters stay whole, and what is before them gives way.
    Before(u16),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

/// Where a `scrollable_x` column is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollX {
    /// How far the content went to the left.
    pub at: i32,
    /// The width of the place it shows in, once laid out.
    pub view: i32,
    /// The width of all of it, `view` at least.
    pub content: i32,
}

impl ScrollX {
    pub fn max(&self) -> i32 {
        (self.content - self.view).max(0)
    }

    /// Where it is `by` farther, within its ends.
    pub fn moved(self, by: i32) -> Self {
        Self { at: (self.at + by).clamp(0, self.max()), ..self }
    }

    /// Each side with more past it fades over that much, `px` at most (`fade_edges`).
    pub fn fade(&self, px: i32) -> crate::style::EdgeFade {
        crate::style::EdgeFade::sides(self.at.min(px), (self.max() - self.at).clamp(0, px))
    }
}

pub type Border = Option<(i32, u32)>;

/// Paintable style, mutated by `hover` patches at paint time.
#[derive(Clone, Copy)]
pub struct Style {
    pub bg: Option<u32>,
    pub bg_alpha: f32,
    pub fg: Option<u32>,
    pub radius: i32,
    pub ring: Border,
}

impl Default for Style {
    fn default() -> Self {
        Style {
            bg: None,
            bg_alpha: 1.0,
            fg: None,
            radius: 0,
            ring: None,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct Abs {
    pub left: Option<i32>,
    pub right: Option<i32>,
    pub top: Option<i32>,
    pub bottom: Option<i32>,
}

/// Compact `Option<i32>` using `i32::MIN` as the `None` sentinel.
pub(crate) struct Known(Cell<i32>);

impl Known {
    const fn none() -> Self {
        Self(Cell::new(i32::MIN))
    }

    pub(crate) fn get(&self) -> Option<i32> {
        let value = self.0.get();
        (value != i32::MIN).then_some(value)
    }

    pub(crate) fn set(&self, value: Option<i32>) {
        self.0.set(value.unwrap_or(i32::MIN));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LayoutKey {
    pub(crate) width: i32,
    pub(crate) height: Option<i32>,
    pub(crate) parent_bg: u32,
    pub(crate) scroll: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NaturalHeight {
    pub(crate) width: i32,
    pub(crate) parent_bg: u32,
    pub(crate) height: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ContainerKind {
    #[default]
    Flex,
    Grid,
    Table,
    TableHead,
    TableBody,
    TableRow,
    TableHeaderCell,
    TableCell,
}

pub struct ContainerNode {
    pub box_: BoxStyle,
    pub(crate) layout_key: Cell<Option<LayoutKey>>,
    pub(crate) natural_w: Known,
    pub(crate) natural_h: Cell<Option<NaturalHeight>>,
    pub(crate) paint_fg: Cell<u32>,
    pub vertical: bool,
    pub kind: ContainerKind,
    pub gap: Cell<i32>,
    pub(crate) wrap: Cell<bool>,
    pub(crate) top_layer: Cell<bool>,
    pub align: Cell<Align>,
    pub justify: Cell<Justify>,
    pub(crate) modal: Cell<bool>,
    /// `.restore_focus(false)`.
    pub(crate) keeps_focus: Cell<bool>,
    /// What the children are like (`KIDS_*`), as of the last layout; 0 while unknown.
    pub(crate) kids: Cell<u8>,
    /// Children `[from, to)` needing partial relayout; empty when clean or full relayout is needed.
    pub(crate) changed: Cell<(u32, u32)>,
    /// Parent bg of the last patchable layout, or `NOT_PATCHABLE`.
    pub(crate) patchable: Cell<u32>,
    /// Dirty child range `[from, to)` for the next update pass; `to == u32::MAX` means all.
    pub(crate) marked: Cell<(u32, u32)>,
    pub children: RefCell<Vec<Element>>,
}

pub(crate) const NOT_PATCHABLE: u32 = u32::MAX;

const KIDS_KNOWN: u8 = 1;
const KIDS_ABS: u8 = 2;
/// The children paint in list order: none is raised or absolute ahead of a later one.
const KIDS_ORDERED: u8 = 4;
/// No in-flow child (shown or hidden) flexes in a column or stretches in a row.
const KIDS_RIGID: u8 = 8;

impl ContainerNode {
    #[inline]
    pub(crate) fn clips(&self) -> bool {
        self.scroll.get().is_some() || self.overflow_hidden.get()
    }

    pub(crate) fn note_size(&self) {
        if let Some(watch) = self.on_size.borrow().as_ref() {
            let r = self.rect.get();
            watch.note((r.w, r.h));
        }
    }

    pub(crate) fn note_children(&self) {
        self.forget_order();
        let mut kids = KIDS_KNOWN | KIDS_ORDERED | KIDS_RIGID;
        let mut previous = (i32::MIN, false);
        for child in self.children.borrow().iter() {
            let (key, shares) = child.with_box(|s| {
                let shares = if self.vertical { s.flex.get() > 0 } else { s.stretch.get() };
                ((s.z_index.get(), s.abs.get().is_some()), shares)
            });
            if key.1 { kids |= KIDS_ABS; }
            if key < previous { kids &= !KIDS_ORDERED; }
            if shares && !key.1 { kids &= !KIDS_RIGID; }
            previous = key;
        }
        self.kids.set(kids);
    }

    pub(crate) fn rigid(&self) -> bool {
        self.kids.get() & (KIDS_KNOWN | KIDS_RIGID) == KIDS_KNOWN | KIDS_RIGID
    }

    pub(crate) fn mark_child(&self, child: &Link) {
        let slot = child.slot.get();
        let found = self.children.try_borrow().is_ok_and(|children| {
            children.get(slot as usize).is_some_and(|at| std::ptr::eq(at.link(), child))
        });
        let (from, to) = self.marked.get();
        self.marked.set(if !found {
            (0, u32::MAX)
        } else if from >= to {
            (slot, slot + 1)
        } else {
            (from.min(slot), to.max(slot + 1))
        });
    }

    pub(crate) fn child_changed(&self, index: usize) {
        let index = index as u32;
        let (from, to) = self.changed.get();
        self.changed.set(if from >= to { (index, index + 1) } else { (from.min(index), to.max(index + 1)) });
    }

    /// Marks rows `[from, to)` added/moved (or removed before `from` when `from == to`) for partial relayout.
    pub(crate) fn rows_changed(&self, from: usize, to: usize) {
        let len = self.children.borrow().len();
        // Pure removal: relayout one adjacent row so subsequent siblings shift up.
        let (from, to) = if from < to {
            (from, to)
        } else if from < len {
            (from, from + 1)
        } else {
            (from.saturating_sub(1), from)
        };
        if from >= to {
            self.forget_layout();
            self.clear_child_index();
            return;
        }
        // Children marked before the list changed were counted where they stood then.
        let (was_from, was_to) = self.changed.get();
        let (from, to) = if was_from < was_to { (from.min(was_from as usize), len) } else { (from, to) };
        self.changed.set((from as u32, to as u32));
        self.layout_key.set(None);
        self.natural_w.set(None);
        self.natural_h.set(None);
        self.trim_child_index(from);
    }

    pub(crate) fn changes_pending(&self) -> bool {
        let (from, to) = self.changed.get();
        from < to
    }

    pub(crate) fn forget_layout(&self) {
        self.layout_key.set(None);
        self.natural_w.set(None);
        self.natural_h.set(None);
        self.changed.set((0, 0));
        self.patchable.set(NOT_PATCHABLE);
    }

    pub(crate) fn forget_children(&self) {
        self.kids.set(0);
        self.forget_order();
    }

    fn forget_order(&self) {
        if let Some(cold) = self.cold_if_owned() {
            cold.borrow_mut(|c| &c.order).take();
        }
    }

    pub(crate) fn order_of(&self, children: &[Element]) -> Option<Rc<[u32]>> {
        if self.has_cold() {
            if let Some(order) = self.order.borrow().as_ref().filter(|order| order.len() == children.len()) {
                return Some(order.clone());
            }
        }
        let order = crate::engine::paint_order(children)?;
        if self.children_known() {
            *self.cold_mut().borrow_mut(|c| &c.order) = Some(order.clone());
        }
        Some(order)
    }

    pub(crate) fn children_known(&self) -> bool {
        self.kids.get() != 0
    }

    /// `false` only when no child is known to be absolute.
    pub(crate) fn may_hold_abs(&self) -> bool {
        self.kids.get() & (KIDS_KNOWN | KIDS_ABS) != KIDS_KNOWN
    }

    pub(crate) fn in_order(&self) -> bool {
        self.kids.get() & KIDS_ORDERED != 0
    }
}


impl Deref for ContainerNode {
    type Target = BoxStyle;
    fn deref(&self) -> &BoxStyle {
        &self.box_
    }
}

pub(crate) enum Parent {
    Container(Weak<ContainerNode>),
    Show(Weak<ShowNode>),
    Reactive(Weak<ReactiveNode>),
}

/// Tree parentage and dirty-tracking metadata for a retained node.
#[derive(Default)]
pub struct Link {
    parent: Cell<Option<Parent>>,
    pub(crate) dirty: Cell<bool>,
    /// What the layout pass under way has already noted about this node (`engine::touch`).
    pub(crate) touched: Cell<u8>,
    /// Where this node is among its holder's children, as of the holder's last look at them.
    pub(crate) slot: Cell<u32>,
    /// Sticky flag: true once this subtree has ever had a drop shadow (fast-paths `cast_rect`).
    pub(crate) casts: Cell<bool>,
}

impl Link {
    pub(crate) fn parent(&self) -> Option<Element> {
        let parent = self.parent.take();
        let element = match &parent {
            Some(Parent::Container(n)) => n.upgrade().map(Element::Container),
            Some(Parent::Show(n)) => n.upgrade().map(Element::Show),
            Some(Parent::Reactive(n)) => n.upgrade().map(Element::Reactive),
            None => None,
        };
        self.parent.set(parent);
        element
    }

    pub(crate) fn parent_id(&self) -> usize {
        let parent = self.parent.take();
        let id = match &parent {
            Some(Parent::Container(n)) => n.as_ptr() as usize,
            Some(Parent::Show(n)) => n.as_ptr() as usize,
            Some(Parent::Reactive(n)) => n.as_ptr() as usize,
            None => 0,
        };
        self.parent.set(parent);
        id
    }

    pub(crate) fn held_by(&self, parent: &Element) -> bool {
        self.parent_id() == crate::engine::id_of(parent)
    }

    /// Clears parent link on detach so lingering `Rc` handles are not treated as mounted.
    pub(crate) fn release(&self, parent: &Element) {
        if self.held_by(parent) {
            self.parent.set(None);
        }
    }

    pub(crate) fn adopt(&self, parent: &Element) -> bool {
        if self.parent_id() == crate::engine::id_of(parent) {
            return false;
        }
        self.parent.set(match parent {
            Element::Container(n) => Some(Parent::Container(Rc::downgrade(n))),
            Element::Show(n) => Some(Parent::Show(Rc::downgrade(n))),
            Element::Reactive(n) => Some(Parent::Reactive(Rc::downgrade(n))),
            Element::Leaf(_) => None,
        });
        true
    }
}

pub struct ShowNode {
    pub(crate) link: Link,
    pub inner: Element,
    pub run: RefCell<Box<dyn FnMut() -> bool>>,
    pub value: Cell<bool>,
    pub version: Cell<u64>,
    pub rendered: Cell<u64>,
    pub listener: Listener,
}


pub struct ReactiveNode {
    pub(crate) link: Link,
    pub inner: RefCell<Element>,
    pub run: RefCell<Box<dyn FnMut() -> Element>>,
    pub version: Rc<Cell<u64>>,
    pub rendered: Cell<u64>,
    pub listener: Listener,
    pub rect: RectCell,
    /// True for `each()` nodes that mutate children in place and damage removed rows themselves.
    pub(crate) keeps: Cell<bool>,
    /// A row of a keyed list: what it paints may be kept on a tape (`engine::paint_row`).
    pub(crate) row: Cell<bool>,
    /// Counts the changes to what the row paints; a tape made at another count is not trusted.
    pub(crate) paint_rev: Cell<u32>,
    /// A panic below it is its own to show (`fault::guarded`).
    pub(crate) guard: Cell<bool>,
}


#[derive(Clone)]
pub enum Element {
    Container(Rc<ContainerNode>),
    Show(Rc<ShowNode>),
    Reactive(Rc<ReactiveNode>),
    Leaf(Rc<LeafNode<dyn Leaf>>),
}

/// Where `scroll_into_view` brings an element in the part its scroller shows (the `block` of
/// DOM `scrollIntoView`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScrollTo {
    /// Its top at the top.
    Start,
    Center,
    /// No further than it takes: not at all when it is in view.
    Nearest,
}

#[derive(Clone)]
pub(crate) enum WeakElement {
    Container(Weak<ContainerNode>),
    Show(Weak<ShowNode>),
    Reactive(Weak<ReactiveNode>),
    Leaf(Weak<LeafNode<dyn Leaf>>),
}

impl WeakElement {
    pub(crate) fn upgrade(&self) -> Option<Element> {
        match self {
            Self::Container(n) => n.upgrade().map(Element::Container),
            Self::Show(n) => n.upgrade().map(Element::Show),
            Self::Reactive(n) => n.upgrade().map(Element::Reactive),
            Self::Leaf(n) => n.upgrade().map(Element::Leaf),
        }
    }
}


pub fn reactive(f: impl FnMut() -> Element + 'static) -> Element {
    Element::reactive(f)
}

/// Builds `build` once without tracking signal reads, keeping its [`crate::local`]s alive
/// for the element's lifetime even when a parent `reactive` re-runs and returns it again.
pub fn once(build: impl FnOnce() -> Element + 'static) -> Element {
    let mut build = Some(build);
    reactive(move || match build.take() {
        Some(build) => crate::signal::untracked(build),
        None => column([]),
    })
}


pub fn px(value: f32) -> i32 {
    value.round() as i32
}


pub(super) fn container_with_kind(
    vertical: bool,
    kind: ContainerKind,
    children: impl IntoIterator<Item = Element>,
) -> Element {
    Element::Container(Rc::new(ContainerNode {
        box_: BoxStyle::default(),
        layout_key: Cell::new(None),
        natural_w: Known::none(),
        natural_h: Cell::new(None),
        paint_fg: Cell::new(0),
        wrap: Cell::new(false),
        top_layer: Cell::new(false),
        vertical,
        kind,
        gap: Cell::new(0),
        align: Cell::new(Align::Start),
        justify: Cell::new(Justify::Start),
        modal: Cell::new(false),
        keeps_focus: Cell::new(false),
        kids: Cell::new(0),
        changed: Cell::new((0, 0)),
        patchable: Cell::new(NOT_PATCHABLE),
        marked: Cell::new((0, 0)),
        children: RefCell::new(children.into_iter().map(lifted).collect()),
    }))
}

/// `el` as its holder has it, which for a `dialog` is a placeholder.
fn lifted(el: Element) -> Element {
    let own = || el.with_box(|s| s.cold_if_owned().map(|cold| cold.borrow_mut(|c| &c.lift)).and_then(|mut lift| lift.take()));
    let Some(lift) = own() else { return el };
    let slot = lift(el.clone());
    el.with_box(|s| *s.cold_mut().borrow_mut(|c| &c.lift) = Some(lift));
    slot
}

fn container(vertical: bool, children: impl IntoIterator<Item = Element>) -> Element {
    container_with_kind(vertical, ContainerKind::Flex, children)
}

pub fn column(children: impl IntoIterator<Item = Element>) -> Element {
    container(true, children)
}

pub fn row(children: impl IntoIterator<Item = Element>) -> Element {
    container(false, children)
}


pub const fn css(s: &str) -> u32 {
    let b = s.as_bytes();
    let mut v: u32 = 0;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let mut d: u32 = 99;
        if c.is_ascii_digit() {
            d = (c - b'0') as u32;
        }
        if c >= b'a' && c <= b'f' {
            d = (c - b'a') as u32 + 10;
        }
        if c >= b'A' && c <= b'F' {
            d = (c - b'A') as u32 + 10;
        }
        if d < 16 {
            v = v * 16 + d;
        }
        i += 1;
    }
    v
}

fn path_to(el: &Element, target: &Element, path: &mut Vec<Element>) -> bool {
    if el.same(target) {
        return true;
    }
    path.push(el.clone());
    let found = match el {
        Element::Container(c) => c.children.borrow().iter().any(|child| path_to(child, target, path)),
        Element::Show(n) => path_to(&n.inner, target, path),
        Element::Reactive(n) => path_to(&n.inner.borrow(), target, path),
        Element::Leaf(_) => false,
    };
    if !found {
        path.pop();
    }
    found
}