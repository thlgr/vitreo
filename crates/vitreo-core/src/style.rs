use std::cell::{Cell, RefCell};
use std::ops::Deref;
use std::rc::Rc;

use crate::element::{
    Abs, Border, ContainerNode, Cursor, Element, Ellipsis, Face, Rect, Style, TextAlign, WhiteSpace,
};
use crate::signal::{tracked, Listen, Listener, Subscriptions};

pub(crate) mod keys {
    #[repr(u32)]
    enum Slot {
        Color,
        Background,
        BackgroundAlpha,
        BackgroundImage,
        BackgroundAttachment,
        Radius,
        Opacity,
        BackdropBlur,
        Transform,
        Shadow,
        EdgeFade,
        Rotate,
        Width,
        Height,
        MinWidth,
        MaxWidth,
        MinHeight,
        MaxHeight,
        PaddingLeft,
        PaddingTop,
        PaddingRight,
        PaddingBottom,
        MarginTop,
        MarginRight,
        MarginBottom,
        MarginLeft,
        Flex,
        Gap,
        Shown,
        AbsLeft,
        AbsRight,
        AbsTop,
        AbsBottom,
        Anchor,
        ZIndex,
        Modal,
        HoverBg,
        HoverAlpha,
        PointerEvents,
        Cursor,
        BorderStyle,
        BorderWidth,
        BorderColor,
        BorderTopWidth,
        BorderTopColor,
        BorderRightWidth,
        BorderRightColor,
        BorderBottomWidth,
        BorderBottomColor,
        BorderLeftWidth,
        BorderLeftColor,
        FontSize,
        FontWeight,
        FontFace,
        FontAlign,
        WhiteSpace,
        LetterSpacing,
        TextEllipsis,
        LineHeight,
        SelectionColor,
        PlaceholderColor,
        Placeholder,
        FocusBorder,
        MaxLen,
        Multiline,
        Masked,
        Disabled,
        InputEnterNewline,
        ScrollbarGutter,
        ScrollbarShown,
        ScrollX,
        Count,
    }

    const _: () = assert!(Slot::Count as u32 <= 96, "built-in keys must stay below own_key(0) at bit 96");

    const fn bit(slot: Slot) -> u128 {
        1u128 << (slot as u32)
    }

    pub const COLOR: u128 = bit(Slot::Color);
    pub const BACKGROUND: u128 = bit(Slot::Background);
    pub const BACKGROUND_ALPHA: u128 = bit(Slot::BackgroundAlpha);
    pub const BACKGROUND_IMAGE: u128 = bit(Slot::BackgroundImage);
    pub const BACKGROUND_ATTACHMENT: u128 = bit(Slot::BackgroundAttachment);
    pub const RADIUS: u128 = bit(Slot::Radius);
    pub const OPACITY: u128 = bit(Slot::Opacity);
    pub const BACKDROP_BLUR: u128 = bit(Slot::BackdropBlur);
    pub const TRANSFORM: u128 = bit(Slot::Transform);
    pub const SHADOW: u128 = bit(Slot::Shadow);
    pub const EDGE_FADE: u128 = bit(Slot::EdgeFade);
    pub const ROTATE: u128 = bit(Slot::Rotate);
    pub const WIDTH: u128 = bit(Slot::Width);
    pub const HEIGHT: u128 = bit(Slot::Height);
    pub const MIN_WIDTH: u128 = bit(Slot::MinWidth);
    pub const MAX_WIDTH: u128 = bit(Slot::MaxWidth);
    pub const MIN_HEIGHT: u128 = bit(Slot::MinHeight);
    pub const MAX_HEIGHT: u128 = bit(Slot::MaxHeight);
    pub const PADDING_LEFT: u128 = bit(Slot::PaddingLeft);
    pub const PADDING_TOP: u128 = bit(Slot::PaddingTop);
    pub const PADDING_RIGHT: u128 = bit(Slot::PaddingRight);
    pub const PADDING_BOTTOM: u128 = bit(Slot::PaddingBottom);
    pub const PADDING_X: u128 = PADDING_LEFT | PADDING_RIGHT;
    pub const PADDING_Y: u128 = PADDING_TOP | PADDING_BOTTOM;
    pub const MARGIN_TOP: u128 = bit(Slot::MarginTop);
    pub const MARGIN_RIGHT: u128 = bit(Slot::MarginRight);
    pub const MARGIN_BOTTOM: u128 = bit(Slot::MarginBottom);
    pub const MARGIN_LEFT: u128 = bit(Slot::MarginLeft);
    pub const FLEX: u128 = bit(Slot::Flex);
    pub const GAP: u128 = bit(Slot::Gap);
    pub const SHOWN: u128 = bit(Slot::Shown);
    pub const ABS_LEFT: u128 = bit(Slot::AbsLeft);
    pub const ABS_RIGHT: u128 = bit(Slot::AbsRight);
    pub const ABS_TOP: u128 = bit(Slot::AbsTop);
    pub const ABS_BOTTOM: u128 = bit(Slot::AbsBottom);
    pub const ANCHOR: u128 = bit(Slot::Anchor);
    pub const Z_INDEX: u128 = bit(Slot::ZIndex);
    pub const MODAL: u128 = bit(Slot::Modal);
    pub const HOVER_BG: u128 = bit(Slot::HoverBg);
    pub const HOVER_ALPHA: u128 = bit(Slot::HoverAlpha);
    pub const POINTER_EVENTS: u128 = bit(Slot::PointerEvents);
    pub const CURSOR: u128 = bit(Slot::Cursor);
    pub const BORDER_STYLE: u128 = bit(Slot::BorderStyle);
    pub const BORDER_WIDTH: u128 = bit(Slot::BorderWidth);
    pub const BORDER_COLOR: u128 = bit(Slot::BorderColor);
    pub const BORDER_TOP_WIDTH: u128 = bit(Slot::BorderTopWidth);
    pub const BORDER_TOP_COLOR: u128 = bit(Slot::BorderTopColor);
    pub const BORDER_RIGHT_WIDTH: u128 = bit(Slot::BorderRightWidth);
    pub const BORDER_RIGHT_COLOR: u128 = bit(Slot::BorderRightColor);
    pub const BORDER_BOTTOM_WIDTH: u128 = bit(Slot::BorderBottomWidth);
    pub const BORDER_BOTTOM_COLOR: u128 = bit(Slot::BorderBottomColor);
    pub const BORDER_LEFT_WIDTH: u128 = bit(Slot::BorderLeftWidth);
    pub const BORDER_LEFT_COLOR: u128 = bit(Slot::BorderLeftColor);
    pub const FONT_SIZE: u128 = bit(Slot::FontSize);
    pub const FONT_WEIGHT: u128 = bit(Slot::FontWeight);
    pub const FONT_FACE: u128 = bit(Slot::FontFace);
    pub const FONT_ALIGN: u128 = bit(Slot::FontAlign);
    pub const WHITE_SPACE: u128 = bit(Slot::WhiteSpace);
    pub const LETTER_SPACING: u128 = bit(Slot::LetterSpacing);
    pub const TEXT_ELLIPSIS: u128 = bit(Slot::TextEllipsis);
    pub const LINE_HEIGHT: u128 = bit(Slot::LineHeight);
    pub const SELECTION_COLOR: u128 = bit(Slot::SelectionColor);
    pub const PLACEHOLDER_COLOR: u128 = bit(Slot::PlaceholderColor);
    pub const PLACEHOLDER: u128 = bit(Slot::Placeholder);
    pub const FOCUS_BORDER: u128 = bit(Slot::FocusBorder);
    pub const MAX_LEN: u128 = bit(Slot::MaxLen);
    pub const MULTILINE: u128 = bit(Slot::Multiline);
    pub const MASKED: u128 = bit(Slot::Masked);
    pub const DISABLED: u128 = bit(Slot::Disabled);
    pub const INPUT_ENTER_NEWLINE: u128 = bit(Slot::InputEnterNewline);
    pub const SCROLLBAR_GUTTER: u128 = bit(Slot::ScrollbarGutter);
    pub const SCROLLBAR_SHOWN: u128 = bit(Slot::ScrollbarShown);
    pub const SCROLL_X: u128 = bit(Slot::ScrollX);
}

