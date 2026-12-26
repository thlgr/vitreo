use std::cell::{Cell, RefCell};
use std::ptr;
use std::rc::{Rc, Weak};

use crate::idhash::IdMap;

/// Told when a signal it read changes.
pub trait Listen {
    fn notify(&self);

    /// The listener's own record of the signals it reads, when it keeps one: a signal then
    /// reaches it and lets go of it without looking anything up. Only this crate can make a
    /// [`Subscriptions`]; a listener without one is found dead by a later sweep.
    fn subscriptions(&self) -> Option<&Subscriptions> {
        None
    }
}

impl<F: Fn()> Listen for F {
    fn notify(&self) {
        self()
    }
}

pub type Listener = Rc<dyn Listen>;

/// One listener's place among the listeners of one signal: a ring, doubly linked through raw
/// pointers, with the signal's own node closing it. A node stays where it is while linked and
/// leaves before it is freed, and a ring lets go of the nodes still in it before its own node
/// is freed (`Readers`), so every pointer in a ring is to a live node.
struct Node {
    prev: Cell<*const Node>,
    next: Cell<*const Node>,
    /// The signal's node of the ring this one is in; null while in none.
    ring: Cell<*const Node>,
    /// Whom to tell. `None` in a signal's own node.
    listener: Cell<Option<Weak<dyn Listen>>>,
}

impl Node {
    const fn new() -> Self {
        Self {
            prev: Cell::new(ptr::null()),
            next: Cell::new(ptr::null()),
            ring: Cell::new(ptr::null()),
            listener: Cell::new(None),
        }
    }

    /// Enters `ring` at its end, so listeners are told in the order they first read.
    ///
    /// # Safety
    /// `self` is in no ring and stays at this address until it leaves or is dropped. `ring` is
    /// a ring's own node, which stays at its address until every node in the ring has left it
    /// or been let go of (`Readers`).
    unsafe fn join(&self, ring: &Node, listener: &Listener) {
        let last = ring.prev.get();
        self.prev.set(last);
        self.next.set(ring);
        self.ring.set(ring);
        // `last` is the ring's own node or one still linked: live either way.
        unsafe { (*last).next.set(self) };
        ring.prev.set(self);
        self.listener.set(Some(Rc::downgrade(listener)));
    }

    fn leave(&self) {
        if self.ring.replace(ptr::null()).is_null() {
            return;
        }
        // Linked, so both neighbours are live nodes of the same ring.
        unsafe {
            (*self.prev.get()).next.set(self.next.get());
            (*self.next.get()).prev.set(self.prev.get());
        }
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        self.leave();
    }
}

struct More {
    node: Node,
    next: Option<Box<More>>,
}

/// The signals telling one listener, kept inside the listener itself: joining and leaving a
/// signal allocates nothing and searches nothing. Most listeners read a single signal, so that
/// place is stored inline; any further one is boxed.
pub struct Subscriptions {
    first: Node,
    rest: Cell<Option<Box<More>>>,
}

impl Subscriptions {
    /// # Safety
    /// From its first signal until it is dropped the value must not move: it has to live in
    /// the `Rc` allocation of the listener that returns it from [`Listen::subscriptions`].
    pub(crate) const unsafe fn new() -> Self {
        Self { first: Node::new(), rest: Cell::new(None) }
    }

    /// # Safety
    /// `ring` is as `Node::join` asks.
    unsafe fn join(&self, ring: &Node, listener: &Listener) {
        let id: *const Node = ring;
        if self.first.ring.get() == id {
            return;
        }
        if self.first.ring.get().is_null() {
            // In place inside the listener's allocation (the promise made to `new`).
            unsafe { self.first.join(ring, listener) };
            return;
        }
        let rest = self.rest.take();
        let mut at = rest.as_deref();
        while let Some(more) = at {
            if more.node.ring.get() == id {
                self.rest.set(rest);
                return;
            }
            at = more.next.as_deref();
        }
        let more = Box::new(More { node: Node::new(), next: rest });
        // Boxed: moving the box around does not move the node.
        unsafe { more.node.join(ring, listener) };
        self.rest.set(Some(more));
    }

