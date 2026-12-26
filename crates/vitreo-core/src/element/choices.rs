use std::cell::{Cell, RefCell};
use std::hash::Hash;
use std::rc::Weak;

use crate::access::Role;
use crate::engine::mix;
use crate::leaf::{leaf_cyclic, Leaf, LeafNode, PointerResult};
use crate::look::{self, Look};
use crate::raster::fill_rounded;
use crate::signal::{tracked, Listener, Signal};
use crate::style::{keys, BoxStyle};
use crate::svg::Svg;
use crate::{key, Face, Rect};

use super::text::hash_with;
use super::{column, focus_key, focus_ring, row, Cursor, Element, BASE_FONT};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum ChoiceKind {
    Check,
    Switch,
    Tab,
    /// An entry of a menu.
    Item,
    /// The button that opens a menu.
    Opener,
    /// The cross of a dialog.
    Close,
}

/// A control that is on or off, by itself or as one of several.
pub struct ChoiceNode {
    pub kind: ChoiceKind,
    pub label: String,
    /// What an `item` says at its right.
    pub hint: RefCell<String>,
    pub size: Cell<i32>,
    pub weight: Cell<i32>,
    pub face: Cell<Face>,
    on: Cell<bool>,
    read: RefCell<Box<dyn Fn() -> bool>>,
    act: RefCell<Box<dyn Fn()>>,
    listener: Listener,
}

/// The part of a checkbox or a switch that shows its value.
const BLOCK: i32 = 28;
const TRACK: i32 = 54;
const KNOB: i32 = 22;
const KNOB_HELD: i32 = 26;
const INSET: i32 = 4;
const ICON: i32 = 16;
const HINT_FONT: i32 = 13;

const CHECK: Svg = Svg::stroked([0.0, 0.0, 16.0, 16.0], 1.7, &["M3.5 8.5l3 3 6-7"]);
const DOWN: Svg = Svg::stroked([0.0, 0.0, 16.0, 16.0], 1.5, &["M4.5 6.5L8 10l3.5-3.5"]);
const CROSS: Svg = Svg::stroked([0.0, 0.0, 16.0, 16.0], 1.5, &["M4.5 4.5l7 7M11.5 4.5l-7 7"]);

fn middle(r: Rect, w: i32, h: i32) -> Rect {
    Rect { x: r.x + (r.w - w) / 2, y: r.y + (r.h - h) / 2, w, h }
}

impl ChoiceNode {
    pub fn is_on(&self) -> bool {
        self.on.get()
    }

    pub(crate) fn follow(&self, read: impl Fn() -> bool + 'static) {
        *self.read.borrow_mut() = Box::new(read);
        self.on.set(self.read_now());
    }

    pub(crate) fn act_with(&self, wrap: impl FnOnce(Box<dyn Fn()>) -> Box<dyn Fn()>) {
        let act = self.act.replace(Box::new(|| {}));
        *self.act.borrow_mut() = wrap(act);
    }

    fn read_now(&self) -> bool {
        tracked(&self.listener, || (self.read.borrow())())
    }

    pub(crate) fn role(&self) -> Role {
        match self.kind {
            ChoiceKind::Check => Role::CheckBox,
            ChoiceKind::Switch => Role::Switch,
            ChoiceKind::Tab => Role::Tab,
            ChoiceKind::Item => Role::MenuItem,
            ChoiceKind::Opener | ChoiceKind::Close => Role::Button,
        }
    }

    fn measure(&self, text: &str, size: i32) -> (i32, i32) {
        crate::win::measure_text_face(text, size, self.weight.get(), false, false, self.face.get())
    }

    /// Writes `text` from `x`, halfway down `r` and cut to it.
    fn write(&self, text: &str, size: i32, x: i32, r: Rect, color: u32) {
        let y = r.y + (r.h - self.measure(text, size).1) / 2;
        crate::win::draw_text_in(text, x, y, size, self.weight.get(), false, false, self.face.get(), 0.0, color, Some(r));
    }
}

impl Leaf for ChoiceNode {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn natural_width(&self, box_: &BoxStyle) -> i32 {
        let label = self.measure(&self.label, self.size.get()).0;
        let hint = self.hint.borrow();
        box_.pad_h() + match self.kind {
            ChoiceKind::Check => BLOCK + 10 + label,
            ChoiceKind::Switch => label + 24 + TRACK,
            ChoiceKind::Item if !hint.is_empty() => label + 28 + self.measure(&hint, HINT_FONT).0,
            ChoiceKind::Item | ChoiceKind::Tab => label,
            ChoiceKind::Opener => label + 8 + ICON,
            ChoiceKind::Close => ICON,
        }
    }

