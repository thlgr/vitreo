use std::cell::{Cell, RefCell};
use std::hash::Hash;
use std::rc::Rc;

use crate::leaf::{leaf, leaf_with_box, Leaf, PointerResult, UpdateCtx};
use crate::look;
use crate::style::BoxStyle;
use crate::svg::Icon;
use crate::{Face, Rect};

use super::text::hash_with;
use super::{Cursor, Element, BASE_FONT};

pub struct ButtonNode {
    pub label: String,
    pub size: Cell<i32>,
    pub weight: Cell<i32>,
    pub face: Cell<Face>,
    pub(crate) icon: RefCell<Option<Box<Icon>>>,
}

/// Between the icon of a button and its label.
const ICON_GAP: i32 = 8;
/// Beside an icon that is all of a button, which makes it a square.
pub(crate) const ICON_PAD: i32 = 9;


pub struct CanvasNode {
    pub draw: Box<dyn Fn(Rect)>,
    pub natural_w: i32,
    pub natural_h: i32,
    pub(crate) widget: Option<Rc<crate::widget::WidgetNode>>,
}


pub struct SliderNode {
    pub min: i32,
    pub max: i32,
    pub value: Cell<i32>,
    pub track: Cell<u32>,
    pub fill: Cell<u32>,
    pub knob: Cell<u32>,
    /// 0: the whole bar is the track and fills with the value.
    pub thumb_size: Cell<i32>,
    pub thumb_border: Cell<i32>,
    pub on_slide: RefCell<Option<Box<dyn Fn(i32)>>>,
    pub on_release: RefCell<Option<Box<dyn Fn(i32)>>>,
    pub version: Cell<u64>,
    pub rendered: Cell<u64>,
}

impl ButtonNode {
    fn measure(&self) -> (i32, i32) {
        crate::win::measure_text_face(&self.label, self.size.get(), self.weight.get(), false, false, self.face.get())
    }

    /// The side of the icon and how far after its start the label comes; zeros without one.
    fn icon_size(&self) -> (i32, i32) {
        if self.icon.borrow().is_none() {
            return (0, 0);
        }
        let side = self.size.get() * 6 / 5;
        (side, if self.label.is_empty() { side } else { side + ICON_GAP })
    }
}

impl Leaf for ButtonNode {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn natural_width(&self, box_: &BoxStyle) -> i32 {
        self.icon_size().1 + self.measure().0 + box_.pad_h() + box_.scrollbar_gutter.get()
    }

    fn layout_height(&self, box_: &BoxStyle, _width: i32, offered_h: Option<i32>) -> i32 {
        let natural = self.measure().1 + box_.pad_v();
        box_.h.get().or(offered_h).unwrap_or(natural).max(0)
    }

    fn fingerprint(&self, hash: &mut dyn std::hash::Hasher) -> bool {
        hash_with(
            |h| {
                (&self.label, self.size.get(), self.weight.get(), self.face.get()).hash(h);
                self.icon.borrow().as_ref().map(|icon| icon.identity).hash(h);
            },
            hash,
        );
        true
    }

    fn paint(&self, box_: &BoxStyle, fg: u32) {
        let r = box_.content_rect();
        let ((tw, th), (side, before)) = (self.measure(), self.icon_size());
        let x = r.x + (r.w - before - tw) / 2;
        if let Some(icon) = self.icon.borrow().as_ref() {
            icon.draw(Rect { x, y: r.y + (r.h - side) / 2, w: side, h: side }, fg, 0);
        }
        crate::win::draw_text_in(
            &self.label,
            x + before,
            r.y + (r.h - th) / 2,
            self.size.get(),
            self.weight.get(),
            false,
            false,
            self.face.get(),
            0.0,
            fg,
            Some(box_.rect.get()),
        );
    }

