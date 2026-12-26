use crate::element::CanvasNode;
use crate::{Element, Rect};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use crate::window::Scoped;

#[derive(Default)]
pub(crate) struct WindowState {
    registered: Cell<bool>,
    dirty: Cell<bool>,
    placed: RefCell<Vec<Weak<WidgetNode>>>,
}

const REGISTERED: Scoped<Cell<bool>> = Scoped::new(|window| &window.widget.registered);
const DIRTY: Scoped<Cell<bool>> = Scoped::new(|window| &window.widget.dirty);
const PLACED: Scoped<RefCell<Vec<Weak<WidgetNode>>>> = Scoped::new(|window| &window.widget.placed);

/// A retained custom element. Use the same widget element across reactive updates
/// to keep its state. Native hosts should release their resources in `Drop`.
pub trait Widget: 'static {
    /// Draw inside the element's content bounds using the library's raster API.
    fn paint(&self, _bounds: Rect) {}

    /// Called when the widget's host placement changes. `None` means it is
    /// hidden, clipped out, or detached.
    fn place(&self, _placement: Option<WidgetPlacement>) {}
    /// Whether what `paint` draws depends only on its bounds and moves with them, so a scroll
    /// may move the pixels it painted instead of painting the whole view again.
    fn scroll_copy_safe(&self) -> bool {
        false
    }
}

/// Physical/screen pixels relative to the host's client area (scaled by `win::set_text_scale`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WidgetPlacement {
    pub bounds: Rect,
    pub clip: Rect,
    pub parent: isize,
}

impl WidgetPlacement {
    /// Where the element is, in px of the layout as `Element::rect`.
    pub fn rect(self) -> Rect {
        crate::win::to_layout(self.bounds)
    }

    /// Schedules a repaint of the visible content after the widget changes its pixels.
    pub fn redraw(self) {
        crate::engine::invalidate_region(crate::win::to_layout(self.clip));
    }
}

/// A widget's current frame, drawable by either renderer.
#[derive(Default)]
pub struct PixelSurface {
    bitmap: Option<Rc<crate::render::record::Bitmap>>,
    native: Option<(crate::render::Id, crate::render::Size)>,
}

impl Drop for PixelSurface {
    fn drop(&mut self) {
        self.retire_native();
    }
}

impl PixelSurface {
    fn retire_native(&mut self) {
        if let Some((id, _)) = self.native.take() {
            crate::render::record::with(|record| record.retire_native(id));
        }
    }

    /// Replaces the frame with tightly packed, premultiplied BGRA pixels.
    /// Returns false if the dimensions do not match the buffer.
    pub fn set_pixels(&mut self, width: u32, height: u32, pixels: Vec<u32>) -> bool {
        if width == 0
            || height == 0
            || width > i32::MAX as u32 / 4
            || height > i32::MAX as u32
            || (width as usize).checked_mul(height as usize) != Some(pixels.len())
        {
            return false;
        }
        self.bitmap = Some(Rc::new(crate::render::record::Bitmap {
            width: width as usize,
            height: height as usize,
            pixels,
        }));
        self.retire_native();
        true
    }

    /// Fills the frame from a native producer. `import` receives the renderer ID
    /// of a texture of `size` (a new size gets a new ID) and must fill it; on
    /// success the frame shows that texture instead of any pixels.
    ///
    /// Fails if no external renderer is active.
    pub fn with_native_frame<R>(
        &mut self,
        size: crate::render::Size,
        import: impl FnOnce(crate::render::Id) -> std::io::Result<R>,
    ) -> std::io::Result<R> {
        if !crate::win::external_active() {
            return Err(std::io::Error::other("no active renderer"));
        }
        let id = crate::render::record::with(|record| record.native_frame(&mut self.native, size))
            .ok_or_else(|| std::io::Error::other("no active renderer"))?;
        let out = import(id)?;
        self.bitmap = None;
        Ok(out)
    }

    /// Draws the current frame in the widget's paint callback.
    pub fn draw(&self, bounds: Rect) {
        if let Some((id, size)) = self.native.filter(|_| self.bitmap.is_none()) {
            crate::render::record::with(|record| record.native_image(id, size, bounds));
            return;
        }
        if let Some(bitmap) = &self.bitmap {
            crate::win::draw_backend_bitmap(bitmap, bounds, None, 0.0);
        }
    }
}

pub(crate) struct WidgetNode {
    instance: Box<dyn Widget>,
    placement: Cell<Option<WidgetPlacement>>,
}

impl WidgetNode {
    pub(crate) fn scroll_copy_safe(&self) -> bool {
        self.instance.scroll_copy_safe()
    }

    fn place(&self, placement: Option<WidgetPlacement>) {
        if self.placement.get() == placement {
            return;
        }
        self.placement.set(placement);
        self.instance.place(placement);
    }
}

impl Drop for WidgetNode {
    fn drop(&mut self) {
        if self.placement.take().is_some() {
            self.instance.place(None);
        }
    }
}

/// Creates a widget with the same sizing and styling rules as a canvas.
pub fn widget(w: i32, h: i32, instance: impl Widget) -> Element {
    REGISTERED.set(true);
    DIRTY.set(true);
    let node = Rc::new(WidgetNode {
        instance: Box::new(instance),
        placement: Cell::new(None),
    });
    let painter = node.clone();
    crate::leaf::leaf(CanvasNode {
        draw: Box::new(move |bounds| painter.instance.paint(bounds)),
        natural_w: w,
        natural_h: h,
        widget: Some(node),
    })
}