    fn layout_height(&self, box_: &BoxStyle, _width: i32, offered_h: Option<i32>) -> i32 {
        let natural = box_.pad_v() + match self.kind {
            ChoiceKind::Check | ChoiceKind::Switch => BLOCK.max(self.measure(&self.label, self.size.get()).1),
            ChoiceKind::Close => ICON,
            _ => self.measure(&self.label, self.size.get()).1,
        };
        box_.h.get().or(offered_h).unwrap_or(natural).max(0)
    }

    fn fills_width(&self) -> bool {
        matches!(self.kind, ChoiceKind::Check | ChoiceKind::Switch | ChoiceKind::Item)
    }

    fn fingerprint(&self, hash: &mut dyn std::hash::Hasher) -> bool {
        hash_with(
            |h| (self.kind, &self.label, &*self.hint.borrow(), self.on.get(), self.size.get(), self.weight.get(), self.face.get()).hash(h),
            hash,
        );
        true
    }

    fn paint(&self, box_: &BoxStyle, fg: u32) {
        let (r, whole, radius) = (box_.content_rect(), box_.rect.get(), box_.radius.get());
        let turn = look::turn(box_, self.on.get());
        let own = look::within(box_);
        let size = self.size.get();
        let inner = (radius - 3).max(0);
        match self.kind {
            ChoiceKind::Check => {
                let side = BLOCK.min(r.h).max(0);
                let block = Rect { x: r.x, y: r.y + (r.h - side) / 2, w: side, h: side };
                let ground = mix(own.value, own.off, turn);
                fill_rounded(block, ground, inner);
                if turn > 0.0 {
                    CHECK.draw(middle(block, ICON, ICON), mix(own.mark, ground, turn));
                }
                let text = Rect { x: block.x + side + 10, w: whole.x + whole.w - block.x - side - 10, ..r };
                self.write(&self.label, size, text.x, text, fg);
            }
            ChoiceKind::Switch => {
                let h = BLOCK.min(r.h).max(0);
                let track = Rect { x: r.x + r.w - TRACK, y: r.y + (r.h - h) / 2, w: TRACK, h };
                fill_rounded(track, mix(own.value, own.off, turn), inner);
                let w = if look::pressed(box_) { KNOB_HELD } else { KNOB };
                let way = (TRACK - 2 * INSET - w) as f32 * turn;
                let knob = Rect { x: track.x + INSET + way.round() as i32, y: track.y + INSET, w, h: (h - 2 * INSET).max(0) };
                fill_rounded(knob, mix(own.accent, own.knob, turn), (inner - 2).max(0));
                self.write(&self.label, size, r.x, Rect { w: r.w - TRACK, ..r }, fg);
            }
            ChoiceKind::Tab => {
                // The strip it lies on is of the same grays as a bar, which are no ground for a value.
                let strip = box_.link.parent().and_then(|strip| strip.box_style().map(|s| look::on(s.parent_bg.get())));
                let own = strip.unwrap_or(own);
                if turn > 0.0 {
                    fill_rounded(whole, mix(own.value, box_.parent_bg.get(), turn), radius);
                }
                let at = middle(r, self.measure(&self.label, size).0, r.h);
                self.write(&self.label, size, at.x, whole, mix(own.mark, fg, turn));
            }
            ChoiceKind::Item => {
                let under = box_.parent_bg.get();
                if turn > 0.0 {
                    fill_rounded(whole, mix(look::over(under), under, turn), radius);
                }
                self.write(&self.label, size, r.x, r, fg);
                let hint = self.hint.borrow();
                if !hint.is_empty() {
                    self.write(&hint, HINT_FONT, r.x + r.w - self.measure(&hint, HINT_FONT).0, r, own.soft);
                }
            }
            ChoiceKind::Opener => {
                if turn > 0.0 && box_.look.get() == Look::Bar {
                    fill_rounded(whole, mix(own.press, own.fill, turn), radius);
                }
                let label = self.measure(&self.label, size).0;
                let at = middle(r, label + 8 + ICON, ICON);
                self.write(&self.label, size, at.x, r, fg);
                DOWN.draw(Rect { x: at.x + label + 8, y: at.y, w: ICON, h: ICON }, fg);
            }
            ChoiceKind::Close => CROSS.draw(middle(whole, ICON, ICON), own.soft),
        }
    }

    fn hover_cursor(&self, _box_: &BoxStyle, _x: i32, _y: i32) -> Option<Cursor> {
        Some(Cursor::Pointer)
    }

