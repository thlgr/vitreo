use std::any::Any;
use std::hash::Hasher;
use std::rc::{Rc, Weak};

use crate::damage::Damage;
use crate::element::{Border, Cursor, Element};
use crate::style::BoxStyle;
use crate::{Face, Rect};

/// Single-allocation wrapper holding a leaf's shared [`BoxStyle`] alongside its concrete state.
#[repr(C)]
pub struct LeafNode<T: ?Sized> {
    pub box_: BoxStyle,
    pub state: T,
}

impl<T: ?Sized> std::ops::Deref for LeafNode<T> {
    type Target = BoxStyle;
    fn deref(&self) -> &BoxStyle {
        &self.box_
    }
}

/// Result of a pointer press on a [`Leaf`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerResult {
    /// Leaf did not handle the press; fall back to `BoxStyle` click/drag handlers.
    Ignored,
    /// Leaf handled the press and consumed the click.
    Handled,
    /// Leaf captured pointer dragging (`pointer_drag` / `pointer_up` will follow).
    Drag,
}

/// Context passed to [`Leaf::update`] during a frame update pass.
pub struct UpdateCtx<'a> {
    pub(crate) damage: &'a mut Damage,
    pub(crate) relayout: &'a mut bool,
    pub(crate) repaint_after_layout: &'a mut Vec<Element>,
    pub(crate) el: &'a Element,
}

impl UpdateCtx<'_> {
    pub fn damage(&mut self, rect: Rect) {
        if rect.w > 0 && rect.h > 0 {
            self.damage.add(rect);
        }
    }

    pub fn relayout(&mut self) {
        *self.relayout = true;
        // Repainted where it is now, and where the layout puts it.
        crate::engine::add_rect(self.damage, crate::engine::union_rect(self.el).inflate(1));
        self.repaint_after_layout.push(self.el.clone());
    }
}

/// Pluggable leaf element behavior. Core owns only tree structure (`Container`, `Show`, `Reactive`);
/// every concrete control or custom widget implements `Leaf`.
pub trait Leaf: 'static {
    fn as_any(&self) -> &dyn Any;

    /// Natural outer width (including padding), before `max_w` clamping.
    fn natural_width(&self, box_: &BoxStyle) -> i32;

    /// Computes outer height for the given outer `width` and optional offered height,
    /// updating any internal wrapped layout.
    fn layout_height(&self, box_: &BoxStyle, width: i32, offered_h: Option<i32>) -> i32;

    /// Whether this leaf expands to fill available parent width when `box_.w` is `None`.
    fn fills_width(&self) -> bool {
        false
    }

    /// Whether what it draws is placed by the far side of its box: offered a width to fill, it
    /// takes all of it, though it caps to it.
    fn aligned(&self) -> bool {
        false
    }

    /// Whether this leaf caps its natural width to the parent's available width (`max_w_full`).
    fn caps_to_parent(&self) -> bool {
        false
    }

    /// Whether this leaf is one line of text: its box is narrowed to the room its row or column
    /// has for it, and what does not fit is cut there instead of spilling out of the container.
    fn cut_to_fit(&self) -> bool {
        false
    }

    /// Whether scroll-copy proofs can treat this leaf as deterministic content (`Canvas` returns `false`).
    fn scroll_copy_safe(&self) -> bool {
        true
    }

    /// Appends leaf-specific appearance state to `hash` for retained `paint_layer` caching.
    /// Return `false` if this leaf cannot be cached (for example, arbitrary canvas drawing).
    fn fingerprint(&self, _hash: &mut dyn Hasher) -> bool {
        true
    }

    /// Lets go of what was measured with the fonts as they were: the next layout asks again.
    fn forget_measures(&self) {}

    /// Draws the leaf's interior content using `raster::*` / `win::*`.
    fn paint(&self, box_: &BoxStyle, fg: u32);

    /// Synchronizes reactive or asynchronous state during `update_frame`.
    /// Return `true` if ancestor cached layouts should be invalidated.
    fn update(&self, _box_: &BoxStyle, _el: &Element, _ctx: &mut UpdateCtx<'_>) -> bool {
        false
    }

    /// Whether `update` must run on every update pass. Leaves that learn about their changes
    /// some other way (a signal listener, [`invalidate`]) leave this `false`, so a pass only
    /// visits what changed.
    fn polls(&self) -> bool {
        false
    }

    /// Asked of a leaf that `polls` when a pass may be due: whether `update` would find
    /// anything to do. No pass runs for the sake of a leaf that says no.
    fn poll_due(&self, _box_: &BoxStyle) -> bool {
        true
    }

    /// Optional focus key for keyboard routing and modal focus checks.
    fn focus_key(&self) -> Option<&str> {
        None
    }

    /// Optional border override when focused.
    fn focus_ring(&self) -> Option<Border> {
        None
    }

    /// Optional cursor override when hovered at `(x, y)`.
    fn hover_cursor(&self, _box_: &BoxStyle, _x: i32, _y: i32) -> Option<Cursor> {
        None
    }

    fn pointer_down(&self, _box_: &BoxStyle, _x: i32, _y: i32, _shift: bool) -> PointerResult {
        PointerResult::Ignored
    }

    /// What Enter, Space or a screen reader does to it before the app's `on_click`; false: nothing.
    fn press(&self) -> bool {
        false
    }

    fn pointer_drag(&self, _box_: &BoxStyle, _x: i32, _y: i32) {}

    fn pointer_up(&self, _box_: &BoxStyle) {}

    fn on_key(&self, _box_: &BoxStyle, _vk: u32, _ctrl: bool, _shift: bool) -> bool {
        false
    }

    fn on_char(&self, _box_: &BoxStyle, _c: char) -> bool {
        false
    }

    fn set_font_size(&self, _size: i32) -> bool {
        false
    }

    fn set_font_weight(&self, _weight: i32) -> bool {
        false
    }

    fn set_font_face(&self, _face: Face) -> bool {
        false
    }
}

/// Asks for the leaf owning `box_` to be updated on the next pass.
pub fn invalidate(box_: &BoxStyle) {
    crate::engine::invalidate_link(&box_.link);
}

/// Wraps any [`Leaf`] state into an [`Element`] with a single heap allocation.
pub fn leaf<T: Leaf + 'static>(state: T) -> Element {
    leaf_with_box(BoxStyle::default(), state)
}

/// Wraps a [`Leaf`] state with a customized initial [`BoxStyle`].
pub fn leaf_with_box<T: Leaf + 'static>(box_: BoxStyle, state: T) -> Element {
    let node: Rc<LeafNode<T>> = Rc::new(LeafNode { box_, state });
    Element::Leaf(node)
}

/// Constructs a [`Leaf`] with access to its own `Weak<LeafNode<T>>` (for signal listeners),
/// in a single heap allocation.
pub fn leaf_cyclic<T: Leaf + 'static>(
    init: impl FnOnce(&Weak<LeafNode<T>>) -> (BoxStyle, T),
) -> (Element, Rc<LeafNode<T>>) {
    let node: Rc<LeafNode<T>> = Rc::new_cyclic(|weak| {
        let (box_, state) = init(weak);
        LeafNode { box_, state }
    });
    let el = Element::Leaf(node.clone());
    (el, node)
}