    // Unlinks eagerly so a listener can't be notified while its fields are dropping.
    pub(crate) fn leave(&self) {
        self.first.leave();
        let mut rest = self.rest.take();
        while let Some(mut more) = rest {
            rest = more.next.take();
        }
    }
}

impl Drop for Subscriptions {
    fn drop(&mut self) {
        self.leave();
    }
}

struct Hook<F> {
    subscriptions: Subscriptions,
    f: F,
}

impl<F: Fn()> Listen for Hook<F> {
    fn notify(&self) {
        (self.f)()
    }

    fn subscriptions(&self) -> Option<&Subscriptions> {
        Some(&self.subscriptions)
    }
}

impl<F> Drop for Hook<F> {
    fn drop(&mut self) {
        self.subscriptions.leave();
    }
}

/// A listener that leaves its signals the moment it is dropped. A bare `Rc::new(closure)` is a
/// listener too, but a signal only finds out it died on a later sweep.
pub fn listener(f: impl Fn() + 'static) -> Listener {
    // Only ever reached through the `Rc` it is created in, which cannot give up an unsized value.
    Rc::new(Hook { subscriptions: unsafe { Subscriptions::new() }, f })
}

thread_local! {
    // The listener of the innermost `tracked` call, borrowed for as long as that call runs.
    static CURRENT: Cell<*const Listener> = const { Cell::new(ptr::null()) };
}

type Loose = IdMap<*const (), Weak<dyn Listen>>;

/// Whom a value tells when it changes. From `close` on, the ring's own node must stay where it
/// is: a signal's is leaked, an item's lives in its `Rc` and lets go of the ring when dropped.
struct Readers {
    // Listeners that keep their own place: never holds a dead one.
    ring: Node,
    // Listeners that do not: the dead are swept when the list doubles.
    loose: RefCell<Loose>,
    has_loose: Cell<bool>,
    sweep_at: Cell<usize>,
}

impl Readers {
    fn new() -> Self {
        Self {
            ring: Node::new(),
            loose: RefCell::new(Loose::default()),
            has_loose: Cell::new(false),
            sweep_at: Cell::new(64),
        }
    }

    fn close(&self) {
        self.ring.prev.set(&self.ring);
        self.ring.next.set(&self.ring);
    }

    #[inline]
    fn track(&self) {
        let current = CURRENT.get();
        if current.is_null() {
            return;
        }
        // Set by `tracked`, which borrows the listener until it returns and puts the previous
        // one back, also when unwinding.
        let listener = unsafe { &*current };
        match listener.subscriptions() {
            // Closed where it stays, and it lets go of the ring before it goes.
            Some(own) => unsafe { own.join(&self.ring, listener) },
            None => self.track_loose(listener),
        }
    }

    fn track_loose(&self, listener: &Listener) {
        let key = Rc::as_ptr(listener) as *const ();
        let mut loose = self.loose.borrow_mut();
        if loose.contains_key(&key) {
            return;
        }
        if loose.len() >= self.sweep_at.get() {
            loose.retain(|_, w| w.strong_count() > 0);
            self.sweep_at.set((loose.len() * 2).max(64));
        }
        loose.insert(key, Rc::downgrade(listener));
        self.has_loose.set(true);
    }

