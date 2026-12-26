//! The look of what the app has not styled: flat bars, with no border and no shadow. Its colors
//! are the ones that read on what the element lies on, so text stays readable when the app
//! changes a background alone. A window without a background is as light or dark as the system.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use crate::element::{ButtonNode, ChoiceNode, Element, WeakElement};
use crate::engine::{self, mix};
use crate::leaf::{Leaf, LeafNode};
use crate::signal::{tracked, Listener};
use crate::style::BoxStyle;
use crate::win::ColorScheme;
use crate::window::Scoped;

/// What paints a box whose app gave it no background.
#[derive(Clone, Copy, Default, PartialEq)]
pub enum Look {
    #[default]
    None,
    /// A button, an input or a slider: answers the pointer and the focus.
    Bar,
    /// A checkbox or a switch: a bar where the value answers a press, and the box does not.
    Row,
    /// The strip a row of tabs lies on.
    Still,
    /// The button of a dialog that does what the dialog is for.
    Main,
    /// Shows its box under the pointer only.
    Bare,
    /// The list of a menu.
    Menu,
    /// The panel of a dialog.
    Panel,
    /// A thin line between things.
    Line,
    /// A tooltip: the colors around it, turned over.
    Tip,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Palette {
    pub window: u32,
    pub fill: u32,
    pub hover: u32,
    pub press: u32,
    /// The part of a bar that is its value, and selected text.
    pub value: u32,
    /// What is drawn on `value`.
    pub mark: u32,
    /// Where `value` goes while there is none: a checkbox or a switch that is off.
    pub off: u32,
    pub knob: u32,
    /// Apart from the window, a white card and a bar: a menu lies over them with no outline.
    pub menu: u32,
    pub panel: u32,
    pub accent: u32,
    pub accent_hover: u32,
    pub accent_press: u32,
    pub ink: u32,
    pub soft: u32,
    pub faint: u32,
}

pub const LIGHT: Palette = Palette {
    window: 0xF3F4F6,
    fill: 0xE4E6EA,
    hover: 0xDADDE3,
    press: 0xCFD3DA,
    value: 0xB9D1F5,
    mark: 0x0B2142,
    off: 0xD0D4DA,
    knob: 0xFFFFFF,
    menu: 0xD5D9E0,
    panel: 0xFFFFFF,
    accent: 0x1F5FBF,
    accent_hover: 0x1A51A5,
    accent_press: 0x15448B,
    ink: 0x15181D,
    soft: 0x545B66,
    faint: 0x848B96,
};

pub const DARK: Palette = Palette {
    window: 0x17181B,
    fill: 0x2B2E35,
    hover: 0x363A42,
    press: 0x24272D,
    value: 0x2F5488,
    mark: 0xFFFFFF,
    off: 0x1B1D21,
    knob: 0x8B929D,
    menu: 0x3A3F48,
    panel: 0x222429,
    accent: 0x8AB8F7,
    accent_hover: 0xA2C7F9,
    accent_press: 0x74A6EA,
    ink: 0xF0F2F5,
    soft: 0xA7AEB9,
    faint: 0x747B87,
};

/// A color nobody gave: whoever paints with it takes the one of the look.
pub const AUTO: u32 = 1 << 24;

pub(crate) const RADIUS: i32 = 9;
pub(crate) const HEIGHT: i32 = 36;
pub(crate) const RING: i32 = 2;
/// The opacity of what is disabled.
pub(crate) const DISABLED: f32 = 0.45;

const FADE_IN: Duration = Duration::from_millis(60);
const FADE_OUT: Duration = Duration::from_millis(140);
const TURN: Duration = Duration::from_millis(120);

#[derive(Clone, Copy, PartialEq)]
enum What {
    /// From 0, as at rest, to 1, as hovered.
    Hover,
    /// From 0, as off, to 1, as on.
    Turn,
    /// The opacity of what opens.
    Appear,
}

struct Fade {
    of: WeakElement,
    what: What,
    at: f32,
}

#[derive(Default)]
pub(crate) struct WindowState {
    fading: RefCell<Vec<Fade>>,
    pressed: RefCell<Option<Weak<LeafNode<dyn Leaf>>>>,
    system: RefCell<Option<Listener>>,
}

const FADING: Scoped<RefCell<Vec<Fade>>> = Scoped::new(|window| &window.look.fading);
const PRESSED: Scoped<RefCell<Option<Weak<LeafNode<dyn Leaf>>>>> = Scoped::new(|window| &window.look.pressed);
const SYSTEM: Scoped<RefCell<Option<Listener>>> = Scoped::new(|window| &window.look.system);

fn brightness(color: u32) -> u32 {
    (((color >> 16) & 0xFF) * 3 + ((color >> 8) & 0xFF) * 6 + (color & 0xFF)) / 10
}

pub fn is_dark(color: u32) -> bool {
    brightness(color) < 128
}

/// The palette that reads on `ground`. On one a little off the window's, as a card is, the grays
/// move along with it, or a bar would vanish on a card of its own gray.
pub fn on(ground: u32) -> Palette {
    let own = if is_dark(ground) { DARK } else { LIGHT };
    if (0x50..0xB0).contains(&brightness(ground)) {
        return own;
    }
    let along = |color: u32| {
        [16, 8, 0].into_iter().fold(0, |out, at| {
            let part = |c: u32| ((c >> at) & 0xFF) as i32;
            let off = part(ground) - part(own.window);
            let off = if is_dark(ground) { off.max(0) } else { off.min(0) };
            out | (((part(color) + off).clamp(0, 255) as u32) << at)
        })
    };
    Palette {
        fill: along(own.fill),
        hover: along(own.hover),
        press: along(own.press),
        value: along(own.value),
        off: along(own.off),
        menu: along(own.menu),
        panel: along(own.panel),
        faint: along(own.faint),
        ..own
    }
}

/// The box under the pointer of what shows none at rest.
pub fn over(ground: u32) -> u32 {
    mix(on(ground).ink, ground, 0.1)
}

/// A line drawn on `ground`.
pub fn line(ground: u32) -> u32 {
    mix(on(ground).ink, ground, 0.14)
}

/// The palette for what is drawn inside `s`.
pub fn within(s: &BoxStyle) -> Palette {
    let under = s.parent_bg.get();
    on(s.bg.get().map_or(under, |bg| mix(bg, under, s.bg_alpha.get())))
}

/// The background of a window whose app gives none.
pub(crate) fn window() -> u32 {
    match crate::win::scheme().get_untracked() {
        ColorScheme::Light => LIGHT.window,
        ColorScheme::Dark => DARK.window,
    }
}

/// Draws this window again whenever the system goes from light to dark or back.
pub(crate) fn follow_system() {
    if SYSTEM.with(|system| system.borrow().is_some()) {
        return;
    }
    let listener = engine::listener(|| {
        crate::win::follow_titlebar();
        engine::start_over();
    });
    tracked(&listener, || crate::win::scheme().get());
    SYSTEM.set(Some(listener));
}

pub(crate) fn or(color: u32, own: u32) -> u32 {
    if color == AUTO { own } else { color }
}

pub(crate) fn bar(pad_x: i32, pad_y: i32) -> BoxStyle {
    sized(Look::Bar, RADIUS, [pad_x, pad_x, pad_y])
}

pub(crate) fn sized(look: Look, radius: i32, [left, right, pad_y]: [i32; 3]) -> BoxStyle {
    BoxStyle {
        look: Cell::new(look),
        radius: Cell::new(radius),
        pad_x: Cell::new(left),
        pad_y: Cell::new(pad_y),
        pad_right: Cell::new(right),
        pad_bottom: Cell::new(pad_y),
        ..BoxStyle::default()
    }
}

pub(crate) fn background(s: &BoxStyle, hovered: bool, focused: bool) -> Option<u32> {
    let under = s.parent_bg.get();
    let colors = on(under);
    match s.look.get() {
        Look::None => None,
        Look::Bar if focused || pressed(s) => Some(colors.press),
        Look::Bar | Look::Row => Some(mix(colors.hover, colors.fill, lift(s, hovered))),
        Look::Still => Some(colors.fill),
        Look::Tip => Some(colors.ink),
        Look::Main if pressed(s) => Some(colors.accent_press),
        Look::Main => Some(mix(colors.accent_hover, colors.accent, lift(s, hovered))),
        Look::Bare => Some(lift(s, hovered)).filter(|lift| *lift > 0.0).map(|lift| mix(over(under), under, lift)),
        // They lie on the top layer, over a window that may be dimmed.
        Look::Menu => Some(on(engine::host_root_bg()).menu),
        Look::Panel => Some(on(engine::host_root_bg()).panel),
        Look::Line => Some(line(under)),
    }
}

/// The outline of a control that the app gave none and the keyboard has come to.
pub(crate) fn outline(s: &BoxStyle) -> Option<(i32, u32)> {
    match s.look.get() {
        Look::Bar | Look::Row | Look::Main | Look::Bare if s.has_cold() => {
            let ringed = s.focusable.borrow().as_deref().is_some_and(crate::element::ringed);
            ringed.then(|| (RING, on(s.parent_bg.get()).accent))
        }
        _ => None,
    }
}

fn is_of(el: &WeakElement, s: &BoxStyle) -> bool {
    el.upgrade().is_some_and(|el| el.box_style().is_some_and(|own| std::ptr::eq(own, s)))
}

pub(crate) fn pressed(s: &BoxStyle) -> bool {
    PRESSED.with(|leaf| leaf.borrow().as_ref().and_then(Weak::upgrade).is_some_and(|leaf| std::ptr::eq(&leaf.box_, s)))
}

fn fade_of(s: &BoxStyle, what: What) -> Option<f32> {
    FADING.with(|fading| fading.borrow().iter().find(|fade| fade.what == what && is_of(&fade.of, s)).map(|fade| fade.at))
}

fn lift(s: &BoxStyle, hovered: bool) -> f32 {
    fade_of(s, What::Hover).unwrap_or(if hovered { 1.0 } else { 0.0 })
}

/// How far a control that is `on`, or off, is on its way there: 0 off, 1 on.
pub(crate) fn turn(s: &BoxStyle, on: bool) -> f32 {
    fade_of(s, What::Turn).unwrap_or(if on { 1.0 } else { 0.0 })
}

fn redraw(el: &Element) {
    engine::invalidate_region_of(el, el.rect());
}

fn faded(lift: f32, hovered: bool, step: Duration) -> f32 {
    if hovered {
        (lift + step.div_duration_f32(FADE_IN)).min(1.0)
    } else {
        (lift - step.div_duration_f32(FADE_OUT)).max(0.0)
    }
}

/// The pointer came onto `el` or left it (`moved`), or `el` went from under it, which does not
/// fade. The first step is taken here, for the paint that follows.
pub(crate) fn hover_changed(el: &Element, moved: bool) {
    let Element::Leaf(leaf) = el else { return };
    let s = &leaf.box_;
    if !answers(s) {
        return;
    }
    if !moved {
        FADING.with(|fading| fading.borrow_mut().retain(|fade| fade.what != What::Hover || !is_of(&fade.of, s)));
        return;
    }
    if fade_of(s, What::Hover).is_some() {
        return;
    }
    let hovered = engine::is_hovered(el);
    let at = faded(if hovered { 0.0 } else { 1.0 }, hovered, crate::motion::step());
    FADING.with(|fading| fading.borrow_mut().push(Fade { of: el.downgrade(), what: What::Hover, at }));
    crate::win::request_frame();
}

/// Whether it looks different under the pointer.
pub(crate) fn answers(s: &BoxStyle) -> bool {
    !s.disabled.get() && matches!(s.look.get(), Look::Bar | Look::Row | Look::Main | Look::Bare)
}

fn turned_by(at: f32, on: bool, step: Duration) -> f32 {
    let step = step.div_duration_f32(TURN);
    (if on { at + step } else { at - step }).clamp(0.0, 1.0)
}

/// `el` went on or off just now.
pub(crate) fn turned(el: &Element, on: bool) {
    let Some(s) = el.box_style() else { return };
    if fade_of(s, What::Turn).is_none() {
        let at = turned_by(if on { 0.0 } else { 1.0 }, on, crate::motion::step());
        FADING.with(|fading| fading.borrow_mut().push(Fade { of: el.downgrade(), what: What::Turn, at }));
    }
    redraw(el);
    crate::win::request_frame();
}

/// `el` opens: it comes in from clear.
pub(crate) fn appear(el: &Element) {
    let Some(s) = el.box_style() else { return };
    let at = turned_by(0.0, true, crate::motion::step());
    s.opacity.set(at);
    FADING.with(|fading| {
        let mut fading = fading.borrow_mut();
        fading.retain(|fade| fade.what != What::Appear || !is_of(&fade.of, s));
        fading.push(Fade { of: el.downgrade(), what: What::Appear, at });
    });
    crate::win::request_frame();
}

pub(crate) fn fading() -> bool {
    FADING.with(|fading| !fading.borrow().is_empty())
}

pub(crate) fn tick(step: Duration) {
    let mut fading = FADING.take();
    fading.retain_mut(|fade| {
        let Some(el) = fade.of.upgrade() else { return false };
        let on = match fade.what {
            What::Hover => engine::is_hovered(&el),
            What::Turn => el.with_leaf::<ChoiceNode, _>(|_, node| node.is_on()).unwrap_or(false),
            What::Appear => true,
        };
        fade.at = match fade.what {
            What::Hover => faded(fade.at, on, step),
            What::Turn | What::Appear => turned_by(fade.at, on, step),
        };
        if fade.what == What::Appear {
            el.with_box(|s| s.opacity.set(fade.at));
        }
        redraw(&el);
        fade.at != if on { 1.0 } else { 0.0 }
    });
    FADING.with(|held| held.borrow_mut().append(&mut fading));
}

pub(crate) fn press(leaf: &Rc<LeafNode<dyn Leaf>>) {
    release();
    let state = leaf.state.as_any();
    if answers(&leaf.box_) && (state.is::<ButtonNode>() || state.is::<ChoiceNode>()) {
        PRESSED.set(Some(Rc::downgrade(leaf)));
        redraw(&Element::Leaf(leaf.clone()));
    }
}

pub(crate) fn release() {
    if let Some(leaf) = PRESSED.take().and_then(|leaf| leaf.upgrade()) {
        redraw(&Element::Leaf(leaf));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::element::{blur, button, column, focus, input, label, slider};
    use crate::engine::{hover_for_test, resolved_style_with_focus};

    fn background(el: &Element) -> Option<u32> {
        el.with_box(|s| resolved_style_with_focus(el, s, engine::is_hovered(el)).bg)
    }

    #[test]
    fn what_is_not_styled_follows_what_it_lies_on() {
        for (el, name) in [(button("a", || {}), "button"), (input("look-follows", "", ""), "input"), (slider(0, 9, 3, |_| {}), "slider")] {
            el.with_box(|s| s.parent_bg.set(0xFFFFFF));
            assert_eq!(background(&el), Some(LIGHT.fill), "{name}");
            el.with_box(|s| s.parent_bg.set(0x101010));
            assert_eq!(background(&el), Some(DARK.fill), "{name}");
            el.with_box(|s| assert!(s.shadows.borrow().is_empty() && s.ring.get().is_none(), "{name}"));
        }
    }

    #[test]
    fn a_background_of_the_app_takes_the_place_of_the_look() {
        let el = button("a", || {}).background(0x123456);
        let Element::Leaf(leaf) = &el else { unreachable!() };
        press(leaf);
        assert_eq!(background(&el), Some(0x123456));
        assert_eq!(background(&button("a", || {}).background_opt(|| None)), None);
        let shape = button("a", || {}).radius(0).padding(3);
        shape.with_box(|s| assert_eq!((s.radius.get(), s.pad_x.get(), s.look.get() == Look::Bar), (0, 3, true)));
    }

    #[test]
    fn text_reads_on_a_background_given_alone() {
        let (dark, light) = (button("a", || {}).background(0x1F5FBF), button("a", || {}).background(0x8AB8F7));
        dark.with_box(|s| assert_eq!(within(s).ink, DARK.ink));
        light.with_box(|s| assert_eq!(within(s).ink, LIGHT.ink));
        light.background_alpha(0.0).with_box(|s| assert_eq!(within(s).ink, DARK.ink, "it lies on black"));
    }

    #[test]
    fn a_bar_stands_out_on_every_gray() {
        assert_eq!((on(LIGHT.window), on(DARK.window)), (LIGHT, DARK));
        assert_eq!((on(0xFFFFFF), on(0)), (LIGHT, DARK));
        assert_eq!(on(0x313244).fill, 0x45485E);
        for gray in 0..=255 {
            let own = on(gray * 0x010101);
            for color in [own.fill, own.hover] {
                let apart = brightness(color).abs_diff(gray);
                assert!(apart >= 13, "{gray:02X} {color:06X} {apart}");
            }
            assert!(brightness(own.ink).abs_diff(brightness(own.hover)) >= 110, "{gray:02X}");
        }
    }

    #[test]
    fn a_focused_input_has_a_ring_unless_the_app_drew_its_own() {
        let ring = |el: &Element| el.with_box(|s| resolved_style_with_focus(el, s, false).ring);
        let make = || input("look-ring", "", "");
        assert_eq!(ring(&make()), None);
        focus("look-ring");
        assert_eq!(ring(&make()), Some((RING, DARK.accent)));
        assert_eq!(background(&make()), Some(DARK.press));
        assert_eq!(ring(&make().background(0xFFFFFF)), Some((RING, DARK.accent)));
        assert_eq!(ring(&make().focus_border(7)), Some((1, 7)));
        assert_eq!(ring(&make().border(1, 9)), Some((1, 9)));
        assert_eq!(ring(&make().background_alpha(0.0)), None);
        blur();
    }

    #[test]
    fn what_the_app_colors_or_disables_does_not_answer_the_pointer() {
        let still = [button("a", || {}).background(1), input("look-still", "", "").disabled(true), slider(0, 9, 3, |_| {}).slider_colors(1, 2, 3)];
        let root = column(still.clone());
        engine::layout_tree(&root, 200, 200);
        for el in &still {
            let before = background(el);
            hover_for_test(&root, el.rect().x + 2, el.rect().y + 2);
            assert!(!fading() && background(el) == before);
        }
        let again = input("look-again", "", "").disabled(true).disabled(false);
        again.with_box(|s| assert!(s.look.get() == Look::Bar));
    }

    #[test]
    fn a_slider_is_a_bar_until_it_gets_a_thumb() {
        let (bar, thumb) = (slider(0, 100, 0, |_| {}), slider(0, 100, 0, |_| {}).slider_thumb(16, 0));
        engine::layout_tree(&column([bar.clone(), thumb.clone()]).width(208), 208, 200);
        assert_eq!((bar.rect().h, thumb.rect().h, background(&thumb)), (HEIGHT, 20, None));
        for (x, value) in [(0, 0), (4, 0), (104, 50), (204, 100), (207, 100)] {
            engine::click_at(&bar, x, 4);
            assert_eq!(bar.with_leaf::<crate::element::SliderNode, _>(|_, n| n.value.get()), Some(value), "{x}");
        }
        engine::release(0, 0);
    }

    #[test]
    fn color_scheme_is_heard_by_its_readers_and_the_window() {
        let state = Rc::new(crate::window::State::default());
        crate::window::enter(&state, || {
            let el = crate::text(|| format!("{:?}", crate::color_scheme()));
            let shown = || el.with_leaf::<crate::element::TextNode, _>(|_, n| n.version.get()).unwrap();
            follow_system();
            let before = shown();
            crate::win::scheme().set(ColorScheme::Light);
            assert_eq!((window(), shown()), (LIGHT.window, before + 1));
            crate::win::scheme().set(ColorScheme::Dark);
            assert_eq!(window(), DARK.window);
        });
    }

    #[test]
    fn a_hover_fades_in_and_out_and_a_press_ends() {
        let el = button("a", || {});
        let root = column([el.clone(), label("b")]);
        engine::layout_tree(&root, 200, 200);
        let r = el.rect();
        let lifted = || el.with_box(|s| lift(s, engine::is_hovered(&el)));
        let Element::Leaf(leaf) = &el else { unreachable!() };
        hover_for_test(&root, r.x + 2, r.y + 2);
        assert!(lifted() > 0.0 && lifted() < 1.0 && fading(), "{}", lifted());
        (0..8).for_each(|_| tick(Duration::from_millis(16)));
        assert_eq!((lifted(), fading()), (1.0, false));
        press(leaf);
        assert_eq!(background(&el), Some(DARK.press));
        release();
        assert_eq!(background(&el), Some(DARK.hover));
        hover_for_test(&root, r.x + 2, r.y + r.h + 4);
        assert!(lifted() < 1.0 && fading());
        (0..16).for_each(|_| tick(Duration::from_millis(16)));
        assert_eq!((lifted(), fading()), (0.0, false));
    }

    #[test]
    fn a_window_is_as_the_system_until_the_app_says() {
        let plain = column([label("a")]);
        assert_eq!(engine::root_bg(&plain), DARK.window);
        assert_eq!(engine::root_bg(&plain.background(0xFFFFFF)), 0xFFFFFF);
    }
}