/// Custom property key (0..32) for [`Element::bind_property`]; later bindings with the same
/// key replace earlier ones.
pub const fn own_key(n: u32) -> u128 {
    assert!(n < 32, "own property keys go from 0 to 31");
    1 << (96 + n)
}

/// Property values are snapshots; closures are tracked bindings.
pub enum Property<T> {
    Value(T),
    Dynamic(Box<dyn FnMut() -> T>),
}

macro_rules! property_value {
    ($($ty:ty),* $(,)?) => {
        $(impl From<$ty> for Property<$ty> {
            fn from(value: $ty) -> Self { Self::Value(value) }
        })*
    };
}

property_value!(
    u32, i32, f32, usize, bool, Face, Cursor, WhiteSpace, TextAlign, Ellipsis,
    RadialGradient, LinearGradient, BackgroundAttachment, Transform, BorderStyle, EdgeFade, String, Rect, Shadows,
);
impl From<&str> for Property<String> {
    fn from(value: &str) -> Self { Self::Value(value.to_string()) }
}
impl<T, F: FnMut() -> T + 'static> From<F> for Property<T> {
    fn from(value: F) -> Self {
        Self::Dynamic(Box::new(value))
    }
}

pub(crate) struct BindingHead {
    pub(crate) mask: Cell<u128>,
    layout: bool,
    pub(crate) dirty: Cell<bool>,
    next: Cell<Option<Rc<dyn Bound>>>,
}

/// Intrusive singly-linked list of an element's bindings in bind order (zero overhead when empty).
#[derive(Default)]
pub(crate) struct Bindings(Cell<Option<Rc<dyn Bound>>>);

fn peek(slot: &Cell<Option<Rc<dyn Bound>>>) -> Option<Rc<dyn Bound>> {
    let held = slot.take();
    let copy = held.clone();
    slot.set(held);
    copy
}

pub(crate) struct BindingIter(Option<Rc<dyn Bound>>);

impl Iterator for BindingIter {
    type Item = Rc<dyn Bound>;
    fn next(&mut self) -> Option<Self::Item> {
        let at = self.0.take()?;
        self.0 = peek(&at.head().next);
        Some(at)
    }
}

impl Bindings {
    /// Yields bindings while prefetching `next`, so mutating the chain mid-walk is safe.
    pub(crate) fn iter(&self) -> BindingIter {
        BindingIter(peek(&self.0))
    }

    pub(crate) fn len(&self) -> usize {
        self.iter().count()
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn push(&self, binding: Rc<dyn Bound>) {
        match self.iter().last() {
            Some(last) => last.head().next.set(Some(binding)),
            None => self.0.set(Some(binding)),
        }
    }

    fn release(&self, mask: u128) {
        let mut at = self.0.take();
        let mut last: Option<Rc<dyn Bound>> = None;
        while let Some(binding) = at {
            at = binding.head().next.take();
            let own = &binding.head().mask;
            own.set(own.get() & !mask);
            if own.get() == 0 {
                continue;
            }
            match &last {
                Some(last) => last.head().next.set(Some(binding.clone())),
                None => self.0.set(Some(binding.clone())),
            }
            last = Some(binding);
        }
    }
}

impl Drop for Bindings {
    fn drop(&mut self) {
        // One at a time: a long chain must not unwind through its own links.
        let mut at = self.0.take();
        while let Some(binding) = at {
            at = binding.head().next.take();
        }
    }
}

/// Tracked property closure that doubles as its own signal listener to share one allocation.
pub(crate) trait Bound: Listen {
    fn head(&self) -> &BindingHead;
    fn run(&self, el: &Element, mask: u128) -> bool;
}

struct Binding<R> {
    head: BindingHead,
    window: Option<std::rc::Weak<crate::window::State>>,
    owner: BoxOwner,
    subscriptions: Subscriptions,
    run: RefCell<R>,
}

impl<R: FnMut(&Element, u128) -> bool> Listen for Binding<R> {
    fn notify(&self) {
        let mark = || {
            self.head.dirty.set(true);
            match self.owner.upgrade() {
                Some(el) => crate::engine::invalidate_link(el.link()),
                None => crate::engine::invalidate(),
            }
        };
        match &self.window {
            Some(window) => {
                if let Some(window) = window.upgrade() {
                    crate::window::enter(&window, mark);
                }
            }
            None => mark(),
        }
    }

    fn subscriptions(&self) -> Option<&Subscriptions> {
        Some(&self.subscriptions)
    }
}

impl<R: FnMut(&Element, u128) -> bool> Bound for Binding<R> {
    fn head(&self) -> &BindingHead {
        &self.head
    }

    fn run(&self, el: &Element, mask: u128) -> bool {
        (self.run.borrow_mut())(el, mask)
    }
}

impl<R> Drop for Binding<R> {
    fn drop(&mut self) {
        self.subscriptions.leave();
    }
}

pub struct HoverPatch {
    pub(crate) key: u128,
    pub(crate) run: Box<dyn Fn(&mut Style)>,
}

#[derive(Default)]
pub(crate) struct ScrollShift {
    pub y: Cell<i32>,
    pub parent: RefCell<Option<Rc<ScrollShift>>>,
    /// Where `y` stood before the layout under way moved it (`engine::scrolled`).
    pub before: Cell<Option<i32>>,
}

impl ScrollShift {
    fn total(&self) -> i32 {
        self.y.get() + self.parent.borrow().as_ref().map_or(0, |parent| parent.total())
    }

    /// Accumulated vertical delta since the current layout pass began.
    pub(crate) fn drift(&self) -> i32 {
        self.before.get().map_or(0, |before| before - self.y.get())
            + self.parent.borrow().as_ref().map_or(0, |parent| parent.drift())
    }
}

// Store local coordinates while exposing window coordinates to layout, paint and input.
pub struct RectCell {
    value: Cell<Rect>,
    shift: RefCell<Option<Rc<ScrollShift>>>,
}

impl RectCell {
    pub const fn new(value: Rect) -> Self {
        Self { value: Cell::new(value), shift: RefCell::new(None) }
    }

    pub fn get(&self) -> Rect {
        let r = self.value.get();
        Rect { y: r.y + self.shift.borrow().as_ref().map_or(0, |shift| shift.total()), ..r }
    }

    pub fn set(&self, r: Rect) {
        let y = self.shift.borrow().as_ref().map_or(0, |shift| shift.total());
        self.value.set(Rect { y: r.y - y, ..r });
    }

    /// Screen-space y delta from before the current layout pass (while scroll is temporarily removed).
    pub(crate) fn drift(&self) -> i32 {
        self.shift.borrow().as_ref().map_or(0, |shift| shift.drift())
    }