    fn pointer_down(&self, box_: &BoxStyle, _x: i32, _y: i32, _shift: bool) -> PointerResult {
        crate::popup::set_event_rect(box_.rect.get());
        self.press();
        if let Some(f) = box_.on_click.borrow().as_ref() {
            f();
        }
        PointerResult::Handled
    }

    fn press(&self) -> bool {
        (self.act.borrow())();
        true
    }

    fn set_font_size(&self, size: i32) -> bool {
        self.size.set(size);
        true
    }
    fn set_font_weight(&self, weight: i32) -> bool {
        self.weight.set(weight);
        true
    }
    fn set_font_face(&self, face: Face) -> bool {
        self.face.set(face);
        true
    }
}

pub(crate) fn choice(kind: ChoiceKind, label: &str, read: impl Fn() -> bool + 'static, act: impl Fn() + 'static) -> Element {
    let style = match kind {
        ChoiceKind::Check => look::sized(Look::Row, look::RADIUS, [INSET, 14, INSET]),
        ChoiceKind::Switch => look::sized(Look::Row, look::RADIUS, [14, INSET, INSET]),
        ChoiceKind::Tab => look::sized(Look::Bare, 6, [14, 14, 4]),
        ChoiceKind::Item => look::sized(Look::Bare, 6, [12, 12, 7]),
        ChoiceKind::Opener => look::sized(Look::Bar, look::RADIUS, [14, 10, 8]),
        ChoiceKind::Close => look::sized(Look::Bare, 6, [6, 6, 6]),
    };
    let (el, node) = leaf_cyclic(|weak: &Weak<LeafNode<ChoiceNode>>| {
        let weak = weak.clone();
        let listener = crate::engine::listener(move || {
            let Some(node) = weak.upgrade() else { return };
            let on = node.state.read_now();
            if node.state.on.replace(on) != on {
                look::turned(&Element::Leaf(node), on);
            }
        });
        (style, ChoiceNode {
            kind,
            label: label.to_string(),
            hint: RefCell::default(),
            size: Cell::new(BASE_FONT),
            weight: Cell::new(400),
            face: Cell::new(Face::Ui),
            on: Cell::new(false),
            read: RefCell::new(Box::new(|| false)),
            act: RefCell::new(Box::new(act)),
            listener,
        })
    });
    node.state.follow(read);
    el
}

/// A checkbox: a press turns `on` over, and it shows what `on` holds however that changed.
pub fn checkbox(label: &str, on: Signal<bool>) -> Element {
    choice(ChoiceKind::Check, label, move || on.get(), move || on.set(!on.get_untracked()))
}

/// A switch, for what takes effect at once: a [`checkbox`] that slides.
pub fn switch(label: &str, on: Signal<bool>) -> Element {
    choice(ChoiceKind::Switch, label, move || on.get(), move || on.set(!on.get_untracked()))
}

