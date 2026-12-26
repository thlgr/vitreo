use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use crate::leaf::Leaf;
use crate::look::Look;
use crate::signal::{tracked, Listener, Signal};
use crate::style::{keys, BackgroundAttachment, BoxStyle, Property, RadialGradient, RectCell, Shadow, Shadows};
use crate::styled::InputStyle;
use crate::{Face, Rect};

use super::controls::{ButtonNode, SliderNode, ICON_PAD};
use super::focus::focus_signal;
use super::input::{Inline, InputNode};
use super::text::{set_line_height, TextNode};
use super::{
    path_to, Align, AuxButton, ContainerNode, Cursor, Element, Ellipsis, Justify, Link,
    ReactiveNode, ScrollTo, ScrollX, ShowNode, Style, TextAlign, TextWrap, WeakElement,
    WhiteSpace, Abs,
};

impl Element {
    pub fn with_leaf<T: Leaf + 'static, R>(&self, f: impl FnOnce(&BoxStyle, &T) -> R) -> Option<R> {
        self.with_target(|el| match el {
            Element::Leaf(node) => node.state.as_any().downcast_ref::<T>().map(|s| f(&node.box_, s)),
            _ => None,
        })
    }

    pub(crate) fn with_container<R>(&self, f: impl FnOnce(&Rc<ContainerNode>) -> R) -> Option<R> {
        self.with_target(|el| match el {
            Element::Container(c) => Some(f(c)),
            _ => None,
        })
    }

    pub(crate) fn target(&self) -> Element {
        self.with_target(Clone::clone)
    }


    /// Scrolling away preserves the current reading position instead.
    pub fn stick_to_bottom(self, distance: i32) -> Element {
        self.container_node("stick_to_bottom")
            .cold_mut()
            .set(|c| &c.follow_bottom, Some(distance.max(0)));
        self
    }

    pub fn set_rect(&self, r: Rect) {
        match self {
            Element::Container(n) => n.rect.set(r),
            Element::Leaf(n) => n.rect.set(r),
            Element::Show(n) => n.inner.set_rect(r),
            Element::Reactive(n) => {
                n.rect.set(r);
                n.inner.borrow().set_rect(r);
            }
        }
    }

    pub fn abs(&self) -> Option<Abs> {
        self.with_box(|s| s.abs.get())
    }

    pub fn rect(&self) -> Rect {
        match self {
            Element::Container(n) => n.rect.get(),
            Element::Leaf(n) => n.rect.get(),
            Element::Show(n) => n.inner.rect(),
            Element::Reactive(n) => n.rect.get(),
        }
    }

    pub fn hidden(&self) -> bool {
        match self {
            Element::Show(n) => !n.value.get() || n.inner.hidden(),
            Element::Reactive(n) => n.inner.borrow().hidden(),
            _ => self.with_box(|s| !s.shown.get()),
        }
    }

    pub fn visible(self, f: impl FnMut() -> bool + 'static) -> Element {
        fn one(this: Element, f: Box<dyn FnMut() -> bool>) -> Element {
            let node = Rc::new_cyclic(|weak: &Weak<ShowNode>| {
                let weak = weak.clone();
                ShowNode {
                    link: Link::default(),
                    inner: this,
                    run: RefCell::new(f),
                    value: Cell::new(false),
                    version: Cell::new(0),
                    rendered: Cell::new(0),
                    listener: crate::engine::listener(move || {
                        if let Some(n) = weak.upgrade() {
                            crate::engine::invalidate_link(&n.link);
                            n.version.set(n.version.get() + 1);
                        }
                    }),
                }
            });
            let v = tracked(&node.listener, || (node.run.borrow_mut())());
            node.value.set(v);
            Element::Show(node)
        }
        one(self, Box::new(f))
    }

    pub fn reactive(mut f: impl FnMut() -> Element + 'static) -> Element {
        fn one(f: Box<dyn FnMut() -> Element>) -> Element {
            let version = Rc::new(Cell::new(0));
            let mut run: Box<dyn FnMut() -> Element> = Box::new(crate::signal::with_locals(f));
            Element::Reactive(Rc::new_cyclic(|weak: &Weak<ReactiveNode>| {
                let weak = weak.clone();
                let version_listener = version.clone();
                let listener: Listener = crate::engine::listener(move || {
                    match weak.upgrade() {
                        Some(n) => crate::engine::invalidate_link(&n.link),
                        None => crate::engine::invalidate(),
                    }
                    version_listener.set(version_listener.get() + 1);
                });
                let inner = tracked(&listener, || run());
                ReactiveNode {
                    link: Link::default(),
                    inner: RefCell::new(inner),
                    run: RefCell::new(run),
                    version: version.clone(),
                    rendered: Cell::new(version.get()),
                    listener,
                    rect: RectCell::new(Rect {
                        x: 0,
                        y: 0,
                        w: 0,
                        h: 0,
                    }),
                    keeps: Cell::new(false),
                    row: Cell::new(false),
                    paint_rev: Cell::new(0),
                    guard: Cell::new(false),
                }
            }))
        }
        one(Box::new(move || super::lifted(f())))
    }

    fn box_prop<T: Copy + PartialEq + 'static>(
        self, value: impl Into<Property<T>>, key: u128, layout: bool, set: impl Fn(&BoxStyle, T) + 'static,
    ) -> Element {
        self.property(value, key, layout, move |el, v, _| el.with_box(|s| set(s, v)))
    }

    fn cold_prop<T: Copy + PartialEq + 'static>(
        self, value: impl Into<Property<T>>, key: u128, layout: bool, set: impl Fn(crate::style::ColdMut<'_>, T) + 'static,
    ) -> Element {
        self.property(value, key, layout, move |el, v, _| el.with_box(|s| set(s.cold_mut(), v)))
    }

    pub fn color(self, value: impl Into<Property<u32>>) -> Element {
        fn one(this: Element, value: Property<u32>) -> Element {
            this.box_prop(value, keys::COLOR, false, |s, v| s.fg.set(Some(v)))
        }
        one(self, value.into())
    }

    pub fn background(self, value: impl Into<Property<u32>>) -> Element {
        fn one(this: Element, value: Property<u32>) -> Element {
            this.box_prop(value, keys::BACKGROUND, false, |s, v| {
                s.look.set(Look::None);
                s.bg.set(Some(v));
            })
        }
        one(self, value.into())
    }

    /// A background only while `value` gives one; nothing is painted at `None`.
    pub fn background_opt(self, value: impl FnMut() -> Option<u32> + 'static) -> Element {
        fn one(this: Element, value: Box<dyn FnMut() -> Option<u32>>) -> Element {
            this.box_prop(Property::Dynamic(value), keys::BACKGROUND, false, |s, v| {
                s.look.set(Look::None);
                s.bg.set(v);
            })
        }
        one(self, Box::new(value))
    }

    pub fn background_alpha(self, value: impl Into<Property<f32>>) -> Element {
        fn one(this: Element, value: Property<f32>) -> Element {
            this.box_prop(value, keys::BACKGROUND_ALPHA, false, |s, v| s.bg_alpha.set(v.clamp(0.0, 1.0)))
        }
        one(self, value.into())
    }

    pub fn opacity(self, value: impl Into<Property<f32>>) -> Element {
        fn one(this: Element, value: Property<f32>) -> Element {
            this.box_prop(value, keys::OPACITY, false, |s, v| s.opacity.set(v.clamp(0.0, 1.0)))
        }
        one(self, value.into())
    }

    /// Paint-only translate/scale (CSS `translate`/`scale`) for enter and exit transitions.
    /// While transformed, the subtree is drawn once into an offscreen layer and composited.
    pub fn transform(self, value: impl Into<Property<crate::style::Transform>>) -> Element {
        fn one(this: Element, value: Property<crate::style::Transform>) -> Element {
            this.cold_prop(value, keys::TRANSFORM, false, |c, v| c.set(|c| &c.transform, v))
        }
        one(self, value.into())
    }

    pub fn background_image(self, value: impl Into<Property<RadialGradient>>) -> Element {
        fn one(this: Element, value: Property<RadialGradient>) -> Element {
            this.cold_prop(value, keys::BACKGROUND_IMAGE, false, |c, v| {
                assert!(v.start.is_finite() && v.end.is_finite() && v.end >= v.start,
                    "radial gradient stops must be finite and ordered");
                c.set(|c| &c.background_image, Some(v));
            })
        }
        one(self, value.into())
    }

    /// A CSS `linear-gradient` over the background color (see [`LinearGradient`]). It shares
    /// its binding with `background_image`: give an element one or the other.
    pub fn background_linear(self, value: impl Into<Property<crate::style::LinearGradient>>) -> Element {
        fn one(this: Element, value: Property<crate::style::LinearGradient>) -> Element {
            this.cold_prop(value, keys::BACKGROUND_IMAGE, false, |c, v| {
                *c.borrow_mut(|c| &c.background_linear) = Some(Box::new(v));
            })
        }
        one(self, value.into())
    }

    pub fn background_attachment(self, value: impl Into<Property<BackgroundAttachment>>) -> Element {
        fn one(this: Element, value: Property<BackgroundAttachment>) -> Element {
            this.cold_prop(value, keys::BACKGROUND_ATTACHMENT, false, |c, v| {
                if v == BackgroundAttachment::Fixed { crate::engine::enable_fixed_backgrounds(); }
                c.set(|c| &c.background_attachment, v);
            })
        }
        one(self, value.into())
    }

    pub fn backdrop_blur(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.property(value, keys::BACKDROP_BLUR, false, |el, value, _| {
                if value > 0 { crate::engine::enable_backdrops(el, value); }
                el.with_box(|s| s.cold_mut().set(|c| &c.backdrop_blur, value.max(0)));
            })
        }
        one(self, value.into())
    }

    /// A fixed drop shadow: `box_shadow` with one layer.
    pub fn shadow(self, color: u32, alpha: f32, blur: i32, x: i32, y: i32) -> Element {
        self.box_shadow(Shadow::new(color, alpha, blur, x, y))
    }

    /// CSS `box-shadow` (first layer on top). Cut out of the box interior so shadows do not
    /// show through translucent backgrounds.
    pub fn box_shadow(self, value: impl Into<Property<Shadows>>) -> Element {
        fn one(this: Element, value: Property<Shadows>) -> Element {
            this.property(value, keys::SHADOW, false, |el, v, _| {
                el.with_box(|s| {
                    let mut held = s.cold_mut().borrow_mut(|c| &c.shadows);
                    held.clear();
                    held.extend(v.iter());
                });
                crate::engine::shadows_changed(el, &v);
            })
        }
        one(self, value.into())
    }

    pub fn radius(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.box_prop(value, keys::RADIUS, false, |s, v| s.radius.set(v.max(0)))
        }
        one(self, value.into())
    }

    pub fn width(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.box_prop(value, keys::WIDTH, true, |s, v| s.w.set(Some(v.max(0))))
        }
        one(self, value.into())
    }

    pub fn w(self, value: impl Into<Property<i32>>) -> Element { self.width(value) }

    pub fn height(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.box_prop(value, keys::HEIGHT, true, |s, v| s.h.set(Some(v.max(0))))
        }
        one(self, value.into())
    }

    pub fn h(self, value: impl Into<Property<i32>>) -> Element { self.height(value) }

    pub fn size(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.property(value, keys::WIDTH | keys::HEIGHT, true, |el, value, mask| {
                el.with_box(|s| {
                    if mask & keys::WIDTH != 0 { s.w.set(Some(value.max(0))); }
                    if mask & keys::HEIGHT != 0 { s.h.set(Some(value.max(0))); }
                });
            })
        }
        one(self, value.into())
    }

    pub fn max_width(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.cold_prop(value, keys::MAX_WIDTH, true, |c, v| c.set(|c| &c.max_w, Some(v.max(0))))
        }
        one(self, value.into())
    }

    pub fn max_height(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.cold_prop(value, keys::MAX_HEIGHT, true, |c, v| c.set(|c| &c.max_h, Some(v.max(0))))
        }
        one(self, value.into())
    }

    pub fn min_width(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.cold_prop(value, keys::MIN_WIDTH, true, |c, v| c.set(|c| &c.min_w, Some(v.max(0))))
        }
        one(self, value.into())
    }

    pub fn min_height(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.cold_prop(value, keys::MIN_HEIGHT, true, |c, v| c.set(|c| &c.min_h, Some(v.max(0))))
        }
        one(self, value.into())
    }

    pub fn padding_x(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.padding_sides(value, keys::PADDING_X)
        }
        one(self, value.into())
    }
    pub fn padding_y(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.padding_sides(value, keys::PADDING_Y)
        }
        one(self, value.into())
    }
    pub fn padding_left(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.padding_sides(value, keys::PADDING_LEFT)
        }
        one(self, value.into())
    }
    pub fn padding_right(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.padding_sides(value, keys::PADDING_RIGHT)
        }
        one(self, value.into())
    }
    pub fn padding_top(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.padding_sides(value, keys::PADDING_TOP)
        }
        one(self, value.into())
    }
    pub fn padding_bottom(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.padding_sides(value, keys::PADDING_BOTTOM)
        }
        one(self, value.into())
    }

    fn padding_sides(self, value: impl Into<Property<i32>>, sides: u128) -> Element {
        fn one(this: Element, value: Property<i32>, sides: u128) -> Element {
            this.property(value, sides, true, |el, value, mask| {
                el.with_box(|s| {
                    let value = value.max(0) + s.border_in.get();
                    for (key, cell) in [
                        (keys::PADDING_LEFT, &s.pad_x),
                        (keys::PADDING_RIGHT, &s.pad_right),
                        (keys::PADDING_TOP, &s.pad_y),
                        (keys::PADDING_BOTTOM, &s.pad_bottom),
                    ] {
                        if mask & key != 0 {
                            cell.set(value);
                        }
                    }
                });
            })
        }
        one(self, value.into(), sides)
    }

    pub fn margin_top(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.box_prop(value, keys::MARGIN_TOP, true, |s, v| s.margin_top.set(v))
        }
        one(self, value.into())
    }

    pub fn margin_right(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.box_prop(value, keys::MARGIN_RIGHT, true, |s, v| s.margin_right.set(v))
        }
        one(self, value.into())
    }

    pub fn margin_bottom(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.box_prop(value, keys::MARGIN_BOTTOM, true, |s, v| s.margin_bottom.set(v))
        }
        one(self, value.into())
    }

    pub fn margin_left(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.box_prop(value, keys::MARGIN_LEFT, true, |s, v| s.margin_left.set(v))
        }
        one(self, value.into())
    }

    pub fn flex(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.property(value, keys::FLEX, true, |el, value, _| {
                // Whether a child flexes is something its holder knows about its children.
                if el.with_box(|s| s.flex.replace(value.max(0))) != value.max(0) { crate::engine::restack(el); }
            })
        }
        one(self, value.into())
    }

    pub fn shown(self, value: impl Into<Property<bool>>) -> Element {
        fn one(this: Element, value: Property<bool>) -> Element {
            this.box_prop(value, keys::SHOWN, true, |s, v| s.shown.set(v))
        }
        one(self, value.into())
    }

    pub fn hover(self, f: impl Fn(&mut Style) + 'static) -> Element {
        fn one(this: Element, f: Box<dyn Fn(&mut Style)>) -> Element {
            this.with_box(|s| s.patch_hover(0, f));
            this
        }
        one(self, Box::new(f))
    }

    pub fn background_hover(self, value: impl Into<Property<u32>>) -> Element {
        fn one(this: Element, value: Property<u32>) -> Element {
            this.box_prop(value, keys::HOVER_BG, false, |s, v| s.patch_hover(keys::HOVER_BG, move |st| st.bg = Some(v)))
        }
        one(self, value.into())
    }

    pub fn background_hover_alpha(self, value: impl Into<Property<f32>>) -> Element {
        fn one(this: Element, value: Property<f32>) -> Element {
            this.box_prop(value, keys::HOVER_ALPHA, false, |s, v| {
                s.patch_hover(keys::HOVER_ALPHA, move |st| st.bg_alpha = v.clamp(0.0, 1.0))
            })
        }
        one(self, value.into())
    }

    pub fn padding(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.padding_sides(value, keys::PADDING_X | keys::PADDING_Y)
        }
        one(self, value.into())
    }

    fn abs_side(self, value: impl Into<Property<i32>>, key: u128, set: impl Fn(&mut Abs, i32) + 'static) -> Element {
        self.property(value, key, true, move |el, value, _| {
            el.with_box(|s| {
                if s.abs.get().is_none() { crate::engine::restack(el); }
                let mut pos = s.abs.get().unwrap_or_default();
                set(&mut pos, value);
                s.cold_mut().set(|c| &c.abs, Some(pos));
            });
        })
    }

    pub fn abs_left(self, value: impl Into<Property<i32>>) -> Element { self.abs_side(value, keys::ABS_LEFT, |p, v| p.left = Some(v)) }
    pub fn abs_right(self, value: impl Into<Property<i32>>) -> Element { self.abs_side(value, keys::ABS_RIGHT, |p, v| p.right = Some(v)) }
    pub fn abs_top(self, value: impl Into<Property<i32>>) -> Element { self.abs_side(value, keys::ABS_TOP, |p, v| p.top = Some(v)) }
    pub fn abs_bottom(self, value: impl Into<Property<i32>>) -> Element { self.abs_side(value, keys::ABS_BOTTOM, |p, v| p.bottom = Some(v)) }

    pub fn at(self, x: impl Into<Property<i32>>, y: impl Into<Property<i32>>) -> Element {
        self.abs_left(x).abs_top(y)
    }

    pub fn border_style(self, value: impl Into<Property<crate::style::BorderStyle>>) -> Element {
        fn one(this: Element, value: Property<crate::style::BorderStyle>) -> Element {
            this.cold_prop(value, keys::BORDER_STYLE, false, |c, v| c.set(|c| &c.border_style, v))
        }
        one(self, value.into())
    }

    fn border_prop(
        self,
        width: impl Into<Property<i32>>,
        color: impl Into<Property<u32>>,
        wk: u128,
        ck: u128,
        slot: fn(&crate::style::Cold) -> &crate::style::ColdCell<Option<(i32, u32)>>,
    ) -> Element {
        fn one(this: Element, width: Property<i32>, color: Property<u32>, wk: u128, ck: u128, slot: fn(&crate::style::Cold) -> &crate::style::ColdCell<Option<(i32, u32)>>) -> Element {
            this.cold_prop(width, wk, false, move |c, w| {
                let prev = slot(&c).get().map_or(0, |v| v.1);
                c.set(slot, Some((w.max(0), prev)));
            })
            .cold_prop(color, ck, false, move |c, color| {
                let prev = slot(&c).get().map_or(0, |v| v.0);
                c.set(slot, Some((prev, color)));
            })
        }
        one(self, width.into(), color.into(), wk, ck, slot)
    }

    pub fn border(self, w: impl Into<Property<i32>>, c: impl Into<Property<u32>>) -> Element {
        fn one(this: Element, w: Property<i32>, c: Property<u32>) -> Element {
            this.border_prop(w, c, keys::BORDER_WIDTH, keys::BORDER_COLOR, |c| &c.ring)
        }
        one(self, w.into(), c.into())
    }
    /// `border` whose width takes room inside the box, as a CSS border does: the padding starts
    /// after it, and a box without a height of its own grows by it. `border` only paints.
    pub fn border_box(self, w: impl Into<Property<i32>>, c: impl Into<Property<u32>>) -> Element {
        fn one(this: Element, w: Property<i32>, c: Property<u32>) -> Element {
            this.property(w, keys::BORDER_WIDTH, true, |el, w, _| {
                let w = w.max(0);
                el.with_box(|s| {
                    let cold = s.cold_mut();
                    let prev_color = cold.ring.get().map_or(0, |ring| ring.1);
                    cold.set(|c| &c.ring, Some((w, prev_color)));
                    let more = w - cold.replace(|c| &c.border_in, w);
                    for side in [&s.pad_x, &s.pad_y, &s.pad_right, &s.pad_bottom] {
                        side.set(side.get() + more);
                    }
                });
            })
            .cold_prop(c, keys::BORDER_COLOR, false, |cold, c| {
                let prev_w = cold.ring.get().map_or(0, |ring| ring.0);
                cold.set(|cold| &cold.ring, Some((prev_w, c)));
            })
        }
        one(self, w.into(), c.into())
    }
    pub fn border_top(self, w: impl Into<Property<i32>>, c: impl Into<Property<u32>>) -> Element {
        fn one(this: Element, w: Property<i32>, c: Property<u32>) -> Element {
            this.border_prop(w, c, keys::BORDER_TOP_WIDTH, keys::BORDER_TOP_COLOR, |c| &c.b_top)
        }
        one(self, w.into(), c.into())
    }
    pub fn border_right(self, w: impl Into<Property<i32>>, c: impl Into<Property<u32>>) -> Element {
        fn one(this: Element, w: Property<i32>, c: Property<u32>) -> Element {
            this.border_prop(w, c, keys::BORDER_RIGHT_WIDTH, keys::BORDER_RIGHT_COLOR, |c| &c.b_right)
        }
        one(self, w.into(), c.into())
    }
    pub fn border_bottom(self, w: impl Into<Property<i32>>, c: impl Into<Property<u32>>) -> Element {
        fn one(this: Element, w: Property<i32>, c: Property<u32>) -> Element {
            this.border_prop(w, c, keys::BORDER_BOTTOM_WIDTH, keys::BORDER_BOTTOM_COLOR, |c| &c.b_bottom)
        }
        one(self, w.into(), c.into())
    }
    pub fn border_left(self, w: impl Into<Property<i32>>, c: impl Into<Property<u32>>) -> Element {
        fn one(this: Element, w: Property<i32>, c: Property<u32>) -> Element {
            this.border_prop(w, c, keys::BORDER_LEFT_WIDTH, keys::BORDER_LEFT_COLOR, |c| &c.b_left)
        }
        one(self, w.into(), c.into())
    }

    pub(super) fn container_node(&self, property: &str) -> Rc<ContainerNode> {
        let Element::Container(c) = self.target() else {
            panic!("{property}() requires a row or column");
        };
        c
    }

    pub fn on_click(self, f: impl Fn() + 'static) -> Element {
        fn one(this: Element, f: Box<dyn Fn()>) -> Element {
            this.with_box(|s| *s.cold_mut().borrow_mut(|c| &c.on_click) = Some(f));
            this
        }
        one(self, Box::new(f))
    }

    /// Takes the element and all that is in it out of use (`<fieldset disabled>`): no press,
    /// hover, focus or key reaches them, and one that has the focus loses it. It is drawn faded,
    /// unless the app gives it an `opacity`.
    pub fn disabled(self, value: impl Into<Property<bool>>) -> Element {
        fn one(this: Element, value: Property<bool>) -> Element {
            this.property(value, keys::DISABLED, false, |el, v, _| el.disable(v))
        }
        one(self, value.into())
    }

    fn disable(&self, off: bool) {
        self.with_box(|s| {
            if s.disabled.get() == off {
                return;
            }
            s.cold_mut().set(|c| &c.disabled, off);
            let (from, to) = if off { (1.0, crate::look::DISABLED) } else { (crate::look::DISABLED, 1.0) };
            if s.opacity.get() == from {
                s.opacity.set(to);
            }
        });
        self.with_leaf::<InputNode, _>(|_, n| {
            n.disabled.set(off);
            n.invalidate();
        });
        crate::engine::disabled_changed(self, off);
    }

    /// Whether it or something it is in was `disabled`.
    pub(crate) fn is_disabled(&self) -> bool {
        self.box_style().is_some_and(|s| s.disabled.get()) || self.link().parent().is_some_and(|holder| holder.is_disabled())
    }

    /// Does what a press of the pointer does; false when that is nothing.
    pub(crate) fn press(&self) -> bool {
        if self.is_disabled() {
            return false;
        }
        let own = matches!(self, Element::Leaf(leaf) if leaf.state.press());
        let Some(s) = self.box_style().filter(|s| s.has_cold()) else { return own };
        let told = s.on_click.borrow();
        if told.is_some() {
            crate::popup::set_event_rect(s.rect.get());
        }
        told.as_ref().map(|f| f()).is_some() || own
    }

    pub fn on_context_menu(self, f: impl Fn(i32, i32) + 'static) -> Element {
        fn one(this: Element, f: Box<dyn Fn(i32, i32)>) -> Element {
            this.with_box(|s| *s.cold_mut().borrow_mut(|c| &c.on_context_menu) = Some(f));
            this
        }
        one(self, Box::new(f))
    }

    /// Makes the element focusable under `key` (DOM `tabindex="0"`): receives `on_key` first,
    /// triggers `on_click` on unhandled Enter/Space, and shows [`focus_ring`].
    pub fn focusable(self, key: &str) -> Element {
        let key: Rc<str> = Rc::from(key);
        crate::engine::name_focusable(&key);
        self.with_box(|s| *s.cold_mut().borrow_mut(|c| &c.focusable) = Some(key));
        self
    }

    /// Fires `f(true)` on focus and `f(false)` on blur (before `on_click` on pointer focus).
    /// Does not fire if the element is unmounted while focused.
    #[track_caller]
    pub fn on_focus_change(self, f: impl Fn(bool) + 'static) -> Element {
        let Some((key, _)) = crate::engine::focus_key_of(&self.target()) else {
            panic!("on_focus_change() requires an input or a .focusable() element (called at {})", std::panic::Location::caller());
        };
        let held = focus_signal();
        self.watch(move || held.with(|now| now.as_deref() == Some(&*key)), f)
    }

    /// Keys pressed while this element, or a focused element inside it, has the focus
    /// (DOM `keydown`, bubbling): `f(vk, ctrl, shift)` returns whether it took the key.
    pub fn on_key(self, f: impl Fn(u32, bool, bool) -> bool + 'static) -> Element {
        fn one(this: Element, f: Box<dyn Fn(u32, bool, bool) -> bool>) -> Element {
            crate::engine::note_focusable();
            this.with_box(|s| *s.cold_mut().borrow_mut(|c| &c.on_key) = Some(f));
            this
        }
        one(self, Box::new(f))
    }

    /// Window-wide key handler while mounted, returning whether the key was handled.
    /// Runs after focused-element `on_key` and before global/input handlers, topmost-painted first,
    /// skipping elements behind an active `modal`.
    pub fn on_window_key(self, f: impl Fn(u32) -> bool + 'static) -> Element {
        let key = crate::engine::add_window_key(&self, Box::new(f));
        self.keep(key)
    }

    /// Middle or thumb-button click handler (DOM `auxclick`), bubbling from innermost target
    /// until `f` returns true.
    pub fn on_aux_click(self, f: impl Fn(AuxButton) -> bool + 'static) -> Element {
        fn one(this: Element, f: Box<dyn Fn(AuxButton) -> bool>) -> Element {
            this.with_box(|s| *s.cold_mut().borrow_mut(|c| &c.on_aux_click) = Some(f));
            this
        }
        one(self, Box::new(f))
    }

    pub fn on_scroll(self, f: impl Fn(i32) + 'static) -> Element {
        *self.container_node("on_scroll").cold_mut().borrow_mut(|c| &c.on_scroll) = Some(Box::new(f));
        self
    }

    /// Runs with the width and height of this container once it is laid out, and again whenever
    /// they change. It runs after the layout, so it may change signals.
    pub fn on_size(self, f: impl Fn(i32, i32) + 'static) -> Element {
        fn one(this: Element, f: Box<dyn Fn(i32, i32)>) -> Element {
            let watch = crate::style::SizeWatch { tell: f, now: Cell::default(), told: Cell::new((-1, -1)), queued: Cell::default() };
            *this.container_node("on_size").cold_mut().borrow_mut(|c| &c.on_size) = Some(Rc::new(watch));
            this
        }
        one(self, Box::new(f))
    }

    /// A wheel over this container scrolls `scroller` instead, for what lies over a list without
    /// being in it.
    pub fn wheel_to(self, scroller: &Element) -> Element {
        *self.container_node("wheel_to").cold_mut().borrow_mut(|c| &c.wheel_to) = Some(scroller.target());
        self
    }

    /// What a sideways wheel does over this container: Shift with the wheel, or one that tilts.
    /// `f` gets the pixels to the right and says whether it used them; an outer one is asked next.
    pub fn on_wheel_x(self, f: impl Fn(i32) -> bool + 'static) -> Element {
        *self.container_node("on_wheel_x").cold_mut().borrow_mut(|c| &c.on_wheel_x) = Some(Box::new(f));
        self
    }

    /// Asked before the wheel scrolls anything: `f` gets the pixels down and says whether it used
    /// them. `vitreo::pointer()` is where the wheel turned.
    pub fn on_wheel(self, f: impl Fn(i32) -> bool + 'static) -> Element {
        *self.container_node("on_wheel").cold_mut().borrow_mut(|c| &c.on_wheel) = Some(Box::new(f));
        self
    }

    pub fn flex_wrap(self) -> Element {
        let c = self.container_node("flex_wrap");
        assert!(!c.vertical, "flex_wrap() requires a row");
        c.wrap.set(true);
        self
    }

    pub fn gap(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.container_node("gap");
            this.property(value, keys::GAP, true, |el, value, _| {
                el.container_node("gap").gap.set(value.max(0));
            })
        }
        one(self, value.into())
    }

    pub fn items_center(self) -> Element {
        self.container_node("items_center").align.set(Align::Center);
        self
    }

    pub fn items_end(self) -> Element {
        self.container_node("items_end").align.set(Align::End);
        self
    }

    pub fn justify_center(self) -> Element {
        self.container_node("justify_center")
            .justify
            .set(Justify::Center);
        self
    }

    pub fn justify_between(self) -> Element {
        self.container_node("justify_between")
            .justify
            .set(Justify::Between);
        self
    }

    /// Traps focus/Tab, blocks `on_window_key` and pointer events behind it, and scopes
    /// accessibility while `on` is true (restoring prior focus on close unless `.restore_focus(false)`).
    /// Tracks logical open state rather than visual fade-out.
    pub fn modal(self, on: impl Into<Property<bool>>) -> Element {
        fn one(this: Element, on: Property<bool>) -> Element {
            this.container_node("modal");
            this.property(on, keys::MODAL, false, |el, on, _| {
                el.with_container(|c| {
                    if c.modal.replace(on) != on { crate::engine::modal_changed(c); }
                });
            })
        }
        one(self, on.into())
    }

    /// Whether a `modal` gives the focus back to what had it before, unless something else took
    /// it by then: it does unless told `false`, by an app that puts the focus somewhere itself.
    pub fn restore_focus(self, on: bool) -> Element {
        self.container_node("restore_focus").keeps_focus.set(!on);
        self
    }

    pub fn stretch(self) -> Element {
        self.with_box(|s| s.stretch.set(true));
        self
    }

    pub fn hover_only(self) -> Element {
        self.with_box(|s| s.hover_only.set(true));
        self
    }

    pub fn pointer(self) -> Element {
        self.with_box(|s| s.pointer.set(true));
        self
    }

    fn font_prop<T: Copy + PartialEq + 'static>(
        self,
        value: impl Into<Property<T>>,
        key: u128,
        msg: &'static str,
        at: &'static std::panic::Location<'static>,
        set: fn(&dyn Leaf, T) -> bool,
    ) -> Element {
        self.property(value, key, true, move |el, value, _| {
            let ok = el.with_target(|t| matches!(t, Element::Leaf(leaf) if set(&leaf.state, value)));
            assert!(ok, "{msg} (called at {at})");
        })
    }

    #[track_caller]
    pub fn font_size(self, value: impl Into<Property<i32>>) -> Element {
        self.font_prop(value, keys::FONT_SIZE, "font_size() requires a text-bearing element", std::panic::Location::caller(), Leaf::set_font_size)
    }

    #[track_caller]
    pub fn font_weight(self, value: impl Into<Property<i32>>) -> Element {
        self.font_prop(value, keys::FONT_WEIGHT, "font_weight() requires a text-bearing element", std::panic::Location::caller(), Leaf::set_font_weight)
    }

    #[track_caller]
    pub fn font_face(self, value: impl Into<Property<Face>>) -> Element {
        self.font_prop(value, keys::FONT_FACE, "font_face() requires plain text, a button, or an input", std::panic::Location::caller(), Leaf::set_font_face)
    }

    #[track_caller]
    pub fn white_space(self, value: impl Into<Property<WhiteSpace>>) -> Element {
        #[track_caller]
        fn one(this: Element, value: Property<WhiteSpace>) -> Element {
            let at = std::panic::Location::caller();
            this.property(value, keys::WHITE_SPACE, true, move |el, value, _| {
                el.with_leaf::<TextNode, _>(|_, n| {
                    n.white_space.set(value);
                    n.restyled();
                })
                    .or_else(|| el.with_leaf::<crate::rich::RichNode, _>(|_, n| n.set_wrap(Some(value), None)))
                    .unwrap_or_else(|| panic!("white_space() requires text (called at {at})"));
            })
        }
        one(self, value.into())
    }

    #[track_caller]
    pub fn text_align(self, value: impl Into<Property<TextAlign>>) -> Element {
        #[track_caller]
        fn one(this: Element, value: Property<TextAlign>) -> Element {
            let at = std::panic::Location::caller();
            this.property(value, keys::FONT_ALIGN, false, move |el, value, _| {
                el.with_leaf::<TextNode, _>(|_, n| n.align.set(value))
                    .or_else(|| el.with_leaf::<InputNode, _>(|_, n| n.align.set(value)))
                    .unwrap_or_else(|| panic!("text_align() requires text or an input (called at {at})"));
            })
        }
        one(self, value.into())
    }

    /// CSS `line-height` in px: each line box is this tall with the glyphs centered in it the
    /// way browsers place them (half-leading, rounded down).
    #[track_caller]
    pub fn line_height(self, value: impl Into<Property<i32>>) -> Element {
        #[track_caller]
        fn one(this: Element, value: Property<i32>) -> Element {
            let at = std::panic::Location::caller();
            this.property(value, keys::LINE_HEIGHT, true, move |el, value, _| set_line_height(el, value as f32, at))
        }
        one(self, value.into())
    }

    /// Fractional CSS `line-height` in px; lines stack at exact pitch while box/glyph rows round
    /// to whole pixels (rich text rounds the value itself).
    #[track_caller]
    pub fn line_height_px(self, value: impl Into<Property<f32>>) -> Element {
        #[track_caller]
        fn one(this: Element, value: Property<f32>) -> Element {
            let at = std::panic::Location::caller();
            this.property(value, keys::LINE_HEIGHT, true, move |el, value, _| set_line_height(el, value, at))
        }
        one(self, value.into())
    }

    /// CSS `letter-spacing` in px (fractional allowed, may be negative), after every character.
    #[track_caller]
    pub fn letter_spacing(self, value: impl Into<Property<f32>>) -> Element {
        #[track_caller]
        fn one(this: Element, value: Property<f32>) -> Element {
            let at = std::panic::Location::caller();
            this.property(value, keys::LETTER_SPACING, true, move |el, value, _| {
                el.with_leaf::<TextNode, _>(|_, n| {
                    n.letter_spacing.set(if value.is_finite() { value } else { 0.0 });
                    n.restyled();
                })
                .unwrap_or_else(|| panic!("letter_spacing() requires text (called at {at})"));
            })
        }
        one(self, value.into())
    }

    #[track_caller]
    pub fn text_ellipsis(self, value: impl Into<Property<bool>>) -> Element {
        #[track_caller]
        fn one(this: Element, value: Property<bool>) -> Element {
            let at = std::panic::Location::caller();
            this.property(value, keys::TEXT_ELLIPSIS, true, move |el, value, _| {
                el.with_leaf::<TextNode, _>(|_, n| n.ellipsis.set(value))
                    .unwrap_or_else(|| panic!("text_ellipsis() requires text (called at {at})"));
            })
        }
        one(self, value.into())
    }

    /// CSS `text-wrap` of text that wraps.
    #[track_caller]
    pub fn text_wrap(self, value: TextWrap) -> Element {
        self.with_leaf::<TextNode, _>(|_, n| {
            n.wrap_style.set(value);
            n.restyled();
        })
        .expect("text_wrap() requires text");
        self
    }

    /// `text_ellipsis(true)` with the cut somewhere else than at the end of the line.
    #[track_caller]
    pub fn text_ellipsis_at(self, value: impl Into<Property<Ellipsis>>) -> Element {
        #[track_caller]
        fn one(this: Element, value: Property<Ellipsis>) -> Element {
            let at = std::panic::Location::caller();
            this.property(value, keys::TEXT_ELLIPSIS, true, move |el, value, _| {
                el.with_leaf::<TextNode, _>(|_, n| {
                    n.ellipsis.set(true);
                    n.ellipsis_at.set(value);
                })
                    .unwrap_or_else(|| panic!("text_ellipsis_at() requires text (called at {at})"));
            })
        }
        one(self, value.into())
    }

    /// Wraps the text and shows `lines` of it at the most, the last of them ending in an
    /// ellipsis when there is more (CSS `line-clamp`). 0 shows all of it.
    #[track_caller]
    pub fn line_clamp(self, lines: usize) -> Element {
        self.with_leaf::<TextNode, _>(|_, n| {
            n.white_space.set(WhiteSpace::Normal);
            n.clamp.set(lines.min(usize::from(u16::MAX)) as u16);
            n.restyled();
        })
            .expect("line_clamp() requires text");
        self
    }

    pub fn cursor(self, value: impl Into<Property<Cursor>>) -> Element {
        fn one(this: Element, value: Property<Cursor>) -> Element {
            this.cold_prop(value, keys::CURSOR, false, |c, v| c.set(|c| &c.cursor, v))
        }
        one(self, value.into())
    }

    pub fn pointer_events(self, value: impl Into<Property<bool>>) -> Element {
        fn one(this: Element, value: Property<bool>) -> Element {
            this.box_prop(value, keys::POINTER_EVENTS, false, |s, v| s.pointer_events.set(v))
        }
        one(self, value.into())
    }

    pub fn overflow_hidden(self) -> Element {
        self.container_node("overflow_hidden").overflow_hidden.set(true);
        self
    }

    /// Fades children near edges (`EdgeFade`) and clips like `overflow_hidden`; the container's
    /// own background, borders, and scrollbar stay unfaded.
    pub fn fade_edges(self, value: impl Into<Property<crate::style::EdgeFade>>) -> Element {
        fn one(this: Element, value: Property<crate::style::EdgeFade>) -> Element {
            this.container_node("fade_edges").overflow_hidden.set(true);
            this.cold_prop(value, keys::EDGE_FADE, false, |c, v| {
                let some = v.top > 0 || v.right > 0 || v.bottom > 0 || v.left > 0;
                *c.borrow_mut(|c| &c.edge_fade) = some.then(|| Box::new(v));
            })
        }
        one(self, value.into())
    }

    pub fn scrollbar_gutter(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.property(value, keys::SCROLLBAR_GUTTER, true, |el, value, _| {
                el.container_node("scrollbar_gutter").cold_mut().set(|c| &c.scrollbar_gutter, value.max(0));
            })
        }
        one(self, value.into())
    }

    /// Shows or hides the scrollbar of a scrollable container (e.g. only while hovered).
    pub fn scrollbar_visible(self, value: impl Into<Property<bool>>) -> Element {
        fn one(this: Element, value: Property<bool>) -> Element {
            this.property(value, keys::SCROLLBAR_SHOWN, true, |el, value, _| {
                el.container_node("scrollbar_visible").cold_mut().set(|c| &c.scrollbar_shown, value);
            })
        }
        one(self, value.into())
    }

    pub fn paint_layer(self) -> Element {
        self.container_node("paint_layer").paint_layer.set(true);
        self
    }

    pub fn z_index(self, value: impl Into<Property<i32>>) -> Element {
        fn one(this: Element, value: Property<i32>) -> Element {
            this.property(value, keys::Z_INDEX, false, |el, value, _| {
                if el.with_box(|s| s.z_index.replace(value)) != value { crate::engine::restack(el); }
            })
        }
        one(self, value.into())
    }

    pub fn on_click_outside(self, f: impl Fn() + 'static) -> Element {
        fn one(this: Element, f: Box<dyn Fn()>) -> Element {
            crate::engine::enable_outside_clicks();
            this.with_box(|s| *s.cold_mut().borrow_mut(|c| &c.on_click_outside) = Some(Rc::new(f)));
            this
        }
        one(self, Box::new(f))
    }

    pub fn on_pointer_down(self, f: impl Fn() + 'static) -> Element {
        fn one(this: Element, f: Box<dyn Fn()>) -> Element {
            this.with_box(|s| *s.cold_mut().borrow_mut(|c| &c.on_pointer_down) = Some(f));
            this
        }
        one(self, Box::new(f))
    }

    /// Overrides copied text for selections crossing this element inside a `.selectable()` scope.
    pub fn copy_as(self, f: impl Fn(crate::select::CopyPart) -> String + 'static) -> Element {
        fn one(this: Element, f: Box<dyn Fn(crate::select::CopyPart) -> String>) -> Element {
            this.with_box(|s| *s.cold_mut().borrow_mut(|c| &c.copy_as) = Some(Rc::new(f)));
            this
        }
        one(self, Box::new(f))
    }

    pub fn selectable(self) -> Element {
        self.with_box(|s| {
            if s.select.get().is_none() {
                s.cold_mut().set(|c| &c.select, Some(crate::select::DEFAULT_COLOR));
            }
        });
        self
    }

    /// Keeps this element's text out of an enclosing `.selectable()` scope.
    pub fn unselectable(self) -> Element {
        self.with_box(|s| s.cold_mut().set(|c| &c.no_select, true));
        self
    }

    /// Accepts files dragged from the OS. The deepest target under the pointer wins; drops
    /// nobody claims go to `win::on_file_drop` hooks.
    pub fn on_file_drop(self, f: impl Fn(Vec<std::path::PathBuf>) + 'static) -> Element {
        crate::dnd::edit(&self, |d| d.files = Some(Rc::new(f)));
        self
    }

    /// Runs with `true` while a droppable OS file or in-app item hovers this target.
    pub fn on_drag_over(self, f: impl Fn(bool) + 'static) -> Element {
        crate::dnd::edit(&self, |d| d.over = Some(Rc::new(f)));
        self
    }

    /// Starts an in-app drag carrying the returned payload once the pointer moves a few pixels.
    pub fn drag_source(self, f: impl Fn() -> Option<String> + 'static) -> Element {
        crate::dnd::edit(&self, |d| d.source = Some(Rc::new(f)));
        self
    }

    /// Receives payloads of in-app drags released over this element.
    pub fn on_item_drop(self, f: impl Fn(String) + 'static) -> Element {
        crate::dnd::edit(&self, |d| d.item = Some(Rc::new(f)));
        self
    }

    /// Runs with `true` when the pointer enters the element (or a child) and `false` when it leaves.
    pub fn on_hover(self, f: impl Fn(bool) + 'static) -> Element {
        fn one(this: Element, f: Box<dyn Fn(bool)>) -> Element {
            this.with_box(|s| *s.cold_mut().borrow_mut(|c| &c.on_hover) = Some(f));
            this
        }
        one(self, Box::new(f))
    }

    /// Pointer motion in px relative to this element's top-left corner.
    /// Does not fire when layout/scroll brings the element under a stationary pointer (use `on_hover`).
    pub fn on_pointer_move(self, f: impl Fn(i32, i32) + 'static) -> Element {
        fn one(this: Element, f: Box<dyn Fn(i32, i32)>) -> Element {
            this.with_box(|s| *s.cold_mut().borrow_mut(|c| &c.on_pointer_move) = Some(f));
            this
        }
        one(self, Box::new(f))
    }

    pub fn on_drag(self, f: impl FnMut(i32, i32) + 'static) -> Element {
        fn one(this: Element, f: Box<dyn FnMut(i32, i32)>) -> Element {
            this.with_box(|s| *s.cold_mut().borrow_mut(|c| &c.on_drag) = Some(f));
            this
        }
        one(self, Box::new(f))
    }

    /// Runs when the button that began an `on_drag` goes up, moved or not, and when the window loses
    /// the pointer (`dnd::was_released` tells the two apart).
    pub fn on_drag_end(self, f: impl Fn() + 'static) -> Element {
        fn one(this: Element, f: Box<dyn Fn()>) -> Element {
            this.with_box(|s| *s.cold_mut().borrow_mut(|c| &c.on_drag_end) = Some(f));
            this
        }
        one(self, Box::new(f))
    }

    #[track_caller]
    pub fn italic(self) -> Element {
        self.with_leaf::<TextNode, _>(|_, n| {
            n.italic.set(true);
            n.restyled();
        })
            .expect("italic() requires text");
        self
    }

    #[track_caller]
    pub fn strike(self) -> Element {
        self.with_leaf::<TextNode, _>(|_, n| {
            n.strike.set(true);
            n.restyled();
        })
            .expect("strike() requires text");
        self
    }

    /// A picture before the label of a `button`, in the color and the size of its text: a
    /// `"<svg ...>...</svg>"` or an [`Svg`](crate::Svg). A button with an empty label is the icon alone.
    #[track_caller]
    pub fn icon(self, picture: impl Into<crate::Svg>) -> Element {
        let at = std::panic::Location::caller();
        let icon = Box::new(crate::svg::Icon::new(picture.into()));
        self.with_leaf::<ButtonNode, _>(|s, n| {
            if n.label.is_empty() {
                s.pad_x.set(ICON_PAD);
                s.pad_right.set(ICON_PAD);
            }
            *n.icon.borrow_mut() = Some(icon);
        })
        .unwrap_or_else(|| panic!("icon() requires a button (called at {at})"));
        self
    }

    pub fn slider_thumb(self, size: i32, border: i32) -> Element {
        self.with_leaf::<SliderNode, _>(|s, n| {
            s.look.set(Look::None);
            s.radius.set(0);
            n.thumb_size.set(size.max(1));
            n.thumb_border.set(border.max(0).min(size.max(1) / 2));
        })
        .expect("slider_thumb() requires a slider");
        self
    }

    pub fn on_slide(self, f: impl Fn(i32) + 'static) -> Element {
        fn one(this: Element, f: Box<dyn Fn(i32)>) -> Element {
            this.with_leaf::<SliderNode, _>(|_, n| *n.on_slide.borrow_mut() = Some(f))
                .expect("on_slide() requires a slider");
            this
        }
        one(self, Box::new(f))
    }

    pub fn slider_colors(self, track: u32, fill: u32, knob: u32) -> Element {
        self.with_leaf::<SliderNode, _>(|s, n| {
            s.look.set(Look::None);
            n.track.set(track);
            n.fill.set(fill);
            n.knob.set(knob);
        })
        .expect("slider_colors() requires a slider");
        self
    }

    /// Turns an `svg` clockwise by `degrees` (CSS `rotate`) about its middle, in steps of 5°.
    #[track_caller]
    pub fn rotate(self, degrees: impl Into<Property<f32>>) -> Element {
        let at = std::panic::Location::caller();
        self.property(degrees.into(), keys::ROTATE, false, move |el, degrees, _| {
            el.with_leaf::<crate::svg::SvgNode, _>(|_, svg| svg.turn_to(degrees))
                .unwrap_or_else(|| panic!("rotate() requires an svg (called at {at})"));
        })
    }

    pub fn scrollable(self, s: Signal<i32>) -> Element {
        {
            let c = self.container_node("scrollable");
            c.cold_mut().set(|c| &c.scroll, Some(s));
            let weak = Rc::downgrade(&c);
            let listener: Listener = crate::engine::listener(move || {
                if let Some(c) = weak.upgrade() {
                    if c.layout_key
                        .get()
                        .map(|k| k.scroll != s.get_untracked())
                        .unwrap_or(true)
                    {
                        crate::engine::invalidate_link(&c.box_.link);
                    }
                }
            });
            tracked(&listener, || s.get());
            *c.cold_mut().borrow_mut(|c| &c.scroll_listener) = Some(listener);
        }
        self
    }

    /// Horizontally scrolls a column by `s.at`, laying out children at their `min_width`/natural
    /// width (at least column width) and reporting viewport/content widths back through `s`.
    pub fn scrollable_x(self, s: Signal<ScrollX>) -> Element {
        let c = self.container_node("scrollable_x");
        assert!(c.vertical, "scrollable_x() requires a column");
        c.overflow_hidden.set(true);
        c.cold_mut().set(|c| &c.scroll_x, Some(s));
        // The property's work is the layout it asks for, which reads `s`.
        self.cold_prop(move || s.with(|s| s.at), keys::SCROLL_X, true, |_, _| {})
    }

    pub(crate) fn downgrade(&self) -> WeakElement {
        match self {
            Element::Container(n) => WeakElement::Container(Rc::downgrade(n)),
            Element::Show(n) => WeakElement::Show(Rc::downgrade(n)),
            Element::Reactive(n) => WeakElement::Reactive(Rc::downgrade(n)),
            Element::Leaf(n) => WeakElement::Leaf(Rc::downgrade(n)),
        }
    }

    pub fn same(&self, other: &Element) -> bool {
        match (self, other) {
            (Element::Container(a), Element::Container(b)) => Rc::ptr_eq(a, b),
            (Element::Show(a), Element::Show(b)) => Rc::ptr_eq(a, b),
            (Element::Reactive(a), Element::Reactive(b)) => Rc::ptr_eq(a, b),
            (Element::Leaf(a), Element::Leaf(b)) => std::ptr::addr_eq(Rc::as_ptr(a), Rc::as_ptr(b)),
            _ => false,
        }
    }

    /// Scrolls the nearest scrollable ancestor (in the current window) until this element stands
    /// where `to` says in what it shows, `margin` pixels from its edge (DOM `scrollIntoView`,
    /// `scroll-margin`). Returns false when it is not mounted.
    pub fn scroll_into_view(&self, to: ScrollTo, margin: i32) -> bool {
        let Some(root) = crate::win::root() else { return false };
        self.scroll_into_view_within(&root, to, margin)
    }

    /// `scroll_into_view` once this is laid out, each time `on` becomes true and if it is when
    /// this is built: the marked row of a list, what a link points at.
    pub fn scroll_into_view_when(self, on: impl Fn() -> bool + 'static, to: ScrollTo, margin: i32) -> Element {
        let el = self.downgrade();
        let show = move || {
            let el = el.clone();
            crate::win::defer(move || {
                if let Some(el) = el.upgrade() { el.scroll_into_view(to, margin); }
            });
        };
        if crate::untracked(&on) { show(); }
        self.watch(on, move |on| if on { show() })
    }

    pub(crate) fn scroll_span_into_view(&self, top: i32, bottom: i32) {
        let Some(root) = crate::win::root() else { return };
        let mut path = Vec::new();
        if !path_to(&root, self, &mut path) {
            return;
        }
        let nearest = path.iter().rev().find_map(|el| match el {
            Element::Container(c) => c.scroll.get().map(|offset| (c, offset)),
            _ => None,
        });
        let Some((c, offset)) = nearest else { return };
        let (max, view) = (c.scroll_max.get().max(0), c.rect.get());
        let raw = offset.get_untracked();
        let at = if raw < 0 { max.saturating_add(raw).max(0) } else { raw.min(max) };
        let from = self.rect().y - view.y;
        let over = (from + bottom - view.h).max(0);
        let value = (at + if over > 0 { over } else { (from + top).min(0) }).clamp(0, max);
        if value != at {
            offset.set(value);
        }
    }

    pub(crate) fn scroll_into_view_within(&self, root: &Element, to: ScrollTo, margin: i32) -> bool {
        let mut path = Vec::new();
        if !path_to(root, self, &mut path) {
            return false;
        }
        for el in path.iter().rev() {
            let Element::Container(c) = el else { continue };
            let Some(offset) = c.scroll.get() else { continue };
            let (own, view) = (self.rect(), c.rect.get());
            let from = own.y - view.y;
            let margin = match to {
                ScrollTo::Start => margin,
                ScrollTo::Center => (view.h - own.h) / 2,
                ScrollTo::Nearest => {
                    // Anywhere between is all of it in view or, when it is taller, all of the view.
                    let (start, end) = (margin, view.h - own.h - margin);
                    let near = from.clamp(start.min(end), start.max(end));
                    if near == from { return true; }
                    near
                }
            };
            let delta = from - margin;
            let max = c.scroll_max.get().max(0);
            // Negative scroll offsets count from the bottom, matching layout.
            let raw = offset.get_untracked();
            let at = if raw < 0 { max.saturating_add(raw).max(0) } else { raw.min(max) };
            let value = (at + delta).clamp(0, max);
            offset.set(value);
            crate::engine::land(c, self, margin, value);
            return true;
        }
        false
    }

    /// Calls [`scroll_into_view`](Self::scroll_into_view) on the `index`-th child, including
    /// unmounted `each_lazy` rows. Returns false if out of bounds or unmounted.
    pub fn scroll_child_into_view(&self, index: usize, to: ScrollTo, margin: i32) -> bool {
        let child = self.with_container(|c| c.children.borrow().get(index).cloned()).flatten();
        child.is_some_and(|child| child.scroll_into_view(to, margin))
    }

    /// Where the `index`-th child of this row or column stands in the window.
    pub fn child_rect(&self, index: usize) -> Option<Rect> {
        self.with_container(|c| c.children.borrow().get(index).map(|child| child.rect())).flatten()
    }

    pub fn scroll_max(&self) -> i32 {
        self.container_node("scroll_max").scroll_max.get()
    }

    fn input_prop<T: Copy + PartialEq + 'static>(
        self, value: impl Into<Property<T>>, key: u128, layout: bool, msg: &'static str, set: fn(&InputNode, T),
    ) -> Element {
        self.property(value, key, layout, move |el, v, _| {
            el.with_leaf::<InputNode, _>(|_, n| set(n, v)).expect(msg);
        })
    }

    fn edit_input(self, msg: &'static str, f: impl FnOnce(&InputNode)) -> Element {
        self.with_leaf::<InputNode, _>(|_, n| f(n)).expect(msg);
        self
    }

    pub fn multiline(self, value: impl Into<Property<bool>>) -> Element {
        self.input_prop(value, keys::MULTILINE, true, "multiline() requires an input", |n, v| n.multiline.set(v))
    }

    /// Draws a dot for each character, as a password field does. What is typed cannot be copied
    /// or cut while it is masked.
    pub fn masked(self, value: impl Into<Property<bool>>) -> Element {
        fn one(this: Element, value: Property<bool>) -> Element {
            this.input_prop(value, keys::MASKED, true, "masked() requires an input", |n, v| {
                if n.masked.replace(v) != v {
                    n.invalidate();
                }
            })
        }
        one(self, value.into())
    }

    /// Makes Enter insert a newline and Ctrl+Enter submit in a multiline input (default: Enter
    /// submits, Shift+Enter inserts a newline).
    pub fn enter_newline(self, value: impl Into<Property<bool>>) -> Element {
        self.input_prop(value, keys::INPUT_ENTER_NEWLINE, false, "enter_newline() requires an input", |n, v| n.enter_newline.set(v))
    }

    pub fn max_len(self, value: impl Into<Property<usize>>) -> Element {
        self.input_prop(value, keys::MAX_LEN, false, "max_len() requires an input", |n, v| n.max_len.set(v))
    }

    /// Changes an input's placeholder. Call it from `.bind` when what the input is for changes.
    pub fn set_placeholder(&self, value: &str) {
        self.with_leaf::<InputNode, _>(|_, n| {
            if *n.placeholder.borrow() != value {
                *n.placeholder.borrow_mut() = value.to_string();
                n.version.set(n.version.get() + 1);
                n.invalidate();
            }
        })
        .expect("set_placeholder() requires an input");
    }

    /// Shows what `f` gives for a character in its place. Use characters text never has, such
    /// as the private use ones; the same character must keep its width.
    pub fn inline(self, f: impl Fn(char) -> Option<Inline> + 'static) -> Element {
        self.edit_input("inline() requires an input", |n| *n.inline.borrow_mut() = Some(Box::new(f)))
    }

    /// Shows ranges of the text the way `f` says, from the characters and the two ends of the
    /// selection (the caret twice when nothing is selected). Signals it reads run it again.
    pub fn styled(self, f: impl Fn(&[char], (usize, usize)) -> InputStyle + 'static) -> Element {
        self.edit_input("styled() requires an input", |n| *n.style_of.borrow_mut() = Some(Box::new(f)))
    }

    /// An input's placeholder, in place of the one it was made with.
    pub fn placeholder(self, value: impl Into<Property<String>>) -> Element {
        fn one(this: Element, value: Property<String>) -> Element {
            this.property(value, keys::PLACEHOLDER, false, |el, value, _| {
                el.with_leaf::<InputNode, _>(|_, n| *n.placeholder.borrow_mut() = value).expect("placeholder() requires an input");
            })
        }
        one(self, value.into())
    }

    pub fn placeholder_color(self, value: impl Into<Property<u32>>) -> Element {
        self.input_prop(value, keys::PLACEHOLDER_COLOR, false, "placeholder_color() requires an input", |n, v| n.placeholder_fg.set(v))
    }

    pub fn focus_border(self, value: impl Into<Property<u32>>) -> Element {
        self.input_prop(value, keys::FOCUS_BORDER, false, "focus_border() requires an input", |n, v| n.focus_ring.set(Some(v)))
    }

    /// Highlight color of an input's selection, or of a `.selectable()` scope.
    pub fn selection_color(self, value: impl Into<Property<u32>>) -> Element {
        fn one(this: Element, value: Property<u32>) -> Element {
            this.property(value, keys::SELECTION_COLOR, false, |el, value, _| {
                if el.with_leaf::<InputNode, _>(|_, n| n.sel_bg.set(value)).is_none() {
                    el.with_box(|s| s.cold_mut().set(|c| &c.select, Some(value)));
                }
            })
        }
        one(self, value.into())
    }

    pub fn auto_height(self, min: i32, max: i32) -> Element {
        self.edit_input("auto_height() requires an input", |n| { n.auto_min.set(min); n.auto_max.set(max); })
    }

    /// Puts a grip in a multiline input's bottom right corner that drags its height within its
    /// `auto_height` (CSS `resize: vertical`); once dragged it no longer follows the text.
    pub fn resizable(self) -> Element {
        self.edit_input("resizable() requires an input", |n| n.resizable.set(true))
    }

    pub fn on_change(self, f: impl Fn(String) + 'static) -> Element {
        self.edit_input("on_change() requires input", |n| *n.on_change.borrow_mut() = Some(Box::new(f)))
    }

    /// Words what is copied or cut from what is selected.
    pub fn on_copy(self, f: impl Fn(String) -> String + 'static) -> Element {
        self.edit_input("on_copy() requires input", |n| *n.on_copy.borrow_mut() = Some(Box::new(f)))
    }

    /// Asks `f` about each character typed before it goes in; true says `f` did what it means.
    pub fn on_type(self, f: impl Fn(char) -> bool + 'static) -> Element {
        self.edit_input("on_type() requires input", |n| *n.on_type.borrow_mut() = Some(Box::new(f)))
    }

    pub fn on_submit(self, f: impl Fn() + 'static) -> Element {
        self.edit_input("on_submit() requires input", |n| *n.on_submit.borrow_mut() = Some(Box::new(f)))
    }

    pub fn on_escape(self, f: impl Fn() + 'static) -> Element {
        self.edit_input("on_escape() requires input", |n| *n.on_escape.borrow_mut() = Some(Box::new(f)))
    }

    pub fn on_caret(self, f: impl Fn(usize) + 'static) -> Element {
        self.edit_input("on_caret() requires input", |n| *n.on_caret.borrow_mut() = Some(Box::new(f)))
    }
}