    fn notify(&self) {
        // Everyone alive now is collected first: telling one may drop or add others.
        // Most signals have 1-4 listeners; keep them on the stack to avoid a heap Vec.
        let mut inline: [Option<Listener>; 4] = [None, None, None, None];
        let mut inline_len = 0usize;
        let mut spill = Vec::new();
        let mut push = |l: Listener| {
            if inline_len < inline.len() {
                inline[inline_len] = Some(l);
                inline_len += 1;
            } else {
                spill.push(l);
            }
        };
        let ring: *const Node = &self.ring;
        let mut at = self.ring.next.get();
        while at != ring {
            // A linked node is live, and nothing in this loop runs a listener's code.
            let node = unsafe { &*at };
            let listener = node.listener.take();
            // Dead only while its listener is being dropped, a moment before it leaves.
            if let Some(strong) = listener.as_ref().and_then(Weak::upgrade) {
                push(strong);
            }
            node.listener.set(listener);
            at = node.next.get();
        }
        if self.has_loose.get() {
            let mut loose = self.loose.borrow_mut();
            loose.retain(|_, w| match w.upgrade() {
                Some(l) => {
                    push(l);
                    true
                }
                None => false,
            });
            if loose.is_empty() {
                self.has_loose.set(false);
            }
        }
        let total = inline_len + spill.len();
        crate::stats::work::add(crate::stats::work::CHANGES, 1);
        crate::stats::work::add(crate::stats::work::TOLD, total as u64);
        for slot in &mut inline[..inline_len] {
            if let Some(l) = slot.take() {
                l.notify();
            }
        }
        for l in spill {
            l.notify();
        }
    }

    fn forget(&self) {
        let ring: *const Node = &self.ring;
        loop {
            // SAFETY: the ring's own node or a joined one, which leaves the ring as it drops.
            let next = self.ring.next.get();
            if next.is_null() || next == ring {
                break;
            }
            unsafe { (*next).leave() };
        }
        self.loose.borrow_mut().clear();
        self.has_loose.set(false);
    }

    #[cfg(test)]
    fn count(&self) -> usize {
        let ring: *const Node = &self.ring;
        let (mut count, mut at) = (0, self.ring.next.get());
        while at != ring {
            count += 1;
            at = unsafe { (*at).next.get() };
        }
        count + self.loose.borrow().len()
    }
}

impl Drop for Readers {
    // Only an item's are ever dropped; a signal's are leaked. A listener still in the ring
    // outlives it: its node is left in no ring, so leaving later touches nothing.
    fn drop(&mut self) {
        let ring: *const Node = &self.ring;
        let mut at = self.ring.next.get();
        while !at.is_null() && at != ring {
            // A linked node is live, and nothing in this loop runs a listener's code.
            let node = unsafe { &*at };
            at = node.next.get();
            node.ring.set(ptr::null());
        }
    }
}

struct Inner<T> {
    value: RefCell<T>,
    readers: Readers,
}

impl<T> Inner<T> {
    fn new(value: T) -> Self {
        Self { value: RefCell::new(value), readers: Readers::new() }
    }

    fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        self.readers.track();
        f(&self.value.borrow())
    }

    fn with_untracked<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        f(&self.value.borrow())
    }
}

impl<T: PartialEq> Inner<T> {
    fn set(&self, value: T) {
        {
            let mut current = self.value.borrow_mut();
            if current.eq(&value) {
                return;
            }
            *current = value;
        }
        self.readers.notify();
    }
}

pub struct Signal<T: 'static> {
    inner: &'static Inner<T>,
}

impl<T: 'static> Clone for Signal<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: 'static> Copy for Signal<T> {}

pub fn signal<T: 'static>(value: T) -> Signal<T> {
    let inner: &'static Inner<T> = Box::leak(Box::new(Inner::new(value)));
    // Leaked, so the ring's own node has its address for good: an empty ring is that node alone.
    inner.readers.close();
    Signal { inner }
}

impl<T: 'static> Signal<T> {
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R { self.inner.with(f) }
    pub fn with_untracked<R>(&self, f: impl FnOnce(&T) -> R) -> R { self.inner.with_untracked(f) }

    pub fn update<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let result = f(&mut self.inner.value.borrow_mut());
        self.inner.readers.notify();
        result
    }

    #[cfg(test)]
    pub(crate) fn listener_count(&self) -> usize {
        self.inner.readers.count()
    }
}

impl<T: Clone + 'static> Signal<T> {
    pub fn get(&self) -> T { self.with(Clone::clone) }
    pub fn get_untracked(&self) -> T { self.with_untracked(Clone::clone) }
}

impl<T: PartialEq + 'static> Signal<T> {
    pub fn set(&self, value: T) { self.inner.set(value); }

    /// `set` that returns what was there, untracked.
    pub fn replace(&self, value: T) -> T where T: Clone {
        let was = self.get_untracked();
        self.set(value);
        was
    }
}