    pub(crate) fn attach(&self, shift: Option<&Rc<ScrollShift>>) -> bool {
        let same = match (self.shift.borrow().as_ref(), shift) {
            (None, None) => true,
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            _ => false,
        };
        if !same {
            let rect = self.get();
            *self.shift.borrow_mut() = shift.cloned();
            self.set(rect);
        }
        !same
    }
}

enum BoxOwner {
    Container(std::rc::Weak<ContainerNode>),
    Leaf(std::rc::Weak<crate::leaf::LeafNode<dyn crate::leaf::Leaf>>),
}

impl BoxOwner {
    fn upgrade(&self) -> Option<Element> {
        match self {
            Self::Container(n) => n.upgrade().map(Element::Container),
            Self::Leaf(n) => n.upgrade().map(Element::Leaf),
        }
    }
}

/// Hot per-element style fields; rarely-set properties live in [`Cold`] via `Deref`.
pub struct BoxStyle {
    pub(crate) link: crate::element::Link,
    pub rect: RectCell,
    pub fg: Cell<Option<u32>>,
    pub bg: Cell<Option<u32>>,
    pub bg_alpha: Cell<f32>,
    pub opacity: Cell<f32>,
    pub radius: Cell<i32>,
    pub z_index: Cell<i32>,
    pub w: Cell<Option<i32>>,
    pub h: Cell<Option<i32>>,
    /// Left padding (named before per-side padding existed; `padding_x` sets it and `pad_right`).
    pub pad_x: Cell<i32>,
    /// Top padding (`padding_y` sets it and `pad_bottom`).
    pub pad_y: Cell<i32>,
    pub pad_right: Cell<i32>,
    pub pad_bottom: Cell<i32>,
    pub flex: Cell<i32>,
    pub margin_top: Cell<i32>,
    pub margin_right: Cell<i32>,
    pub margin_bottom: Cell<i32>,
    pub margin_left: Cell<i32>,
    pub parent_bg: Cell<u32>,
    pub shown: Cell<bool>,
    pub hover_only: Cell<bool>,
    pub pointer: Cell<bool>,
    pub pointer_events: Cell<bool>,
    pub stretch: Cell<bool>,
    pub overflow_hidden: Cell<bool>,
    pub(crate) paint_layer: Cell<bool>,
    #[doc(hidden)]
    pub look: Cell<crate::look::Look>,
    pub(crate) bindings: Bindings,
    pub(crate) cold: ColdSlot,
}

/// Read-only view of a [`Cold`] `Cell`: reads freely via `Deref`, writes only through [`ColdMut`].
#[repr(transparent)]
pub struct ColdCell<T>(Cell<T>);

impl<T> ColdCell<T> {
    const fn new(value: T) -> Self {
        Self(Cell::new(value))
    }
}

impl<T: Copy> ColdCell<T> {
    #[inline]
    pub fn get(&self) -> T {
        self.0.get()
    }
}

/// Read-only view of a [`Cold`] `RefCell`: borrows freely via `Deref`, mutates only through [`ColdMut`].
#[repr(transparent)]
pub struct ColdRefCell<T>(RefCell<T>);

impl<T> ColdRefCell<T> {
    const fn new(value: T) -> Self {
        Self(RefCell::new(value))
    }

    #[inline]
    pub fn borrow(&self) -> std::cell::Ref<'_, T> {
        self.0.borrow()
    }
}

/// Proof that a [`Cold`] belongs exclusively to one element and may be mutated.
#[derive(Clone, Copy)]
pub struct ColdMut<'a>(&'a Cold);

impl<'a> ColdMut<'a> {
    #[inline]
    pub fn set<T>(&self, field: impl FnOnce(&Cold) -> &ColdCell<T>, value: T) {
        field(self.0).0.set(value);
    }

    #[inline]
    pub fn replace<T>(&self, field: impl FnOnce(&Cold) -> &ColdCell<T>, value: T) -> T {
        field(self.0).0.replace(value)
    }

    #[inline]
    pub fn borrow_mut<T>(&self, field: impl FnOnce(&Cold) -> &ColdRefCell<T>) -> std::cell::RefMut<'a, T> {
        field(self.0).0.borrow_mut()
    }
}

impl Deref for ColdMut<'_> {
    type Target = Cold;
    #[inline]
    fn deref(&self) -> &Cold {
        self.0
    }
}

/// Properties most elements never set. An element that leaves them alone reads one copy of the
/// defaults shared by its thread, and gets its own on the first write ([`BoxStyle::cold_mut`]).
pub struct Cold {
    pub transform: ColdCell<Transform>,
    pub background_image: ColdCell<Option<RadialGradient>>,
    pub background_attachment: ColdCell<BackgroundAttachment>,
    pub hover: ColdRefCell<Vec<HoverPatch>>,
    pub ring: ColdCell<Border>,
    /// What `border_box` added to the padding of each side.
    pub(crate) border_in: ColdCell<i32>,
    pub b_top: ColdCell<Border>,
    pub b_right: ColdCell<Border>,
    pub b_bottom: ColdCell<Border>,
    pub b_left: ColdCell<Border>,
    pub border_style: ColdCell<BorderStyle>,
    pub backdrop_blur: ColdCell<i32>,
    pub scrollbar_gutter: ColdCell<i32>,
    /// Overlay-style scrollbars hide while this is false; the content still scrolls.
    pub scrollbar_shown: ColdCell<bool>,
    /// The first is on top.
    pub shadows: ColdRefCell<Vec<Shadow>>,
    pub(crate) edge_fade: ColdRefCell<Option<Box<EdgeFade>>>,
    pub(crate) background_linear: ColdRefCell<Option<Box<LinearGradient>>>,
    pub max_w: ColdCell<Option<i32>>,
    pub max_h: ColdCell<Option<i32>>,
    pub min_w: ColdCell<Option<i32>>,
    pub min_h: ColdCell<Option<i32>>,
    pub abs: ColdCell<Option<Abs>>,
    pub cursor: ColdCell<Cursor>,
    pub on_click: ColdRefCell<Option<Box<dyn Fn()>>>,
    pub on_context_menu: ColdRefCell<Option<Box<dyn Fn(i32, i32)>>>,
    pub on_aux_click: ColdRefCell<Option<Box<dyn Fn(crate::element::AuxButton) -> bool>>>,
    /// The focus key of an element that is not an input but takes the keyboard focus.
    pub focusable: ColdRefCell<Option<Rc<str>>>,
    pub copy_as: ColdRefCell<Option<Rc<dyn Fn(crate::select::CopyPart) -> String>>>,
    /// Takes the element out of the holder it is put in: gives what stands there for it.
    pub(crate) lift: ColdRefCell<Option<Rc<dyn Fn(Element) -> Element>>>,
    pub disabled: ColdCell<bool>,
    pub on_key: ColdRefCell<Option<Box<dyn Fn(u32, bool, bool) -> bool>>>,
    pub(crate) access: ColdRefCell<Option<Box<crate::access::Access>>>,
    pub on_pointer_down: ColdRefCell<Option<Box<dyn Fn()>>>,
    pub on_hover: ColdRefCell<Option<Box<dyn Fn(bool)>>>,
    /// The tooltip's own `on_hover`, so that neither takes the other's place.
    pub(crate) on_tip: ColdRefCell<Option<Box<dyn Fn(bool)>>>,
    /// Where the pointer is over the element, from its top-left (`Element::on_pointer_move`).
    pub on_pointer_move: ColdRefCell<Option<Box<dyn Fn(i32, i32)>>>,
    pub on_click_outside: ColdRefCell<Option<Rc<dyn Fn()>>>,
    pub on_drag: ColdRefCell<Option<Box<dyn FnMut(i32, i32)>>>,
    pub on_drag_end: ColdRefCell<Option<Box<dyn Fn()>>>,
    pub find_scope: ColdCell<Option<u64>>,
    /// Selection color when this element is a `.selectable()` text scope.
    pub select: ColdCell<Option<u32>>,
    /// Excluded from text selection (gutters, labels next to selectable content).
    pub no_select: ColdCell<bool>,
    pub(crate) dnd: ColdRefCell<Option<Box<crate::dnd::DropHandlers>>>,
    /// Scroll containers: the content offset signal (0 = top) and what follows from it.
    pub scroll: ColdCell<Option<crate::signal::Signal<i32>>>,
    pub(crate) scroll_listener: ColdRefCell<Option<Listener>>,
    pub scroll_max: ColdCell<i32>,
    pub(crate) scroll_x: ColdCell<Option<crate::signal::Signal<crate::element::ScrollX>>>,
    pub(crate) follow_bottom: ColdCell<Option<i32>>,
    pub on_scroll: ColdRefCell<Option<Box<dyn Fn(i32)>>>,
    pub(crate) kept: ColdRefCell<Vec<Box<dyn std::any::Any>>>,
    pub(crate) on_size: ColdRefCell<Option<Rc<SizeWatch>>>,
    pub(crate) wheel_to: ColdRefCell<Option<crate::Element>>,
    pub on_wheel_x: ColdRefCell<Option<Box<dyn Fn(i32) -> bool>>>,
    pub on_wheel: ColdRefCell<Option<Box<dyn Fn(i32) -> bool>>>,
    pub(crate) scroll_shift: ColdRefCell<Option<Rc<ScrollShift>>>,
    pub(crate) child_y: ColdRefCell<Option<ChildEdges>>,
    /// The children's places in paint order (`ContainerNode::order_of`).
    pub(crate) order: ColdRefCell<Option<Rc<[u32]>>>,
    /// Grid or table track/gap configuration (only set on `grid`/`table` containers).
    pub grid: ColdRefCell<Option<Box<crate::element::GridSpec>>>,
    /// Grid item placement or table cell span (`col_span`/`row_span`).
    pub grid_item: ColdCell<crate::element::GridItem>,
}

