//! What an app does, rather than shows, when its signals change; and timers it can take back.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use crate::element::Element;
use crate::signal::{tracked, Listen, Listener, Subscriptions};
use crate::window::{Scoped, State};

#[derive(Default)]
pub(crate) struct WindowState {
    due: RefCell<Vec<Weak<dyn Due>>>,
}

const DUE: Scoped<RefCell<Vec<Weak<dyn Due>>>> = Scoped::new(|window| &window.watch.due);

// Max settle iterations per frame so mutually-triggering watches can't hang the loop.
const ROUNDS: usize = 32;

trait Due {
    fn settle(self: Rc<Self>);
}

/// A running [`watch`]: it ends when this is dropped.
#[must_use = "a watch ends when it is dropped: give it to `Element::keep`, hold it, or call `forever`"]
pub struct Watch(#[allow(dead_code)] Rc<dyn Due>);

impl Watch {
    /// Lets it run for as long as the app does.
    pub fn forever(self) {
        std::mem::forget(self);
    }
}

struct Watching<T, R, F> {
    subscriptions: Subscriptions,
    window: Option<Weak<State>>,
    me: Weak<Self>,
    queued: Cell<bool>,
    read: R,
    seen: RefCell<T>,
    run: F,
}

/// Calls `run` with what `read` gives whenever that changes; not for what it gives now.
///
/// `read` is tracked, as a property closure is. `run` is not, and it runs before the next frame
/// is laid out, outside of any pass over the tree: it may set signals, open windows or start
/// work, and what it sets is in the same frame. Several changes before a frame are one call.
pub fn watch<T: Clone + PartialEq + 'static>(read: impl Fn() -> T + 'static, run: impl Fn(T) + 'static) -> Watch {
    let window = crate::window::current();
    let made = Rc::new_cyclic(|me: &Weak<Watching<Option<T>, _, _>>| Watching {
        // Stays in the `Rc` made here, which nothing takes it out of.
        subscriptions: unsafe { Subscriptions::new() },
        window,
        me: me.clone(),
        queued: Cell::new(false),
        read,
        seen: RefCell::new(None),
        run,
    });
    let now = made.read_now();
    *made.seen.borrow_mut() = Some(now);
    Watch(made)
}

/// Calls `run` whenever a signal that `read` reads changes, whatever it changes to: a [`watch`]
/// without a value to keep and compare, for lists and other large state (`list.with(|_| ())`).
pub fn watch_any(read: impl Fn() + 'static, run: impl Fn() + 'static) -> Watch {
    let turn = Cell::new(0u64);
    watch(
        move || {
            read();
            turn.set(turn.get() + 1);
            turn.get()
        },
        move |_| run(),
    )
}

impl<T: Clone + PartialEq + 'static, R: Fn() -> T + 'static, F: Fn(T) + 'static> Watching<Option<T>, R, F> {
    fn read_now(&self) -> T {
        let listener: Listener = self.me.upgrade().expect("a watch reads while it is held");
        tracked(&listener, || (self.read)())
    }
}

impl<T: Clone + PartialEq + 'static, R: Fn() -> T + 'static, F: Fn(T) + 'static> Listen for Watching<Option<T>, R, F> {
    fn notify(&self) {
        if self.queued.replace(true) {
            return;
        }
        let me: Weak<dyn Due> = self.me.clone();
        let queue = move || {
            DUE.with(|due| due.borrow_mut().push(me));
            crate::win::request_frame();
        };
        match &self.window {
            Some(window) => {
                if let Some(window) = window.upgrade() {
                    crate::window::enter(&window, queue);
                }
            }
            None => queue(),
        }
    }

    fn subscriptions(&self) -> Option<&Subscriptions> {
        Some(&self.subscriptions)
    }
}

impl<T: Clone + PartialEq + 'static, R: Fn() -> T + 'static, F: Fn(T) + 'static> Due for Watching<Option<T>, R, F> {
    fn settle(self: Rc<Self>) {
        // Before reading: what `read` or `run` changes itself is looked at again.
        self.queued.set(false);
        let now = self.read_now();
        if self.seen.borrow().as_ref() == Some(&now) {
            return;
        }
        *self.seen.borrow_mut() = Some(now.clone());
        (self.run)(now);
    }
}

impl<T, R, F> Drop for Watching<T, R, F> {
    fn drop(&mut self) {
        self.subscriptions.leave();
    }
}

/// Runs the watches that are due in this window now, instead of before the next frame (React's
/// `flushSync`): for an event handler that is about to change what they would still read. Not
/// from inside a pass.
pub fn settle() {
    for _ in 0..ROUNDS {
        let due = DUE.take();
        if due.is_empty() {
            return;
        }
        for watch in due {
            if let Some(watch) = watch.upgrade() {
                watch.settle();
            }
        }
    }
    if DUE.with(|due| !due.borrow().is_empty()) {
        crate::win::request_frame();
    }
}

/// One wait, which can be taken back: `start` puts a new one in the place of the one before it,
/// as `clearTimeout` and `setTimeout` do together, so a run of calls is one run of the last.
/// Clones are the same timer, and it stops with the last of them.
#[derive(Clone, Default)]
pub struct Timer(Rc<Wait>);