thread_local! {
    static BUILDING: RefCell<Option<Locals>> = const { RefCell::new(None) };
    // Recycled local signal storage by type once its row is dropped.
    static SPARE: RefCell<std::collections::HashMap<std::any::TypeId, Vec<Box<dyn std::any::Any>>>> = RefCell::new(Default::default());
}

struct Local {
    from: &'static std::panic::Location<'static>,
    signal: Box<dyn std::any::Any>,
    give_back: fn(&dyn std::any::Any),
}

impl Drop for Local {
    fn drop(&mut self) {
        (self.give_back)(&*self.signal);
    }
}

#[derive(Default)]
struct Locals {
    /// Of the run before, not asked for again yet.
    before: std::collections::VecDeque<Local>,
    now: std::collections::VecDeque<Local>,
}

/// A signal that belongs to the `reactive`, `bind` or list row whose closure is running (React's
/// `useState`): building the same one again, for a changed item, gives back the signal it had and
/// the value in it, matched by where in the source it is asked for and the order of the calls
/// from there. Its storage is used again once the row is gone, or once a run did not ask for it,
/// so `signal()`, which is kept for good, never belongs in such a closure and this does. What
/// is built one time and handed out by later runs goes in a [`crate::once`].
/// Outside of one it is `signal(value)`. A handle must not outlive its row, in a timer say: it
/// would then write to another row's state.
#[track_caller]
pub fn local<T: 'static>(value: T) -> Signal<T> {
    let from = std::panic::Location::caller();
    let known = BUILDING.with(|b| {
        let mut b = b.borrow_mut();
        let Locals { before, now } = b.as_mut()?;
        let at = before.iter().position(|local| local.from == from && local.signal.is::<Signal<T>>());
        let kept = at.and_then(|at| before.remove(at));
        let signal = kept.as_ref().and_then(|local| local.signal.downcast_ref::<Signal<T>>().copied());
        now.extend(kept);
        Some(signal)
    });
    match known {
        None => signal(value),
        Some(Some(signal)) => signal,
        Some(None) => {
            let new = spare(value);
            let local = Local { from, signal: Box::new(new), give_back: give_back::<T> };
            BUILDING.with(|b| {
                if let Some(locals) = b.borrow_mut().as_mut() {
                    locals.now.push_back(local);
                }
            });
            new
        }
    }
}

fn spare<T: 'static>(value: T) -> Signal<T> {
    let id = std::any::TypeId::of::<Signal<T>>();
    let used = SPARE.with(|s| s.borrow_mut().get_mut(&id).and_then(Vec::pop));
    match used.and_then(|s| s.downcast::<Signal<T>>().ok()) {
        Some(old) => {
            drop(old.inner.value.replace(value));
            *old
        }
        None => signal(value),
    }
}

fn give_back<T: 'static>(local: &dyn std::any::Any) {
    let Some(signal) = local.downcast_ref::<Signal<T>>().copied() else { return };
    signal.inner.readers.forget();
    // The thread may be ending.
    let _ = SPARE.try_with(|s| s.borrow_mut().entry(std::any::TypeId::of::<Signal<T>>()).or_default().push(Box::new(signal)));
}

// Restores enclosing locals on unwind so a caught panic doesn't corrupt outer rows.
struct Holder(Option<Locals>);

impl Holder {
    fn resume(&mut self) -> Option<Locals> {
        BUILDING.with(|b| b.replace(self.0.take()))
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        if std::thread::panicking() {
            drop(self.resume());
        }
    }
}

pub(crate) fn with_locals<R>(mut build: impl FnMut() -> R) -> impl FnMut() -> R {
    let mut own = std::collections::VecDeque::new();
    move || {
        let locals = Locals { before: std::mem::take(&mut own), now: Default::default() };
        let mut holder = Holder(BUILDING.with(|b| b.replace(Some(locals))));
        let built = build();
        let Locals { before, now } = holder.resume().unwrap_or_default();
        own = now;
        drop(before);
        built
    }
}