/// Cached vertical bounds of a long column's children for binary-searching visible rows.
#[derive(Default)]
pub(crate) struct ChildEdges {
    /// `(top, max_bottom_so_far)` relative to column top; shorter than `count` after partial shifts.
    pub edges: Vec<(i32, i32)>,
    /// How many children the column had when these were taken.
    pub count: usize,
    /// Some child sits above the one before it: the column is searched whole.
    pub unordered: bool,
}

impl Default for Cold {
    fn default() -> Self {
        Self {
            transform: ColdCell::new(Transform::IDENTITY),
            background_image: ColdCell::new(None),
            background_attachment: ColdCell::new(BackgroundAttachment::Scroll),
            hover: ColdRefCell::new(Vec::new()),
            ring: ColdCell::new(None),
            border_in: ColdCell::new(0),
            b_top: ColdCell::new(None),
            b_right: ColdCell::new(None),
            b_bottom: ColdCell::new(None),
            b_left: ColdCell::new(None),
            border_style: ColdCell::new(BorderStyle::Solid),
            backdrop_blur: ColdCell::new(0),
            scrollbar_gutter: ColdCell::new(0),
            scrollbar_shown: ColdCell::new(true),
            shadows: ColdRefCell::new(Vec::new()),
            edge_fade: ColdRefCell::new(None),
            background_linear: ColdRefCell::new(None),
            max_w: ColdCell::new(None),
            max_h: ColdCell::new(None),
            min_w: ColdCell::new(None),
            min_h: ColdCell::new(None),
            abs: ColdCell::new(None),
            cursor: ColdCell::new(Cursor::Auto),
            on_click: ColdRefCell::new(None),
            on_context_menu: ColdRefCell::new(None),
            on_aux_click: ColdRefCell::new(None),
            focusable: ColdRefCell::new(None),
            copy_as: ColdRefCell::new(None),
            lift: ColdRefCell::new(None),
            disabled: ColdCell::new(false),
            on_key: ColdRefCell::new(None),
            access: ColdRefCell::new(None),
            on_pointer_down: ColdRefCell::new(None),
            on_hover: ColdRefCell::new(None),
            on_tip: ColdRefCell::new(None),
            on_pointer_move: ColdRefCell::new(None),
            on_click_outside: ColdRefCell::new(None),
            on_drag: ColdRefCell::new(None),
            on_drag_end: ColdRefCell::new(None),
            find_scope: ColdCell::new(None),
            select: ColdCell::new(None),
            no_select: ColdCell::new(false),
            dnd: ColdRefCell::new(None),
            scroll: ColdCell::new(None),
            scroll_listener: ColdRefCell::new(None),
            scroll_max: ColdCell::new(0),
            scroll_x: ColdCell::new(None),
            follow_bottom: ColdCell::new(None),
            on_scroll: ColdRefCell::new(None),
            kept: ColdRefCell::new(Vec::new()),
            on_size: ColdRefCell::new(None),
            wheel_to: ColdRefCell::new(None),
            on_wheel_x: ColdRefCell::new(None),
            on_wheel: ColdRefCell::new(None),
            scroll_shift: ColdRefCell::new(None),
            child_y: ColdRefCell::new(None),
            order: ColdRefCell::new(None),
            grid: ColdRefCell::new(None),
            grid_item: ColdCell::new(crate::element::GridItem { col_start: 0, col_span: 1, row_start: 0, row_span: 1 }),
        }
    }
}

pub(crate) struct SizeWatch {
    pub tell: Box<dyn Fn(i32, i32)>,
    pub now: Cell<(i32, i32)>,
    pub told: Cell<(i32, i32)>,
    pub queued: Cell<bool>,
}

impl SizeWatch {
    /// Defers notification until after layout settles so multiple passes fire at most once.
    pub fn note(self: &Rc<Self>, size: (i32, i32)) {
        self.now.set(size);
        if size == self.told.get() || self.queued.replace(true) {
            return;
        }
        let watch = self.clone();
        crate::win::defer(move || {
            watch.queued.set(false);
            let now = watch.now.get();
            if watch.told.replace(now) != now {
                (watch.tell)(now.0, now.1);
            }
        });
    }
}

fn paints_border(border: &ColdCell<Border>) -> bool {
    border.get().is_some_and(|(width, _)| width > 0)
}

thread_local! {
    // Leaked once per thread and never written (enforced by ColdCell/ColdRefCell): no destructor,
    // so elements dropped while the thread winds down can still tell it from an owned copy.
    static SHARED_COLD: Cell<*const Cold> = const { Cell::new(std::ptr::null()) };
}

fn shared_cold() -> *const Cold {
    let shared = SHARED_COLD.get();
    if !shared.is_null() {
        return shared;
    }
    let shared: *const Cold = Box::leak(Box::new(Cold::default()));
    SHARED_COLD.set(shared);
    shared
}

/// The address of an element's [`Cold`]; the low bit says the element owns it.
pub(crate) struct ColdSlot(Cell<usize>);

impl ColdSlot {
    fn shared() -> Self {
        Self(Cell::new(shared_cold() as usize))
    }