pub(crate) fn dirty() {
    if REGISTERED.get() {
        DIRTY.set(true);
    }
}

pub(crate) fn sync(parent: isize) {
    if !DIRTY.replace(false) {
        return;
    }
    let (w, h) = crate::win::size();
    let mut next = Vec::new();
    if let Some(root) = crate::win::root() {
        collect(&root, Rect { x: 0, y: 0, w, h }, &mut next);
    }
    let old = PLACED.replace(
        next.iter()
            .map(|(node, _, _)| Rc::downgrade(node))
            .collect(),
    );
    for node in old.into_iter().filter_map(|node| node.upgrade()) {
        if !next
            .iter()
            .any(|(candidate, _, _)| Rc::ptr_eq(candidate, &node))
        {
            node.place(None);
        }
    }
    for (node, bounds, clip) in next {
        node.place(Some(WidgetPlacement {
            bounds: crate::render::record::on_screen(bounds),
            clip: crate::render::record::on_screen(clip),
            parent,
        }));
    }
}

pub(crate) fn detach() {
    for widget in PLACED.take().into_iter().filter_map(|widget| widget.upgrade()) {
        widget.place(None);
    }
}

fn collect(el: &Element, clip: Rect, out: &mut Vec<(Rc<WidgetNode>, Rect, Rect)>) {
    if el.hidden() || clip.w <= 0 || clip.h <= 0 {
        return;
    }
    match el {
        Element::Show(node) => collect(&node.inner, clip, out),
        Element::Reactive(node) => collect(&node.inner.borrow(), clip, out),
        _ if el.with_box(|style| style.opacity.get() <= 0.0) => {}
        Element::Container(node) => {
            // Cull untransformed subtrees outside `clip` via cached painted bounds.
            let plain = node.transform.get().is_identity();
            let bounds = crate::engine::local_union_rect(el).intersect(clip);
            if plain && (bounds.w <= 0 || bounds.h <= 0) {
                return;
            }
            let clip = if node.clips() { clip.intersect(node.rect.get()) } else { clip };
            let children = node.children.borrow();
            let range = if plain { crate::engine::child_range(node, &children, clip) } else { 0..children.len() };
            for child in &children[range] {
                collect(child, clip, out);
            }
        }
        Element::Leaf(node) => {
            if let Some(canvas) = node.state.as_any().downcast_ref::<CanvasNode>() {
                if let Some(widget) = &canvas.widget {
                    let bounds = node.box_.content_rect();
                    let clip = clip.intersect(bounds);
                    if clip.w > 0 && clip.h > 0 {
                        out.push((widget.clone(), bounds, clip));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Probe(Rc<RefCell<Vec<Option<WidgetPlacement>>>>);

    impl Widget for Probe {
        fn place(&self, placement: Option<WidgetPlacement>) {
            self.0.borrow_mut().push(placement);
        }
    }

    #[test]
    fn placement_changes_are_deduplicated_and_drop_detaches() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let node = WidgetNode {
            instance: Box::new(Probe(events.clone())),
            placement: Cell::new(None),
        };
        let bounds = Rect {
            x: 0,
            y: 0,
            w: 120,
            h: 100,
        };
        let placement = WidgetPlacement {
            bounds,
            clip: bounds,
            parent: 1,
        };
        node.place(Some(placement));
        node.place(Some(placement));
        node.place(Some(WidgetPlacement {
            parent: 2,
            ..placement
        }));
        drop(node);
        let events = events.borrow();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0].unwrap().parent, 1);
        assert_eq!(events[1].unwrap().parent, 2);
        assert!(events[2].is_none());
    }

    #[test]
    fn long_lists_place_only_the_visible_widgets() {
        let mut rows: Vec<Element> = (0..100).map(|_| crate::canvas(50, 20, |_| {})).collect();
        rows[2] = widget(50, 20, Probe(Default::default()));
        rows[50] = widget(50, 20, Probe(Default::default()));
        let list = crate::column(rows).height(100).scrollable(crate::signal(0));
        crate::layout::layout_root(&list, 80, 100, 0);
        let mut placements = Vec::new();
        collect(&list, Rect { x: 0, y: 0, w: 80, h: 100 }, &mut placements);
        assert_eq!(placements.len(), 1);
        assert_eq!((placements[0].1.y, placements[0].1.h), (40, 20));
    }

    #[test]
    fn placement_intersects_ancestor_clips() {
        let leaf = widget(100, 100, Probe(Default::default()));
        leaf.set_rect(Rect {
            x: 10,
            y: 30,
            w: 100,
            h: 100,
        });
        let wrapper = crate::column([leaf]).overflow_hidden();
        wrapper.set_rect(Rect {
            x: 0,
            y: 0,
            w: 80,
            h: 80,
        });
        let viewport = Rect {
            x: 0,
            y: 0,
            w: 90,
            h: 70,
        };
        let mut placements = Vec::new();
        collect(&wrapper, viewport, &mut placements);
        assert_eq!(placements.len(), 1);
        assert_eq!(
            placements[0].2,
            Rect { x: 10, y: 30, w: 70, h: 40 }
        );
    }
}