    fn pointer_down(&self, box_: &BoxStyle, _x: i32, _y: i32, _shift: bool) -> PointerResult {
        if let Some(f) = box_.on_click.borrow().as_ref() {
            f();
        }
        if box_.on_drag.borrow().is_some() {
            return PointerResult::Ignored;
        }
        PointerResult::Handled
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

impl Leaf for CanvasNode {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn natural_width(&self, box_: &BoxStyle) -> i32 {
        self.natural_w + box_.pad_h() + box_.scrollbar_gutter.get()
    }

    fn layout_height(&self, box_: &BoxStyle, _width: i32, offered_h: Option<i32>) -> i32 {
        let natural = self.natural_h + box_.pad_v();
        box_.h.get().or(offered_h).unwrap_or(natural).max(0)
    }

    fn scroll_copy_safe(&self) -> bool {
        self.widget.as_ref().is_some_and(|widget| widget.scroll_copy_safe())
    }

    fn fingerprint(&self, _hash: &mut dyn std::hash::Hasher) -> bool {
        false
    }

    fn paint(&self, box_: &BoxStyle, _fg: u32) {
        let r = box_.content_rect();
        crate::win::push_clip(r);
        (self.draw)(r);
        crate::win::pop_clip();
    }
}


const BAR_INSET: i32 = 4;

impl SliderNode {
    fn is_bar(&self) -> bool {
        self.thumb_size.get() == 0
    }

    fn filled(&self) -> f32 {
        let range = (self.max - self.min).max(1);
        ((self.value.get() - self.min) as f32 / range as f32).clamp(0.0, 1.0)
    }

    fn set_from_x(&self, box_: &BoxStyle, x: i32) {
        let r = box_.content_rect();
        let inset = if self.is_bar() { BAR_INSET } else { self.thumb_size.get() / 2 };
        let pct = ((x - r.x - inset) as f32 / (r.w - 2 * inset).max(1) as f32).clamp(0.0, 1.0);
        let range = self.max - self.min;
        self.set_value(box_, self.min + (pct * range as f32).round() as i32);
    }

    pub(crate) fn set_value(&self, box_: &BoxStyle, v: i32) {
        if v != self.value.get() {
            self.value.set(v);
            if let Some(f) = self.on_slide.borrow().as_ref() {
                f(v);
            }
            crate::engine::invalidate_link(&box_.link);
            self.version.set(self.version.get() + 1);
        }
    }
}

impl Leaf for SliderNode {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn natural_width(&self, box_: &BoxStyle) -> i32 {
        160 + box_.pad_h() + box_.scrollbar_gutter.get()
    }

    fn layout_height(&self, box_: &BoxStyle, _width: i32, offered_h: Option<i32>) -> i32 {
        let natural = if self.is_bar() { look::HEIGHT } else { 20 } + box_.pad_v();
        box_.h.get().or(offered_h).unwrap_or(natural).max(0)
    }

    fn fills_width(&self) -> bool {
        true
    }

    fn fingerprint(&self, hash: &mut dyn std::hash::Hasher) -> bool {
        hash_with(
            |h| {
                (
                    self.min,
                    self.max,
                    self.value.get(),
                    self.track.get(),
                    self.fill.get(),
                    self.knob.get(),
                    self.thumb_size.get(),
                    self.thumb_border.get(),
                )
                    .hash(h);
            },
            hash,
        );
        true
    }

    fn paint(&self, box_: &BoxStyle, _fg: u32) {
        let own = look::within(box_);
        if self.is_bar() {
            let track = self.track.get();
            if track != look::AUTO {
                crate::raster::fill_rounded(box_.rect.get(), track, box_.radius.get());
            }
            let r = box_.content_rect().inflate(-BAR_INSET);
            let value = Rect { w: (r.w as f32 * self.filled()).round() as i32, ..r };
            crate::raster::fill_rounded(value, look::or(self.fill.get(), own.value), (box_.radius.get() - 3).max(0));
            return;
        }
        let fill = look::or(self.fill.get(), own.accent);
        let r = box_.content_rect();
        let track = Rect {
            x: r.x,
            y: r.y + (r.h - 4) / 2,
            w: r.w,
            h: 4,
        };
        crate::raster::fill_rounded(track, look::or(self.track.get(), own.fill), 2);
        let pct = self.filled();
        let fw = (r.w as f32 * pct) as i32;
        crate::raster::fill_rounded(
            Rect {
                x: r.x,
                y: track.y,
                w: fw,
                h: 4,
            },
            fill,
            2,
        );
        let size = self.thumb_size.get();
        let center = r.x + size / 2 + ((r.w - size).max(0) as f32 * pct) as i32;
        let thumb = Rect {
            x: center - size / 2,
            y: r.y + (r.h - size) / 2,
            w: size,
            h: size,
        };
        crate::raster::fill_rounded(thumb, look::or(self.knob.get(), own.ink), size / 2);
        let border = self.thumb_border.get();
        if border > 0 {
            crate::raster::fill_rounded(
                thumb.inflate(-border),
                fill,
                (size - 2 * border).max(0) / 2,
            );
        }
    }

    fn update(&self, box_: &BoxStyle, _el: &Element, ctx: &mut UpdateCtx<'_>) -> bool {
        if self.version.get() != self.rendered.get() {
            self.rendered.set(self.version.get());
            ctx.damage(box_.rect.get());
        }
        false
    }

    fn hover_cursor(&self, _box_: &BoxStyle, _x: i32, _y: i32) -> Option<Cursor> {
        Some(Cursor::Pointer)
    }

    fn pointer_down(&self, box_: &BoxStyle, x: i32, _y: i32, _shift: bool) -> PointerResult {
        self.set_from_x(box_, x);
        if let Some(f) = box_.on_click.borrow().as_ref() {
            f();
        }
        PointerResult::Drag
    }

    fn pointer_drag(&self, box_: &BoxStyle, x: i32, _y: i32) {
        self.set_from_x(box_, x);
        crate::engine::update_frame();
    }

    fn pointer_up(&self, _box_: &BoxStyle) {
        if let Some(f) = self.on_release.borrow().as_ref() {
            f(self.value.get());
        }
    }
}


pub fn button(label: &str, on_click: impl Fn() + 'static) -> Element {
    leaf_with_box(
        {
            let style = look::bar(14, 8);
            *style.cold_mut().borrow_mut(|c| &c.on_click) = Some(Box::new(on_click));
            style
        },
        ButtonNode {
            label: label.to_string(),
            size: Cell::new(BASE_FONT),
            weight: Cell::new(400),
            face: Cell::new(Face::Ui),
            icon: RefCell::new(None),
        },
    )
}


pub fn slider(min: i32, max: i32, value: i32, on_release: impl Fn(i32) + 'static) -> Element {
    leaf_with_box(look::bar(0, 0), SliderNode {
        min,
        max,
        value: Cell::new(value.clamp(min, max)),
        track: Cell::new(look::AUTO),
        fill: Cell::new(look::AUTO),
        knob: Cell::new(look::AUTO),
        thumb_size: Cell::new(0),
        thumb_border: Cell::new(0),
        on_slide: RefCell::new(None),
        on_release: RefCell::new(Some(Box::new(on_release))),
        version: Cell::new(0),
        rendered: Cell::new(0),
    })
}


pub fn canvas(w: i32, h: i32, draw: impl Fn(Rect) + 'static) -> Element {
    fn one(w: i32, h: i32, draw: Box<dyn Fn(Rect)>) -> Element {
        leaf(CanvasNode {
            natural_w: w,
            natural_h: h,
            draw: draw,
            widget: None,
        })
    }
    one(w, h, Box::new(draw))
}