    fn get(&self) -> &Cold {
        // SAFETY: either the thread's leaked defaults or a box this slot owns until it drops.
        unsafe { &*((self.0.get() & !1) as *const Cold) }
    }

    fn owned(&self) -> bool {
        self.0.get() & 1 == 1
    }

    fn own(&self) -> &Cold {
        if !self.owned() {
            self.0.set(Box::into_raw(Box::new(Cold::default())) as usize | 1);
        }
        self.get()
    }
}

impl Drop for ColdSlot {
    fn drop(&mut self) {
        if self.owned() {
            // SAFETY: `own` made this box and nothing else frees it.
            drop(unsafe { Box::from_raw((self.0.get() & !1) as *mut Cold) });
        }
    }
}

impl Deref for BoxStyle {
    type Target = Cold;
    fn deref(&self) -> &Cold {
        self.cold.get()
    }
}

/// One layer of a CSS `box-shadow`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub color: u32,
    pub alpha: f32,
    pub blur: i32,
    pub x: i32,
    pub y: i32,
    /// How much larger than the box the shadow is on each side; negative is smaller.
    pub spread: i32,
    /// Drawn inside the box, over its background.
    pub inset: bool,
}

impl Shadow {
    pub fn new(color: u32, alpha: f32, blur: i32, x: i32, y: i32) -> Self {
        Self { color, alpha: alpha.clamp(0.0, 1.0), blur: blur.max(0), x, y, spread: 0, inset: false }
    }

    pub fn spread(self, spread: i32) -> Self {
        Self { spread, ..self }
    }

    pub fn inset(self) -> Self {
        Self { inset: true, ..self }
    }

    pub(crate) fn reach(&self, r: Rect) -> Rect {
        if self.inset { return r; }
        let (shape, _) = crate::raster::shadow_shape(r, 0, [self.x, self.y], self.spread, false);
        if shape.w <= 0 || shape.h <= 0 { return r; }
        shape.inflate(crate::raster::blur_support(self.blur))
    }
}

/// The layers of a `box-shadow`, the first on top. Made from one [`Shadow`] or an array of them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shadows([Option<Shadow>; Shadows::MOST]);

impl Shadows {
    pub const MOST: usize = 4;
    pub const NONE: Self = Self([None; Self::MOST]);

    pub(crate) fn iter(&self) -> impl DoubleEndedIterator<Item = Shadow> + '_ {
        self.0.iter().filter_map(|layer| *layer)
    }
}

impl From<Shadow> for Shadows {
    fn from(layer: Shadow) -> Self {
        [layer].into()
    }
}

impl<const N: usize> From<[Shadow; N]> for Shadows {
    fn from(layers: [Shadow; N]) -> Self {
        assert!(N <= Self::MOST, "a box shadow has at most {} layers", Self::MOST);
        let mut held = Self::NONE;
        for (slot, layer) in held.0.iter_mut().zip(layers) {
            *slot = Some(layer);
        }
        held
    }
}

impl From<Shadow> for Property<Shadows> {
    fn from(layer: Shadow) -> Self {
        Self::Value(layer.into())
    }
}

impl<const N: usize> From<[Shadow; N]> for Property<Shadows> {
    fn from(layers: [Shadow; N]) -> Self {
        Self::Value(layers.into())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RadialGradient {
    pub inner: u32,
    pub outer: u32,
    pub start: f32,
    pub end: f32,
}

/// One color of a [`LinearGradient`] and where along the gradient line it sits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorStop {
    pub color: u32,
    pub alpha: f32,
    /// Pixels from the start of the gradient line when `px`, else a part of its length (0.0 to 1.0).
    pub at: f32,
    pub px: bool,
}

impl ColorStop {
    /// CSS `color 50%`: `at` is a part of the gradient line.
    pub const fn part(color: u32, alpha: f32, at: f32) -> Self {
        Self { color, alpha, at, px: false }
    }

    /// CSS `color 2px`.
    pub const fn px(color: u32, alpha: f32, at: f32) -> Self {
        Self { color, alpha, at, px: true }
    }
}

/// CSS `linear-gradient` / `repeating-linear-gradient` (`angle` in CSS degrees: 0 = up, 90 = right),
/// optionally tiled via [`tile`](Self::tile). Drawn as solid runs (cheap when axis-aligned or
/// small-tiled; expensive when smooth & slanted). Children draw against the base bg, not the gradient.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinearGradient {
    pub angle: f32,
    stops: [ColorStop; Self::MAX_STOPS],
    len: u8,
    pub repeating: bool,
    pub tile: Option<(i32, i32)>,
}

impl LinearGradient {
    pub const MAX_STOPS: usize = 8;

    pub fn new(angle: f32, stops: &[ColorStop]) -> Self {
        assert!((2..=Self::MAX_STOPS).contains(&stops.len()), "a linear gradient takes 2 to {} stops", Self::MAX_STOPS);
        assert!(angle.is_finite() && stops.iter().all(|s| s.at.is_finite()), "linear gradient values must be finite");
        let mut own = [stops[0]; Self::MAX_STOPS];
        own[..stops.len()].copy_from_slice(stops);
        Self { angle, stops: own, len: stops.len() as u8, repeating: false, tile: None }
    }

    /// CSS `repeating-linear-gradient`: the stops start over after the last one.
    pub const fn repeating(self) -> Self {
        Self { repeating: true, ..self }
    }

    /// CSS `background-size` in pixels, repeated in both directions.
    pub const fn tile(self, w: i32, h: i32) -> Self {
        Self { tile: Some((w, h)), ..self }
    }

    pub fn stops(&self) -> &[ColorStop] {
        &self.stops[..self.len as usize]
    }

    pub(crate) fn direction(&self) -> (f32, f32) {
        let (sin, cos) = self.angle.to_radians().sin_cos();
        let snap = |v: f32| if v.abs() < 1e-5 { 0.0 } else { v };
        (snap(sin), snap(-cos))
    }

    pub(crate) fn sample(&self, w: i32, h: i32, x: i32, y: i32) -> (u32, u8) {
        let (dx, dy) = self.direction();
        let length = (w as f32 * dx).abs() + (h as f32 * dy).abs();
        let mut places = [0.0f32; Self::MAX_STOPS];
        let mut last = f32::MIN;
        for (place, stop) in places.iter_mut().zip(self.stops()) {
            last = last.max(if stop.px { stop.at } else { stop.at * length });
            *place = last;
        }
        let stops = self.stops();
        let places = &places[..stops.len()];
        let mut t = (x as f32 + 0.5 - w as f32 / 2.0) * dx + (y as f32 + 0.5 - h as f32 / 2.0) * dy + length / 2.0;
        let (first, end) = (places[0], places[stops.len() - 1]);
        if self.repeating && end > first {
            t = first + (t - first).rem_euclid(end - first);
        }
        let pre = |s: &ColorStop| {
            let a = s.alpha.clamp(0.0, 1.0);
            [((s.color >> 16) & 255) as f32 * a, ((s.color >> 8) & 255) as f32 * a, (s.color & 255) as f32 * a, a]
        };
        let color = if t < first {
            pre(&stops[0])
        } else if let Some(i) = (0..stops.len() - 1).find(|&i| t < places[i + 1]) {
            let (a, b) = (pre(&stops[i]), pre(&stops[i + 1]));
            let k = ((t - places[i]) / (places[i + 1] - places[i])).clamp(0.0, 1.0);
            std::array::from_fn(|c| a[c] + (b[c] - a[c]) * k)
        } else {
            pre(&stops[stops.len() - 1])
        };
        let alpha = (color[3] * 255.0).round() as u8;
        if alpha == 0 { return (0, 0); }
        let channel = |v: f32| ((v / color[3]).round() as u32).min(255);
        (channel(color[0]) << 16 | channel(color[1]) << 8 | channel(color[2]), alpha)
    }
}