/// A row of tabs over the page of the one chosen, whose place `at` holds. Every page is built
/// now and keeps what is in it while another one shows. Given a `.focusable(key)`, the arrow
/// keys go from tab to tab.
pub fn tabs<'a>(at: Signal<usize>, pages: impl IntoIterator<Item = (&'a str, Element)>) -> Element {
    let (names, pages): (Vec<&str>, Vec<Element>) = pages.into_iter().unzip();
    let last = names.len().saturating_sub(1);
    let names = names.into_iter().enumerate().map(|(i, name)| {
        choice(ChoiceKind::Tab, name, move || at.get() == i, move || at.set(i))
    });
    let strip = row(names).gap(2).padding(4).radius(look::RADIUS).role(Role::TabList);
    strip.with_box(|s| s.look.set(Look::Still));
    let pages = pages.into_iter().enumerate().map(|(i, page)| page.visible(move || at.get() == i));
    let all = column(std::iter::once(row([strip.clone()])).chain(pages)).gap(8);
    let of = all.downgrade();
    let has = move |focus: Option<&str>| {
        let all = of.upgrade();
        focus.is_some() && all.is_some_and(|all| all.with_box(|s| s.focusable.borrow().as_deref() == focus))
    };
    let (ring, ringed) = (focus_ring(), has.clone());
    strip.property(move || ring.with(|key| ringed(key.as_deref())), keys::BORDER_WIDTH, false, |el, on, _| {
        el.with_box(|s| s.cold_mut().set(|c| &c.ring, on.then_some((look::RING, look::AUTO))));
    });
    all.on_key(move |vk, ctrl, shift| {
        if ctrl || shift || !has(focus_key().as_deref()) {
            return false;
        }
        let now = at.get_untracked();
        at.set(match vk {
            key::LEFT => now.saturating_sub(1),
            key::RIGHT => (now + 1).min(last),
            key::HOME => 0,
            key::END => last,
            _ => return false,
        });
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::element::{button, focus, label, note_modality};
    use crate::engine::{self, click_at, layout_tree, resolved_style_with_focus};
    use crate::{column, signal};

    fn is_on(el: &Element) -> bool {
        el.with_leaf::<ChoiceNode, _>(|_, node| node.is_on()).unwrap()
    }

    #[test]
    fn a_press_turns_the_signal_and_the_signal_turns_the_control() {
        let on = signal(false);
        let told = signal(0);
        let (check, slide) = (checkbox("Hidden files", on), switch("Hidden files", on).on_click(move || told.set(told.get_untracked() + 1)));
        let root = column([check.clone(), slide.clone()]).width(300);
        layout_tree(&root, 300, 200);
        assert_eq!((check.rect().h, slide.rect().h, check.rect().w), (36, 36, 300));
        assert!(click_at(&root, 100, 10) && on.get() && is_on(&check) && is_on(&slide));
        assert_eq!(told.get(), 0);
        assert!(click_at(&root, 100, 50) && !on.get() && !is_on(&check));
        assert_eq!(told.get(), 1, "the app's own on_click comes on top");
        on.set(true);
        assert!(is_on(&check) && is_on(&slide));
        assert!(check.press() && !on.get(), "Enter, Space and a screen reader do the same");
    }

    #[test]
    fn a_value_slides_over_and_a_change_on_the_way_turns_back() {
        let on = signal(false);
        let el = switch("a", on);
        let at = || el.with_box(|s| look::turn(s, is_on(&el)));
        assert_eq!(at(), 0.0);
        on.set(true);
        let first = at();
        assert!(first > 0.0 && first < 0.5 && look::fading());
        look::tick(std::time::Duration::from_millis(30));
        let far = at();
        on.set(false);
        assert_eq!(at(), far, "it goes on from where it is");
        look::tick(std::time::Duration::from_millis(16));
        assert!(at() < far);
        look::tick(std::time::Duration::from_millis(200));
        assert_eq!((at(), look::fading()), (0.0, false));
        assert!(is_on(&checkbox("b", signal(true))));
        assert!(!look::fading(), "nothing moves at first");
    }

    #[test]
    fn one_page_shows_and_the_others_keep_what_they_hold() {
        let at = signal(0);
        let (first, second) = (label("one").height(50), label("two").height(70));
        let all = tabs(at, [("General", first.clone()), ("Network", second.clone())]);
        let root = column([all.clone()]);
        let place = || {
            engine::update_for_test(&root);
            layout_tree(&root, 400, 300);
            all.rect().h
        };
        assert_eq!(place() - 50, first.rect().y);
        let gap = first.rect().y;
        at.set(1);
        assert_eq!((place(), second.rect().y), (gap + 70, gap));
        at.set(7);
        assert_eq!(place(), gap - 8, "none, for a place that is not there");
    }

    #[test]
    fn arrows_go_from_tab_to_tab_while_they_have_the_focus() {
        let state = std::rc::Rc::new(crate::window::State::default());
        crate::window::enter(&state, || {
            let at = signal(0);
            let all = tabs(at, [("a", button("x", || {}).focusable("tabs-inside")), ("b", label("")), ("c", label(""))]).focusable("tabs");
            let root = column([all]);
            crate::win::set_root(root.clone());
            engine::frame_for_test(&root, 300, 200);
            let to = |vk| (engine::key(vk, false, false), at.get());
            focus("tabs-inside");
            assert_eq!(to(key::RIGHT), (false, 0));
            focus("tabs");
            let went = [key::RIGHT, key::RIGHT, key::RIGHT, key::LEFT, key::HOME, key::END, key::UP].map(to);
            assert_eq!(went, [(true, 1), (true, 2), (true, 2), (true, 1), (true, 0), (true, 2), (false, 2)]);
        });
    }

    #[test]
    fn what_the_keyboard_came_to_has_a_ring() {
        let state = std::rc::Rc::new(crate::window::State::default());
        crate::window::enter(&state, || {
            let ring = |el: &Element| el.with_box(|s| resolved_style_with_focus(el, s, false).ring);
            let all = [checkbox("a", signal(false)), switch("a", signal(false)), button("a", || {})].map(|el| el.focusable("ringed"));
            focus("ringed");
            for (keyboard, rings) in [(false, false), (true, true)] {
                note_modality(keyboard);
                for el in &all { assert_eq!(ring(el).is_some(), rings); }
            }
            assert_eq!(ring(&button("a", || {}).focusable("ringed").border(1, 5)), Some((1, 5)));
            assert_eq!(ring(&button("a", || {}).focusable("other")), None);
        });
    }
}