/// The item of one row of a keyed list (`Element::each_item`), as the row's view is handed it.
/// It reads like a signal: what read it is told when the list hands the row an item that is
/// not equal to it. It goes with the row and with whatever else holds a clone.
pub struct Item<T: 'static> {
    inner: Rc<Inner<T>>,
}

impl<T: 'static> Clone for Item<T> {
    fn clone(&self) -> Self { Self { inner: self.inner.clone() } }
}

impl<T: 'static> Item<T> {
    pub(crate) fn new(value: T) -> Self {
        let inner = Rc::new(Inner::new(value));
        // The `Rc` never moves it, and it lets go of the ring before the `Rc` frees it.
        inner.readers.close();
        Self { inner }
    }

    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R { self.inner.with(f) }
    pub fn with_untracked<R>(&self, f: impl FnOnce(&T) -> R) -> R { self.inner.with_untracked(f) }

    #[cfg(test)]
    pub(crate) fn listener_count(&self) -> usize {
        self.inner.readers.count()
    }
}

impl<T: Clone + 'static> Item<T> {
    pub fn get(&self) -> T { self.with(Clone::clone) }
    pub fn get_untracked(&self) -> T { self.with_untracked(Clone::clone) }
}

impl<T: PartialEq + 'static> Item<T> {
    pub(crate) fn set(&self, value: T) { self.inner.set(value); }
}

pub fn tracked<R>(listener: &Listener, f: impl FnOnce() -> R) -> R {
    follow(listener, f)
}

fn follow<R>(listener: *const Listener, f: impl FnOnce() -> R) -> R {
    struct Restore(*const Listener);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT.set(self.0);
        }
    }
    let _restore = Restore(CURRENT.replace(listener));
    f()
}

