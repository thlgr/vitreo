//! Drop targets for OS file drags and in-app item drags, shared by every host.
//!
//! Hosts report OS drags through [`file_drag`], [`file_leave`] and [`file_drop`] in client
//! coordinates; the engine reports in-app drags from pointer events. The deepest element under
//! the pointer with a matching handler is the target; OS drops nobody claims fall back to the
//! window-level [`crate::win::on_file_drop`] hooks.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use crate::element::Element;
use crate::window::Scoped;

#[derive(Default)]
pub struct DropHandlers {
    pub(crate) files: Option<Rc<dyn Fn(Vec<PathBuf>)>>,
    pub(crate) item: Option<Rc<dyn Fn(String)>>,
    pub(crate) over: Option<Rc<dyn Fn(bool)>>,
    pub(crate) source: Option<Rc<dyn Fn() -> Option<String>>>,
}

#[derive(Default)]
pub(crate) struct WindowState {
    target: RefCell<Option<Element>>,
    pending: RefCell<Option<(Element, i32, i32)>>,
    item: RefCell<Option<String>>,
    released: Cell<bool>,
}

const TARGET: Scoped<RefCell<Option<Element>>> = Scoped::new(|window| &window.dnd.target);
const PENDING: Scoped<RefCell<Option<(Element, i32, i32)>>> = Scoped::new(|window| &window.dnd.pending);
const ITEM: Scoped<RefCell<Option<String>>> = Scoped::new(|window| &window.dnd.item);
const RELEASED: Scoped<Cell<bool>> = Scoped::new(|window| &window.dnd.released);

const DRAG_THRESHOLD: i32 = 5;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Files,
    Item,
    Source,
}

fn handler<T>(el: &Element, pick: impl FnOnce(&DropHandlers) -> Option<T>) -> Option<T> {
    el.with_box(|s| s.dnd.borrow().as_deref().and_then(pick))
}

fn accepts(el: &Element, kind: Kind) -> bool {
    handler(el, |d| match kind {
        Kind::Files => d.files.is_some().then_some(()),
        Kind::Item => d.item.is_some().then_some(()),
        Kind::Source => d.source.is_some().then_some(()),
    })
    .is_some()
}

fn deepest(el: &Element, x: i32, y: i32, kind: Kind) -> Option<Element> {
    if el.hidden() {
        return None;
    }
    match el {
        Element::Show(n) => return deepest(&n.inner, x, y, kind),
        Element::Reactive(n) => return deepest(&n.inner.borrow(), x, y, kind),
        _ => {}
    }
    if !el.rect().contains(x, y) || !el.with_box(|s| s.pointer_events.get() && !s.disabled.get()) {
        return None;
    }
    if let Element::Container(c) = el {
        let kids = c.children.borrow();
        let range = crate::engine::child_range(c, &kids, crate::Rect { x, y, w: 1, h: 1 });
        for child in crate::engine::stacked_run(c, &kids, range).rev() {
            if let Some(found) = deepest(child, x, y, kind) {
                return Some(found);
            }
        }
    }
    accepts(el, kind).then(|| el.clone())
}

fn set_target(next: Option<Element>) {
    let prev = TARGET.with(|t| t.replace(next.clone()));
    let id = |e: &Element| crate::engine::id_of(e);
    if prev.as_ref().map(id) == next.as_ref().map(id) {
        return;
    }
    for (el, over) in [(prev, false), (next, true)] {
        if let Some(f) = el.as_ref().and_then(|el| handler(el, |d| d.over.clone())) {
            f(over);
        }
    }
}

/// An OS drag moved over the window; returns whether a drop here would be accepted.
pub fn file_drag(x: i32, y: i32) -> bool {
    crate::win::root().is_some_and(|root| file_drag_in(&root, x, y))
}

fn file_drag_in(root: &Element, x: i32, y: i32) -> bool {
    let target = deepest(root, x, y, Kind::Files);
    let accept = target.is_some() || crate::win::has_file_drop_hooks();
    set_target(target);
    accept
}

/// An OS drag left the window or was cancelled.
pub fn file_leave() {
    set_target(None);
}

/// Files were dropped at `(x, y)`.
pub fn file_drop(x: i32, y: i32, paths: Vec<PathBuf>) {
    if paths.is_empty() {
        file_leave();
        return;
    }
    let target = crate::win::root().and_then(|root| deepest(&root, x, y, Kind::Files));
    deliver_files(target, paths);
}

fn deliver_files(target: Option<Element>, paths: Vec<PathBuf>) {
    set_target(None);
    match target.and_then(|el| handler(&el, |d| d.files.clone())) {
        Some(f) => f(paths),
        None => crate::win::run_file_drop_hooks(paths),
    }
}

/// Pointer press: arms an in-app drag if the press landed on a `.drag_source(...)`.
pub(crate) fn press(root: &Element, x: i32, y: i32) -> bool {
    let source = deepest(root, x, y, Kind::Source);
    let found = source.is_some();
    PENDING.with(|p| *p.borrow_mut() = source.map(|el| (el, x, y)));
    found
}