/// Per-edge fade distances in px (like CSS `mask-image` linear gradients); overlapping sides
/// multiply their alphas.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EdgeFade {
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub left: i32,
    /// Caps top/bottom fades to the amount scrolled past each end so ends remain crisp.
    pub scrolled: bool,
    /// With `scrolled`: an end fades over its full length as soon as anything is past it.
    pub whole: bool,
    /// Ordered `(place, alpha)` stops from `0.0` (edge) to `1.0` (fade end); empty = linear.
    pub curve: &'static [(f32, f32)],
}

impl EdgeFade {
    /// Top and bottom, each over what is scrolled past it and `px` at most.
    pub const fn scroll(px: i32) -> Self {
        Self { top: px, right: 0, bottom: px, left: 0, scrolled: true, whole: false, curve: &[] }
    }

    pub const fn top(px: i32) -> Self {
        Self { top: px, right: 0, bottom: 0, left: 0, scrolled: false, whole: false, curve: &[] }
    }

    pub const fn bottom(px: i32) -> Self {
        Self { top: 0, right: 0, bottom: px, left: 0, scrolled: false, whole: false, curve: &[] }
    }

    /// Left and right, for a row that scrolls sideways.
    pub const fn sides(left: i32, right: i32) -> Self {
        Self { top: 0, right, bottom: 0, left, scrolled: false, whole: false, curve: &[] }
    }

    /// `scroll`, with each end fading over all of its length once anything is past it.
    pub const fn whole(self) -> Self {
        Self { whole: true, ..self }
    }

    pub const fn curve(self, curve: &'static [(f32, f32)]) -> Self {
        Self { curve, ..self }
    }

    pub(crate) fn alpha(&self, at: i32, over: i32) -> f32 {
        if at >= over { return 1.0; }
        let place = (at as f32 + 0.5) / over as f32;
        let Some(next) = self.curve.iter().position(|stop| stop.0 >= place) else {
            return self.curve.last().map_or(place, |stop| stop.1);
        };
        let (x1, a1) = self.curve[next];
        let Some(&(x0, a0)) = next.checked_sub(1).map(|i| &self.curve[i]) else { return a1 };
        if x1 > x0 { a0 + (a1 - a0) * (place - x0) / (x1 - x0) } else { a1 }
    }
}

/// A paint-only 2D transform: CSS `scale` about `transform-origin`, then `translate`.
/// Layout, hit testing and `.on_click_outside` keep using the untransformed box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    /// Scale origin as fractions of the element's box; `(0.5, 0.5)` is its center.
    pub origin: (f32, f32),
}

impl Transform {
    pub const IDENTITY: Self = Self { x: 0.0, y: 0.0, scale: 1.0, origin: (0.5, 0.5) };

    pub fn translate(x: f32, y: f32) -> Self {
        Self { x, y, ..Self::IDENTITY }
    }

    pub fn scale(scale: f32) -> Self {
        Self { scale, ..Self::IDENTITY }
    }

    pub fn with_origin(self, x: f32, y: f32) -> Self {
        Self { origin: (x, y), ..self }
    }

    pub fn is_identity(&self) -> bool {
        self.x == 0.0 && self.y == 0.0 && self.scale == 1.0
    }

    /// Maps `r` into window `[x0, y0, x1, y1]`; pure translations snap to whole pixels for crisp text.
    pub(crate) fn map(&self, frame: Rect, r: Rect) -> [f32; 4] {
        let scale = self.scale.max(0.0);
        let (dx, dy) = if scale == 1.0 { (self.x.round(), self.y.round()) } else { (self.x, self.y) };
        let ox = frame.x as f32 + frame.w as f32 * self.origin.0;
        let oy = frame.y as f32 + frame.h as f32 * self.origin.1;
        let x = |v: i32| ox + (v as f32 - ox) * scale + dx;
        let y = |v: i32| oy + (v as f32 - oy) * scale + dy;
        [x(r.x), y(r.y), x(r.x + r.w), y(r.y + r.h)]
    }

    pub(crate) fn bounds(&self, frame: Rect, r: Rect) -> Rect {
        let [x0, y0, x1, y1] = self.map(frame, r);
        let (x0, y0) = (x0.floor() as i32, y0.floor() as i32);
        Rect { x: x0, y: y0, w: x1.ceil() as i32 - x0, h: y1.ceil() as i32 - y0 }
    }
}

/// CSS `border-style` for `.border` and the per-side borders.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BorderStyle {
    Solid,
    /// Dashes 3x the border width long, spaced so each edge starts and ends on a dash.
    Dashed,
    /// Square dots the border width long, one width apart.
    Dotted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BackgroundAttachment {
    Scroll,
    Fixed,
}

impl Default for BoxStyle {
    fn default() -> Self {
        Self {
            link: Default::default(),
            rect: RectCell::new(Rect { x: 0, y: 0, w: 0, h: 0 }),
            fg: Cell::new(None),
            bg: Cell::new(None),
            bg_alpha: Cell::new(1.0),
            opacity: Cell::new(1.0),
            radius: Cell::new(0),
            z_index: Cell::new(0),
            w: Cell::new(None),
            h: Cell::new(None),
            pad_x: Cell::new(0),
            pad_y: Cell::new(0),
            pad_right: Cell::new(0),
            pad_bottom: Cell::new(0),
            flex: Cell::new(0),
            margin_top: Cell::new(0),
            margin_right: Cell::new(0),
            margin_bottom: Cell::new(0),
            margin_left: Cell::new(0),
            parent_bg: Cell::new(0),
            shown: Cell::new(true),
            hover_only: Cell::new(false),
            pointer: Cell::new(false),
            pointer_events: Cell::new(true),
            stretch: Cell::new(false),
            overflow_hidden: Cell::new(false),
            paint_layer: Cell::new(false),
            look: Cell::default(),
            bindings: Bindings::default(),
            cold: ColdSlot::shared(),
        }
    }
}

impl BoxStyle {
    pub(crate) fn transform_pending(&self) -> bool {
        self.bindings.iter().any(|b| b.head().dirty.get() && b.head().mask.get() & keys::TRANSFORM != 0)
    }