/// What `f` gives, with nothing it reads followed by the closure that is running.
pub fn untracked<R>(f: impl FnOnce() -> R) -> R {
    follow(std::ptr::null(), f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_read_untracked_is_not_followed() {
        let (a, b) = (signal(1), signal(2));
        let hits = Rc::new(Cell::new(0));
        let seen = hits.clone();
        let l = listener(move || seen.set(seen.get() + 1));
        assert_eq!(tracked(&l, || untracked(|| a.get()) + b.get()), 3);
        a.set(5);
        assert_eq!(hits.get(), 0);
        b.set(5);
        assert_eq!(hits.get(), 1);
    }

    #[test]
    fn a_dropped_listener_leaves_every_signal_it_read_at_once() {
        let (a, b, c) = (signal(1), signal(2), signal(3));
        let hits = Rc::new(Cell::new(0));
        let seen = hits.clone();
        let l = listener(move || seen.set(seen.get() + 1));
        tracked(&l, || a.get() + b.get() + c.get() + a.get());
        assert_eq!((a.listener_count(), b.listener_count(), c.listener_count()), (1, 1, 1));
        b.set(20);
        assert_eq!(hits.get(), 1);
        drop(l);
        assert_eq!((a.listener_count(), b.listener_count(), c.listener_count()), (0, 0, 0));
        b.set(21);
        assert_eq!(hits.get(), 1);
    }

    #[test]
    fn a_local_lasts_as_long_as_its_row_and_its_storage_longer() {
        let turn = signal(0);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let to = seen.clone();
        let mut row = with_locals(move || {
            let open = local(false);
            let count = local(7);
            to.borrow_mut().push((open.get_untracked(), count.get_untracked()));
            open.set(true);
            count.set(turn.get_untracked());
            (open, count)
        });
        let (open, count) = row();
        turn.set(1);
        assert!(std::ptr::eq(row().0.inner, open.inner));
        assert_eq!(*seen.borrow(), [(false, 7), (true, 0)], "the same row keeps its state");
        let l = listener(|| {});
        tracked(&l, || open.get());
        drop(row);
        assert_eq!(open.listener_count(), 0, "nobody hears of the next row's state");
        let mut next = with_locals(|| local(3));
        let reused = next();
        assert!(std::ptr::eq(reused.inner, count.inner));
        assert_eq!(reused.get(), 3);
        let mut other = with_locals(|| local(4));
        assert!(!std::ptr::eq(other().inner, reused.inner), "one still in use is nobody else's");
    }

    #[test]
    fn a_local_is_told_apart_by_the_call_that_asks_for_it() {
        let hovered = || local(false);
        let open = || local(false);
        let extra = signal(true);
        let mut row = with_locals(move || (extra.get_untracked().then(hovered), open(), [local(1), local(1)]));
        let (first, menu, pair) = row();
        first.unwrap().set(true);
        pair[1].set(9);
        extra.set(false);
        let (none, same, again) = row();
        assert!(none.is_none());
        assert!(std::ptr::eq(menu.inner, same.inner), "not the state of the button before it");
        assert!(!same.get());
        assert_eq!([again[0].get(), again[1].get()], [1, 9]);
    }

    #[test]
    fn a_row_that_panics_leaves_the_locals_of_its_holder() {
        let fail = signal(false);
        let mut row = with_locals(move || {
            let a = local(1);
            let mut nested = with_locals(move || {
                local(10);
                assert!(!fail.get_untracked());
            });
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(&mut nested));
            let b = local(2);
            (a, b)
        });
        let (a, b) = row();
        a.set(5);
        b.set(6);
        fail.set(true);
        let (a2, b2) = row();
        assert!(std::ptr::eq(a.inner, a2.inner) && std::ptr::eq(b.inner, b2.inner));
        assert_eq!((a2.get(), b2.get()), (5, 6));
        assert!(BUILDING.with(|b| b.borrow().is_none()));
    }

    #[test]
    fn rows_within_rows_keep_their_own_locals() {
        let inner = Rc::new(RefCell::new(Vec::new()));
        let to = inner.clone();
        let mut row = with_locals(move || {
            let a = local(1);
            let mut nested = with_locals(|| local(10));
            to.borrow_mut().push(nested().get_untracked());
            let b = local(2);
            (a.get_untracked(), b.get_untracked())
        });
        assert_eq!(row(), (1, 2));
        assert_eq!(row(), (1, 2));
        assert_eq!(*inner.borrow(), [10, 10]);
    }

    #[test]
    fn a_bare_closure_listener_is_swept_once_dead() {
        let s = signal(0);
        let hits = Rc::new(Cell::new(0));
        for _ in 0..200 {
            let seen = hits.clone();
            let l: Listener = Rc::new(move || seen.set(seen.get() + 1));
            tracked(&l, || s.get());
        }
        assert!(s.listener_count() <= 64, "dead listeners are bounded: {}", s.listener_count());
        s.set(1);
        assert_eq!((hits.get(), s.listener_count()), (0, 0));
    }

    #[test]
    fn a_listener_dropped_by_another_during_a_change_is_not_told() {
        let s = signal(0);
        let hits = Rc::new(Cell::new(0));
        let victim: Rc<RefCell<Option<Listener>>> = Rc::new(RefCell::new(None));
        let seen = hits.clone();
        let second = listener(move || seen.set(seen.get() + 1));
        tracked(&second, || s.get());
        *victim.borrow_mut() = Some(second);
        let slot = victim.clone();
        let first = listener(move || { slot.borrow_mut().take(); });
        tracked(&first, || s.get());
        s.set(1);
        s.set(2);
        assert!(hits.get() <= 1, "at most the change during which it died");
        assert_eq!(s.listener_count(), 1);
    }

    #[test]
    fn listeners_are_told_in_the_order_they_first_read_and_leave_from_anywhere() {
        let s = signal(0);
        let told = Rc::new(RefCell::new(Vec::new()));
        let make = |name: u32| {
            let told = told.clone();
            let l = listener(move || told.borrow_mut().push(name));
            tracked(&l, || s.get());
            l
        };
        let (a, b, c, d) = (make(1), make(2), make(3), make(4));
        tracked(&b, || s.get());
        assert_eq!(s.listener_count(), 4, "reading again is not a second place in line");
        s.set(1);
        assert_eq!(*told.borrow(), [1, 2, 3, 4]);
        drop(b);
        drop(d);
        told.borrow_mut().clear();
        s.set(2);
        assert_eq!(*told.borrow(), [1, 3]);
        drop(a);
        drop(c);
        assert_eq!(s.listener_count(), 0);
        s.set(3);
        let e = make(5);
        s.set(4);
        assert_eq!(*told.borrow(), [1, 3, 5], "an emptied signal takes listeners again");
        drop(e);
    }

    #[test]
    fn a_listener_of_many_signals_is_told_by_each_once() {
        let signals: Vec<_> = (0..40).map(signal).collect();
        let hits = Rc::new(Cell::new(0));
        let seen = hits.clone();
        let l = listener(move || seen.set(seen.get() + 1));
        for _ in 0..3 {
            tracked(&l, || signals.iter().map(|s| s.get()).sum::<i32>());
        }
        assert!(signals.iter().all(|s| s.listener_count() == 1));
        for s in &signals {
            s.set(s.get_untracked() + 100);
        }
        assert_eq!(hits.get(), 40);
        drop(l);
        assert!(signals.iter().all(|s| s.listener_count() == 0));
    }

    #[test]
    fn tracking_nests_and_ends_with_the_call_even_when_it_unwinds() {
        let (outer_signal, inner_signal, after) = (signal(0), signal(0), signal(0));
        let outer = listener(|| {});
        let inner = listener(|| {});
        tracked(&outer, || {
            tracked(&inner, || inner_signal.get());
            outer_signal.get()
        });
        assert_eq!((outer_signal.listener_count(), inner_signal.listener_count()), (1, 1));
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            tracked(&outer, || panic!("inside a tracked read"));
        }));
        assert!(unwound.is_err());
        after.get();
        assert_eq!(after.listener_count(), 0, "nothing is listening once the call is over");
    }

    #[test]
    fn a_change_made_while_a_listener_is_taken_apart_does_not_reach_it() {
        struct SetsOnDrop(Signal<i32>);
        impl Drop for SetsOnDrop {
            fn drop(&mut self) {
                self.0.set(self.0.get_untracked() + 1);
            }
        }
        let s = signal(0);
        let hits = Rc::new(Cell::new(0));
        let seen = hits.clone();
        let guard = SetsOnDrop(s);
        let l = listener(move || {
            let _ = &guard;
            seen.set(seen.get() + 1);
        });
        tracked(&l, || s.get());
        drop(l);
        assert_eq!((s.get_untracked(), hits.get(), s.listener_count()), (1, 0, 0));
    }

    #[test]
    fn an_item_dropped_before_its_listeners_lets_go_of_them() {
        let (item, other) = (Item::new(1), signal(0));
        let hits = Rc::new(Cell::new(0));
        let make = || {
            let seen = hits.clone();
            listener(move || seen.set(seen.get() + 1))
        };
        // The item takes the first place of one listener and a boxed place of the other.
        let (first, second) = (make(), make());
        tracked(&first, || item.get() + other.get());
        tracked(&second, || other.get() + item.get());
        assert_eq!((item.listener_count(), other.listener_count()), (2, 2));
        item.set(1);
        assert_eq!(hits.get(), 0, "an equal item tells no one");
        item.set(2);
        assert_eq!(hits.get(), 2);
        drop(item);
        other.set(1);
        assert_eq!(hits.get(), 4, "both still hear the signal");
        let again = Item::new(5);
        tracked(&first, || again.get());
        tracked(&second, || again.get());
        assert_eq!(again.listener_count(), 2);
        again.set(6);
        assert_eq!(hits.get(), 6);
        drop(first);
        assert_eq!((again.listener_count(), other.listener_count()), (1, 1));
        drop(second);
        assert_eq!((again.listener_count(), other.listener_count()), (0, 0));
        let seen = hits.clone();
        let loose: Listener = Rc::new(move || seen.set(seen.get() + 1));
        tracked(&loose, || again.get());
        again.set(7);
        assert_eq!(hits.get(), 7, "a listener without places of its own is told too");
    }
}