#[derive(Default)]
struct Wait {
    /// The host's id of the wait under way; 0 without one.
    id: Cell<usize>,
    window: RefCell<Option<Weak<State>>>,
}

impl Wait {
    fn stop(&self) {
        let id = self.id.replace(0);
        let window = self.window.take();
        if id == 0 {
            return;
        }
        match window {
            Some(window) => {
                if let Some(window) = window.upgrade() {
                    crate::window::enter(&window, || crate::win::stop(id));
                }
            }
            None => crate::win::stop(id),
        }
    }
}

impl Drop for Wait {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Timer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Runs `f` in `ms`, unless the timer is started again or stopped before.
    pub fn start(&self, ms: u32, f: impl FnOnce() + 'static) {
        self.0.stop();
        let wait = Rc::downgrade(&self.0);
        let id = crate::win::set_timer(ms, move || {
            if let Some(wait) = wait.upgrade() {
                wait.id.set(0);
            }
            f();
        });
        self.hold(id);
    }

    /// Runs `f` every `ms` until the timer is started again or stopped.
    pub fn every(&self, ms: u32, f: impl Fn() + 'static) {
        self.0.stop();
        self.hold(crate::win::every(ms, f));
    }

    pub fn stop(&self) {
        self.0.stop();
    }

    pub fn running(&self) -> bool {
        self.0.id.get() != 0
    }

    fn hold(&self, id: usize) {
        self.0.id.set(id);
        *self.0.window.borrow_mut() = crate::window::current();
    }
}

impl Element {
    /// Holds `held` for as long as this element is in memory: a [`Watch`], a [`Timer`], anything
    /// that ends when it is dropped. What `reactive` returns is only the box it holds now: give
    /// this to an element around it.
    pub fn keep(self, held: impl std::any::Any) -> Element {
        fn one(this: Element, held: Box<dyn std::any::Any>) -> Element {
            this.with_box(|s| s.cold_mut().borrow_mut(|c| &c.kept).push(held));
            this
        }
        one(self, Box::new(held))
    }

    /// [`watch`] for as long as this element is in memory, shown or not.
    pub fn watch<T: Clone + PartialEq + 'static>(self, read: impl Fn() -> T + 'static, run: impl Fn(T) + 'static) -> Element {
        self.keep(watch(read, run))
    }

    /// [`watch_any`] for as long as this element is in memory, shown or not.
    pub fn watch_any(self, read: impl Fn() + 'static, run: impl Fn() + 'static) -> Element {
        self.keep(watch_any(read, run))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{column, signal};

    fn recorded() -> (Rc<RefCell<Vec<i32>>>, impl Fn(i32) + Clone) {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let to = seen.clone();
        (seen, move |v| to.borrow_mut().push(v))
    }

    #[test]
    fn a_watch_runs_once_a_frame_for_a_change_and_not_for_what_was() {
        let (a, b) = (signal(1), signal(10));
        let (seen, note) = recorded();
        let held = watch(move || a.get() + b.get(), note);
        settle();
        assert!(seen.borrow().is_empty());
        a.set(2);
        b.set(20);
        settle();
        assert_eq!(*seen.borrow(), [22], "two changes, one call");
        a.set(3);
        b.set(19);
        settle();
        assert_eq!(*seen.borrow(), [22], "the same sum is no change");
        drop(held);
        a.set(100);
        settle();
        assert_eq!(*seen.borrow(), [22]);
    }

    #[test]
    fn a_watch_may_set_what_others_watch_in_the_same_frame() {
        let (from, to) = (signal(0), signal(0));
        let (seen, note) = recorded();
        let first = watch(move || from.get(), move |v| to.set(v * 2));
        let second = watch(move || to.get(), note);
        from.set(4);
        settle();
        assert_eq!(*seen.borrow(), [8]);
        drop((first, second));
    }

    #[test]
    fn any_change_is_told_without_a_value() {
        let list = signal(vec![1, 2]);
        let hits = Rc::new(Cell::new(0));
        let to = hits.clone();
        let held = watch_any(move || list.with(|_| ()), move || to.set(to.get() + 1));
        list.update(|l| l.push(3));
        list.update(|l| l.push(4));
        settle();
        settle();
        assert_eq!(hits.get(), 1);
        drop(held);
    }

    #[test]
    fn two_that_never_agree_leave_the_frame() {
        let n = signal(0);
        let held = watch(move || n.get(), move |v| n.set(v + 1));
        n.set(1);
        settle();
        assert!(n.get_untracked() >= ROUNDS as i32);
        drop(held);
        settle();
    }

    #[test]
    fn what_an_element_keeps_goes_with_it() {
        let a = signal(1);
        let (seen, note) = recorded();
        let el = column([]).watch(move || a.get(), note);
        a.set(2);
        settle();
        drop(el);
        a.set(3);
        settle();
        assert_eq!(*seen.borrow(), [2]);
        assert_eq!(a.listener_count(), 0);
    }
}