    /// This element's own [`Cold`], made on the first call. Every write to a cold property
    /// goes through here; reading through `Deref` never allocates.
    pub fn cold_mut(&self) -> ColdMut<'_> {
        ColdMut(self.cold.own())
    }

    pub(crate) fn cold_if_owned(&self) -> Option<ColdMut<'_>> {
        self.cold.owned().then(|| ColdMut(self.cold.get()))
    }

    /// Whether any cold property was ever written on this element.
    pub fn has_cold(&self) -> bool {
        self.cold.owned()
    }

    pub(crate) fn clear_child_index(&self) {
        if let Some(cold) = self.cold_if_owned() {
            cold.borrow_mut(|c| &c.child_y).take();
        }
    }

    pub(crate) fn trim_child_index(&self, len: usize) {
        let Some(cold) = self.cold_if_owned() else { return };
        let mut cached = cold.borrow_mut(|c| &c.child_y);
        match cached.as_mut() {
            Some(index) if !index.unordered => index.edges.truncate(len),
            _ => *cached = None,
        }
    }

    pub fn content_rect(&self) -> Rect {
        let r = self.rect.get();
        Rect {
            x: r.x + self.pad_left(),
            y: r.y + self.pad_top(),
            w: (r.w - self.pad_h()).max(0),
            h: (r.h - self.pad_v()).max(0),
        }
    }

    #[inline]
    pub fn pad_left(&self) -> i32 {
        self.pad_x.get()
    }

    #[inline]
    pub fn pad_top(&self) -> i32 {
        self.pad_y.get()
    }

    pub fn pad_h(&self) -> i32 {
        self.pad_x.get() + self.pad_right.get()
    }

    pub fn pad_v(&self) -> i32 {
        self.pad_y.get() + self.pad_bottom.get()
    }

    #[inline]
    pub(crate) fn has_side_borders(&self) -> bool {
        self.has_cold() && [&self.b_top, &self.b_right, &self.b_bottom, &self.b_left].into_iter().any(paints_border)
    }

    #[inline]
    pub(crate) fn has_ring(&self) -> bool {
        self.has_cold() && paints_border(&self.ring)
    }

    pub(crate) fn patch_hover(&self, key: u128, run: impl Fn(&mut Style) + 'static) {
        let mut patches = self.cold_mut().borrow_mut(|c| &c.hover);
        let patch = HoverPatch {
            key,
            run: Box::new(run),
        };
        if key != 0 {
            if let Some(previous) = patches.iter_mut().find(|p| p.key == key) {
                *previous = patch;
                return;
            }
        }
        patches.push(patch);
    }
}

impl Element {
    pub(crate) fn box_style(&self) -> Option<&BoxStyle> {
        match self {
            Self::Container(n) => Some(&n.box_),
            Self::Leaf(n) => Some(&n.box_),
            _ => None,
        }
    }

    pub(crate) fn with_target<R>(&self, f: impl FnOnce(&Element) -> R) -> R {
        match self {
            Self::Show(n) => n.inner.with_target(f),
            Self::Reactive(n) => n.inner.borrow().with_target(f),
            _ => f(self),
        }
    }

    fn box_owner(&self) -> BoxOwner {
        self.with_target(|el| match el {
            Self::Container(n) => BoxOwner::Container(Rc::downgrade(n)),
            Self::Leaf(n) => BoxOwner::Leaf(Rc::downgrade(n)),
            _ => unreachable!(),
        })
    }

    pub(crate) fn link(&self) -> &crate::element::Link {
        match self {
            Self::Container(n) => &n.box_.link,
            Self::Leaf(n) => &n.box_.link,
            Self::Show(n) => &n.link,
            Self::Reactive(n) => &n.link,
        }
    }

    pub(crate) fn with_box<R>(&self, f: impl FnOnce(&BoxStyle) -> R) -> R {
        self.with_target(|el| f(el.box_style().unwrap()))
    }

