use std::cell::{Cell, RefCell};
use std::hash::Hash;
use std::rc::{Rc, Weak};

use crate::signal::Item;

use super::{column, reactive, ContainerNode, Element};

trait Held<T>: Clone + 'static {
    fn hold(item: T) -> Self;
    /// Updates the held item; returns true if the row view must re-run.
    fn hand(&self, item: T, list: &Element) -> bool;
}

impl<T: PartialEq + 'static> Held<T> for Rc<RefCell<T>> {
    fn hold(item: T) -> Self {
        Rc::new(RefCell::new(item))
    }

    fn hand(&self, item: T, _list: &Element) -> bool {
        if *self.borrow() == item {
            return false;
        }
        *self.borrow_mut() = item;
        true
    }
}

/// `each_item`: notifies fine-grained readers inside `list` without rebuilding the row.
impl<T: PartialEq + 'static> Held<T> for Item<T> {
    fn hold(item: T) -> Self {
        Item::new(item)
    }

    fn hand(&self, item: T, list: &Element) -> bool {
        crate::engine::within(list, || self.set(item));
        false
    }
}

struct KeptRow<H> {
    held: H,
    child: Element,
    row: Option<Rc<LazyRow>>,
}

impl<H> KeptRow<H> {
    fn refresh<T>(&self, item: T, list: &Element)
    where
        H: Held<T>,
    {
        if !self.held.hand(item, list) {
            return;
        }
        // A sleeping row reads its item when it is next built.
        if self.row.as_ref().is_none_or(|row| row.awake.get()) {
            if let Element::Reactive(n) = &self.child {
                n.version.set(n.version.get() + 1);
                crate::engine::invalidate_within(&n.link, list);
            }
        }
    }
}

/// Lazy row state; while asleep, rendered as a placeholder of its estimated or last-measured `height`.
pub(crate) struct LazyRow {
    pub(crate) awake: Cell<bool>,
    pub(crate) height: Cell<i32>,
}

pub(crate) struct LazyList {
    pub(crate) container: Weak<ContainerNode>,
    pub(crate) rows: RefCell<Vec<Rc<LazyRow>>>,
    pub(crate) awake: Cell<usize>,
}


impl Element {
    /// Reapply properties when the closure's signal dependencies change.
    /// The closure receives the retained element; controls keep their state.
    pub fn bind(self, properties: impl FnMut(Element) -> Element + 'static) -> Element {
        fn one(this: Element, mut properties: Box<dyn FnMut(Element) -> Element>) -> Element {
            reactive(move || {
                let el = properties(this.clone());
                if let Element::Container(c) = el.target() { c.forget_layout(); }
                el
            })
        }
        one(self, Box::new(properties))
    }

    /// Replace a container's children by key. Unchanged items keep their nodes;
    /// changed items rerun only their own view. Keys must be unique per update.
    pub fn each<T: PartialEq + 'static, K: Eq + Hash + 'static>(
        self,
        items: impl FnMut() -> Vec<T> + 'static,
        key: impl Fn(&T) -> K + 'static,
        mut view: impl FnMut(&T) -> Element + 'static,
    ) -> Element {
        self.each_rows(items, key, None, move |held: &Rc<RefCell<T>>| view(&held.borrow()))
    }

    /// Like [`each`](Self::each), passing an [`Item`] so item changes update only readers inside
    /// the row rather than rebuilding the row itself (reads in the view body still rebuild it).
    pub fn each_item<T: PartialEq + 'static, K: Eq + Hash + 'static>(
        self,
        items: impl FnMut() -> Vec<T> + 'static,
        key: impl Fn(&T) -> K + 'static,
        mut view: impl FnMut(Item<T>) -> Element + 'static,
    ) -> Element {
        self.each_rows(items, key, None, move |item: &Item<T>| view(item.clone()))
    }

    /// Virtualized [`each`](Self::each) for long scrollable columns: mounts rows only near the viewport,
    /// substituting a blank box of `estimate` px (then last-measured height) while asleep.
    /// Row views must be rebuildable from item + signals; focused/selected/dragged rows stay awake.
    /// Lists under 32 rows or inside a `row` mount eagerly; give the list a parent-constrained width.
    pub fn each_lazy<T: PartialEq + 'static, K: Eq + Hash + 'static>(
        self,
        items: impl FnMut() -> Vec<T> + 'static,
        key: impl Fn(&T) -> K + 'static,
        estimate: impl Fn(&T) -> i32 + 'static,
        mut view: impl FnMut(&T) -> Element + 'static,
    ) -> Element {
        let estimate: Box<dyn Fn(&T) -> i32> = Box::new(estimate);
        self.each_rows(items, key, Some(estimate), move |held: &Rc<RefCell<T>>| view(&held.borrow()))
    }