/// Pointer move; returns whether an in-app drag consumed it.
pub(crate) fn drag(root: &Element, x: i32, y: i32) -> bool {
    if ITEM.with(|i| i.borrow().is_some()) {
        let target = deepest(root, x, y, Kind::Item);
        set_target(target);
        crate::win::set_cursor_kind(true, false);
        return true;
    }
    let pending = PENDING.with(|p| p.borrow().clone());
    let Some((el, sx, sy)) = pending else { return false };
    if (x - sx).abs().max((y - sy).abs()) < DRAG_THRESHOLD {
        return false;
    }
    PENDING.with(|p| p.borrow_mut().take());
    let payload = handler(&el, |d| d.source.clone()).and_then(|f| f());
    let Some(payload) = payload else { return false };
    crate::select::clear_selection();
    ITEM.with(|i| *i.borrow_mut() = Some(payload));
    RELEASED.with(|r| r.set(false));
    drag(root, x, y)
}

/// Pointer release; returns whether an in-app drag ended here.
pub(crate) fn release(root: &Element, x: i32, y: i32) -> bool {
    PENDING.with(|p| p.borrow_mut().take());
    let Some(payload) = ITEM.with(|i| i.borrow_mut().take()) else { return false };
    RELEASED.with(|r| r.set(true));
    let target = deepest(root, x, y, Kind::Item);
    set_target(None);
    if let Some(f) = target.and_then(|el| handler(&el, |d| d.item.clone())) {
        f(payload);
    }
    true
}

/// Drops the in-app drag under way: nothing receives its item, also when the button goes up later.
pub fn cancel() {
    PENDING.with(|p| p.borrow_mut().take());
    if ITEM.with(|i| i.borrow_mut().take()).is_some() {
        set_target(None);
    }
}

/// Whether the last drag (`drag_source` or `on_drag`) ended with the button released, not by
/// [`cancel`] or a lost pointer. An `on_drag_end` that acts on what was dragged asks this first.
pub fn was_released() -> bool {
    RELEASED.with(Cell::get)
}

pub(crate) fn note_release(released: bool) {
    RELEASED.with(|r| r.set(released));
}

/// Whether an in-app item drag is in progress.
pub fn dragging_item() -> bool {
    ITEM.with(|i| i.borrow().is_some())
}

pub(crate) fn edit(el: &Element, f: impl FnOnce(&mut DropHandlers)) {
    el.with_box(|s| f(s.cold_mut().borrow_mut(|c| &c.dnd).get_or_insert_with(Default::default)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{column, label, row, signal};

    #[test]
    fn deepest_file_target_wins_and_hover_flips() {
        let over = signal(Vec::<(u8, bool)>::new());
        let dropped = signal(Vec::<PathBuf>::new());
        let inner = row([label("drop here")])
            .width(100)
            .height(40)
            .on_drag_over(move |o| over.set({ let mut v = over.get(); v.push((1, o)); v }))
            .on_file_drop(move |p| dropped.set(p));
        let root = column([inner.clone()])
            .width(200)
            .height(200)
            .on_drag_over(move |o| over.set({ let mut v = over.get(); v.push((0, o)); v }))
            .on_file_drop(|_| panic!("outer should not receive the drop"));
        crate::engine::layout_tree(&root, 200, 200);
        let r = inner.rect();
        assert!(file_drag_in(&root, r.x + 2, r.y + 2));
        assert!(file_drag_in(&root, r.x + 3, r.y + 3));
        let target = deepest(&root, r.x + 3, r.y + 3, Kind::Files);
        deliver_files(target, vec![PathBuf::from("/tmp/a.txt")]);
        assert_eq!(over.get(), vec![(1, true), (1, false)]);
        assert_eq!(dropped.get(), vec![PathBuf::from("/tmp/a.txt")]);
    }

    #[test]
    fn item_drag_starts_after_threshold_and_drops_payload() {
        let got = signal(String::new());
        let source = label("thread").drag_source(|| Some("thread:7".into()));
        let target = row([label("project")]).width(120).height(30).on_item_drop(move |p| got.set(p));
        let root = column([source.clone(), target.clone()]).width(200).height(200);
        crate::engine::layout_tree(&root, 200, 200);
        let (s, t) = (source.rect(), target.rect());
        press(&root, s.x + 1, s.y + 1);
        assert!(!drag(&root, s.x + 2, s.y + 2));
        assert!(drag(&root, t.x + 4, t.y + 4));
        assert!(dragging_item());
        assert!(release(&root, t.x + 4, t.y + 4));
        assert_eq!(got.get(), "thread:7");
        assert!(was_released());
    }

    #[test]
    fn a_cancelled_item_drag_reaches_nobody() {
        let got = signal(String::new());
        let source = label("thread").drag_source(|| Some("thread:7".into()));
        let target = row([label("project")]).width(120).height(30).on_item_drop(move |p| got.set(p));
        let root = column([source.clone(), target.clone()]).width(200).height(200);
        crate::engine::layout_tree(&root, 200, 200);
        let (s, t) = (source.rect(), target.rect());
        press(&root, s.x + 1, s.y + 1);
        assert!(drag(&root, t.x + 4, t.y + 4));
        cancel();
        assert!(!dragging_item());
        assert!(!release(&root, t.x + 4, t.y + 4));
        assert_eq!(got.get(), "");
        assert!(!was_released());
    }
}