    /// Binds a reactive or static property on any element (for custom leaf crates).
    pub fn bind_property<T: Clone + PartialEq + 'static>(
        self,
        value: impl Into<Property<T>>,
        mask: u128,
        layout: bool,
        set: impl Fn(&Element, T) + 'static,
    ) -> Self {
        self.property(value, mask, layout, move |el, v, _| set(el, v))
    }

    pub(crate) fn property<T: Clone + PartialEq + 'static>(
        self,
        value: impl Into<Property<T>>,
        mask: u128,
        layout: bool,
        set: impl Fn(&Element, T, u128) + 'static,
    ) -> Self {
        self.with_box(|style| {
            style.bindings.release(mask);
            if mask & (keys::HOVER_BG | keys::HOVER_ALPHA) != 0 {
                if let Some(cold) = style.cold_if_owned() {
                    cold.borrow_mut(|c| &c.hover).retain(|patch| {
                        (mask & keys::HOVER_BG == 0 || patch.key != keys::HOVER_BG)
                            && (mask & keys::HOVER_ALPHA == 0 || patch.key != keys::HOVER_ALPHA)
                    });
                }
            }
        });
        match value.into() {
            Property::Value(value) => set(&self, value, mask),
            Property::Dynamic(mut value) => {
                let mut last = None;
                let binding = Rc::new(Binding {
                    head: BindingHead { mask: Cell::new(mask), layout, dirty: Cell::new(false), next: Cell::new(None) },
                    window: crate::window::current(),
                    owner: self.box_owner(),
                    // Built straight into the `Rc` it is tracked through, and never taken out.
                    subscriptions: unsafe { Subscriptions::new() },
                    run: RefCell::new(move |el: &Element, mask: u128| {
                        let value = value();
                        if last.as_ref() == Some(&value) {
                            return false;
                        }
                        last = Some(value.clone());
                        set(el, value, mask);
                        true
                    }),
                });
                let listener: Listener = binding.clone();
                tracked(&listener, || binding.run(&self, mask));
                self.with_box(|s| s.bindings.push(binding));
            }
        }
        self
    }

    #[cfg(test)]
    pub(crate) fn update_properties(&self) -> (bool, bool) {
        let (paint, layout, _) = self.update_property_mask();
        (paint, layout)
    }

    pub(crate) fn update_property_mask(&self) -> (bool, bool, u128) {
        let Some(style) = self.box_style() else {
            return (false, false, 0);
        };
        let (mut paint, mut layout, mut layout_mask) = (false, false, 0);
        for binding in style.bindings.iter() {
            let head = binding.head();
            if !head.dirty.replace(false) { continue; }
            let listener: Listener = binding.clone();
            crate::stats::work::add(crate::stats::work::BINDS, 1);
            let timed = crate::stats::work::time(crate::stats::work::T_BINDINGS);
            let changed = tracked(&listener, || binding.run(self, head.mask.get()));
            drop(timed);
            if changed {
                paint = true;
                layout |= head.layout;
                if head.layout { layout_mask |= head.mask.get(); }
                let order = keys::SHOWN | keys::Z_INDEX | keys::MODAL | keys::ABS_LEFT | keys::ABS_RIGHT | keys::ABS_TOP | keys::ABS_BOTTOM;
                if head.mask.get() & order != 0 { crate::engine::note_structure(); }
            }
        }
        (paint, layout, layout_mask)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{button, canvas, column, input, label, signal, slider};

    #[test]
    fn transform_snaps_translations_and_scales_about_its_origin() {
        let frame = Rect { x: 10, y: 20, w: 100, h: 50 };
        assert_eq!(Transform::translate(0.4, 1.6).map(frame, frame), [10.0, 22.0, 110.0, 72.0]);
        let shrunk = Transform::scale(0.5).with_origin(0.0, 1.0).map(frame, frame);
        assert_eq!(shrunk, [10.0, 45.0, 60.0, 70.0]);
        let r = Transform { x: 0.5, ..Transform::scale(0.98) }.bounds(frame, frame);
        assert_eq!((r.x, r.y, r.w, r.h), (11, 20, 99, 50));
    }

    #[test]
    fn shared_rectangles_keep_window_coordinates_and_release_their_offset() {
        let shift = Rc::new(ScrollShift::default());
        let weak = Rc::downgrade(&shift);
        let rect = RectCell::new(Rect { x: 4, y: 20, w: 10, h: 12 });
        rect.attach(Some(&shift));
        shift.y.set(-8);
        assert_eq!(rect.get().y, 12);
        assert_eq!(rect.value.get().y, 20);
        rect.set(Rect { x: 6, y: 30, w: 10, h: 12 });
        assert_eq!((rect.get().x, rect.get().y), (6, 30));
        shift.y.set(-18);
        assert_eq!(rect.get().y, 20);
        rect.attach(None);
        assert_eq!(rect.get().y, 20);
        drop(shift);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn common_properties_apply_to_every_kind_without_changing_identity() {
        let elements = [
            label("x"),
            button("x", || {}),
            input("box-properties", "", ""),
            canvas(5, 5, |_| {}),
            slider(0, 10, 0, |_| {}),
            column([]),
        ];
        for el in elements {
            let id = crate::engine::id_of(&el);
            let el = el
                .width(80)
                .height(40)
                .padding(4)
                .background(0x123456)
                .radius(6)
                .border(2, 0xffffff)
                .margin_left(3)
                .abs_right(5);
            assert_eq!(crate::engine::id_of(&el), id);
            el.with_box(|s| {
                assert_eq!((s.w.get(), s.h.get()), (Some(80), Some(40)));
                assert_eq!((s.pad_x.get(), s.pad_y.get()), (4, 4));
                assert_eq!(s.bg.get(), Some(0x123456));
                assert_eq!(s.ring.get(), Some((2, 0xffffff)));
                assert_eq!(s.abs.get().unwrap().right, Some(5));
                assert!(s.bindings.is_empty());
            });
        }
    }

    #[test]
    fn reactive_values_distinguish_paint_layout_and_equal_results() {
        let amount = signal(0);
        let el = label("x").background(move || if amount.get() < 5 { 0x111111 } else { 0x222222 });
        amount.set(1);
        assert_eq!(el.update_properties(), (false, false));
        amount.set(5);
        assert_eq!(el.update_properties(), (true, false));
        el.with_box(|s| assert_eq!(s.bg.get(), Some(0x222222)));
        let width = signal(10);
        let el = el.width(move || width.get());
        width.set(20);
        assert_eq!(el.update_properties(), (true, true));
        el.with_box(|s| assert_eq!(s.w.get(), Some(20)));
        assert_eq!(el.update_properties(), (false, false));
    }

    #[test]
    fn later_properties_override_bindings_without_disabling_other_axes() {
        let padding = signal(3);
        let width = signal(10);
        let el = canvas(5, 5, |_| {})
            .padding(move || padding.get())
            .padding_x(12)
            .width(move || width.get())
            .width(42);
        padding.set(8);
        width.set(100);
        assert_eq!(el.update_properties(), (true, true));
        el.with_box(|s| {
            assert_eq!((s.pad_x.get(), s.pad_y.get()), (12, 8));
            assert_eq!(s.w.get(), Some(42));
            assert_eq!(s.bindings.len(), 1);
        });
    }

    #[test]
    fn border_arguments_and_hover_sugar_bind_independently() {
        let width = signal(1);
        let color = signal(0x111111);
        let el = label("x")
            .border(move || width.get(), move || color.get())
            .background_hover(move || color.get());
        for i in 2..5 {
            width.set(i);
            color.set(i as u32);
            assert_eq!(el.update_properties(), (true, false));
            el.with_box(|s| {
                assert_eq!(s.ring.get(), Some((i, i as u32)));
                assert_eq!(s.hover.borrow().len(), 1);
                let mut style = Style::default();
                (s.hover.borrow()[0].run)(&mut style);
                assert_eq!(style.bg, Some(i as u32));
            });
        }
    }

    #[test]
    fn hover_assignments_keep_chaining_order_across_dynamic_updates() {
        let color = signal(0x111111);
        let el = label("x")
            .background_hover(move || color.get())
            .hover(|s| s.bg = Some(0xffffff));
        color.set(0x222222);
        el.update_properties();
        el.with_box(|s| {
            let mut style = Style::default();
            for patch in s.hover.borrow().iter() {
                (patch.run)(&mut style);
            }
            assert_eq!(style.bg, Some(0xffffff));
        });
        let el = el.background_hover(0x333333);
        el.with_box(|s| {
            let mut style = Style::default();
            for patch in s.hover.borrow().iter() {
                (patch.run)(&mut style);
            }
            assert_eq!(style.bg, Some(0x333333));
        });
    }

    #[test]
    fn dropping_a_bound_element_releases_its_closures() {
        let value = signal(1);
        let captured = Rc::new(());
        let weak = Rc::downgrade(&captured);
        let el = canvas(5, 5, |_| {}).width(move || {
            let _ = &captured;
            value.get()
        });
        assert!(weak.upgrade().is_some());
        drop(el);
        assert!(weak.upgrade().is_none());
        value.set(2);
    }

    #[test]
    fn direct_bindings_preserve_input_edits_and_undo() {
        let color = signal(0x123456);
        let el = input("direct-property-binding", "", "").color(move || color.get());
        el.with_leaf::<crate::element::InputNode, _>(|_, node| {
            node.handle_char('x');
            color.set(0xabcdef);
            assert_eq!(el.update_properties(), (true, false));
            assert_eq!(&*node.value.borrow(), "x");
            assert!(node.handle_key(0x5A, true, false));
            assert_eq!(&*node.value.borrow(), "");
        }).unwrap();
    }

    #[test]
    #[should_panic(expected = "gap() requires a row or column")]
    fn leaf_gap_reports_misuse() {
        label("x").gap(4);
    }

    #[test]
    #[should_panic(expected = "justify_between() requires a row or column")]
    fn leaf_justification_reports_misuse() {
        button("x", || {}).justify_between();
    }

    #[test]
    #[should_panic(expected = "flex_wrap() requires a row")]
    fn column_wrapping_reports_misuse() {
        column([]).flex_wrap();
    }
}

#[cfg(test)]
mod cold_tests {
    use super::*;

    #[test]
    fn rare_fields_cost_nothing_until_one_is_written() {
        let (plain, other, styled) = (BoxStyle::default(), BoxStyle::default(), BoxStyle::default());
        assert!(!plain.has_cold() && !styled.has_cold());
        assert!(std::ptr::eq::<Cold>(&*plain, &*other), "untouched boxes read one shared default");
        styled.cold_mut().set(|c| &c.max_w, Some(40));
        let own: *const Cold = &*styled;
        styled.cold_mut().set(|c| &c.min_w, Some(10));
        assert!(styled.has_cold() && std::ptr::eq(own, &*styled), "the first write allocates, later ones reuse");
        assert_eq!((styled.max_w.get(), styled.min_w.get()), (Some(40), Some(10)));
        assert_eq!((plain.max_w.get(), plain.min_w.get()), (None, None), "the shared default stays pristine");
    }

    #[test]
    fn nodes_stay_small() {
        // A tree holds one of these per element: growth here is paid hundreds of thousands of times.
        assert!(std::mem::size_of::<BoxStyle>() <= 192, "BoxStyle is {}", std::mem::size_of::<BoxStyle>());
        assert!(std::mem::size_of::<crate::element::ContainerNode>() <= 288, "ContainerNode is {}", std::mem::size_of::<crate::element::ContainerNode>());
        // Debug builds add the style the caches were filled under.
        assert!(std::mem::size_of::<crate::element::TextNode>() <= 304, "TextNode is {}", std::mem::size_of::<crate::element::TextNode>());
        assert!(std::mem::size_of::<crate::element::Link>() <= 24, "Link is {}", std::mem::size_of::<crate::element::Link>());
    }
}