    fn each_rows<T: 'static, K: Eq + Hash + 'static, H: Held<T>>(
        self,
        mut items: impl FnMut() -> Vec<T> + 'static,
        key: impl Fn(&T) -> K + 'static,
        estimate: Option<Box<dyn Fn(&T) -> i32>>,
        view: impl FnMut(&H) -> Element + 'static,
    ) -> Element {
        let Element::Container(container) = self.target() else {
            panic!("each() requires a row or column");
        };
        let view = Rc::new(RefCell::new(view));
        let lazy = estimate.as_ref().map(|_| {
            Rc::new(LazyList { container: Rc::downgrade(&container), rows: RefCell::new(Vec::new()), awake: Cell::new(0) })
        });
        let mut order: Vec<K> = Vec::new();
        let mut kept: Vec<KeptRow<H>> = Vec::new();
        let mut started = false;
        let list = reactive(move || {
            let items = items();
            if let Some(lazy) = &lazy {
                crate::engine::note_lazy(lazy);
            }
            let next: Vec<K> = items.iter().map(&key).collect();
            if started && next == order {
                for (row, item) in kept.iter().zip(items) {
                    row.refresh(item, &self);
                }
                return self.clone();
            }
            started = true;
            // Mount eagerly for short or horizontal lists to avoid same-frame placeholder churn.
            let whole = !container.vertical || items.len() < crate::engine::INDEXED_CHILDREN;
            let mut old: Vec<Option<KeptRow<H>>> = std::mem::take(&mut kept).into_iter().map(Some).collect();
            {
                let place: crate::idhash::IdMap<&K, usize> = order.iter().enumerate().map(|(at, k)| (k, at)).collect();
                let mut seen: crate::idhash::IdSet<&K> = Default::default();
                seen.reserve(next.len());
                for (item, k) in items.into_iter().zip(&next) {
                    assert!(seen.insert(k), "each() keys must be unique");
                    let row = match place.get(k).and_then(|at| old[*at].take()) {
                        Some(row) => {
                            row.refresh(item, &self);
                            row
                        }
                        None => {
                            let row = estimate.as_ref().map(|estimate| {
                                Rc::new(LazyRow { awake: Cell::new(whole), height: Cell::new(estimate(&item).max(0)) })
                            });
                            let held = H::hold(item);
                            let current = held.clone();
                            let view = view.clone();
                            let state = row.clone();
                            let child = reactive(move || match &state {
                                Some(row) if !row.awake.get() => column([]).height(row.height.get()),
                                _ => crate::memtag("rows", || view.borrow_mut()(&current)),
                            });
                            if let Element::Reactive(n) = &child { n.row.set(true); }
                            KeptRow { held, child, row }
                        }
                    };
                    kept.push(row);
                }
            }
            order = next;
            let children: Vec<Element> = kept.iter().map(|row| row.child.clone()).collect();
            if let Some(lazy) = &lazy {
                let rows: Vec<Rc<LazyRow>> = kept.iter().filter_map(|row| row.row.clone()).collect();
                lazy.awake.set(rows.iter().filter(|row| row.awake.get()).count());
                *lazy.rows.borrow_mut() = rows;
            }
            let span = {
                let previous = container.children.borrow();
                let same = |(a, b): &(&Element, &Element)| crate::engine::id_of(a) == crate::engine::id_of(b);
                let head = previous.iter().zip(&children).take_while(same).count();
                (head < previous.len() || head < children.len()).then(|| {
                    let tail = previous[head..].iter().rev().zip(children[head..].iter().rev()).take_while(same).count();
                    (head, children.len() - tail)
                })
            };
            let changed = span.is_some();
            if changed {
                crate::engine::note_structure();
                // Rows leaving the list take their layout entries with them: damage what they painted.
                let staying: crate::idhash::IdSet<usize> = children.iter().map(crate::engine::id_of).collect();
                let holder = Element::Container(container.clone());
                for gone in container.children.borrow().iter() {
                    if !staying.contains(&crate::engine::id_of(gone)) {
                        crate::engine::invalidate_region_of(&holder, crate::engine::ink_rect(gone).inflate(1));
                        gone.link().release(&holder);
                    }
                }
            }
            *container.children.borrow_mut() = children;
            if let Some((from, to)) = span {
                container.forget_children();
                container.rows_changed(from, to);
            }
            self.clone()
        });
        if let Element::Reactive(node) = &list { node.keeps.set(true); }
        list
    }

}