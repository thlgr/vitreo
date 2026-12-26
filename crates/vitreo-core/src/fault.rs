//! Panics in what the app runs in here (handlers, bindings, views). With a hook set by
//! [`on_panic`] the window goes on and the hook says what to show; without one a panic ends the
//! program as ever. Part of a page can stand apart with [`guarded`].

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::rc::Rc;

use crate::element::Element;

type Hook = Rc<dyn Fn(&str, &str)>;

// Panics with no whole frame between them: the page the hook shows fails too.
const STRIKES: u32 = 4;

thread_local! {
    static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
    static PLACE: RefCell<String> = const { RefCell::new(String::new()) };
    static LISTENING: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<u32> = const { Cell::new(0) };
    // What the child of a `guarded` element failed with, until its closure runs again.
    static FAILED: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Calls `f` with the message and the place (`file:line`) of a panic in a handler, a timer, an
/// update or a paint of this thread, and goes on: the window is laid out and painted afresh.
/// Needs `panic = "unwind"`. Panics that follow each other without a whole frame still end it.
pub fn on_panic(f: impl Fn(&str, &str) + 'static) {
    listen();
    HOOK.with(|hook| *hook.borrow_mut() = Some(Rc::new(f)));
}

/// Notes where panics of this thread happen; what was told of them before still is.
fn listen() {
    if LISTENING.replace(true) {
        return;
    }
    let before = std::panic::take_hook();
    let here = std::thread::current().id();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().id() == here {
            let place = info.location().map(|at| format!("{}:{}", at.file(), at.line())).unwrap_or_default();
            PLACE.with(|p| *p.borrow_mut() = place);
        }
        before(info);
    }));
}

fn said(payload: &(dyn Any + Send)) -> String {
    let text = payload.downcast_ref::<&str>().map(|s| s.to_string());
    text.or_else(|| payload.downcast_ref::<String>().cloned()).unwrap_or_default()
}

/// Runs `f`; `None` when it panicked and the hook was told.
pub(crate) fn caught<R>(f: impl FnOnce() -> R) -> Option<R> {
    let Some(hook) = HOOK.with(|hook| hook.borrow().clone()) else { return Some(f()) };
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(value) => Some(value),
        Err(payload) => {
            COUNT.set(COUNT.get() + 1);
            if COUNT.get() >= STRIKES {
                resume_unwind(payload);
            }
            crate::win::recover();
            let place = PLACE.with(|p| p.borrow().clone());
            hook(&said(&*payload), &place);
            None
        }
    }
}

/// A whole frame went through.
pub(crate) fn settled() {
    COUNT.set(0);
}

/// `f`, or what it panicked with.
pub(crate) fn attempt<R>(f: impl FnOnce() -> R) -> Result<R, String> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|payload| said(&*payload))
}

pub(crate) fn fail(message: String) {
    FAILED.with(|failed| *failed.borrow_mut() = Some(message));
}

/// `view()`, or `fallback(message)` once building it or updating anything in it panics (React's
/// error boundary). It is tried again when `key()` changes; what `view` itself reads builds it
/// again too, as in `reactive`. Laying out and painting are not covered. Needs `panic = "unwind"`.
pub fn guarded<K: PartialEq + 'static>(
    mut key: impl FnMut() -> K + 'static,
    mut view: impl FnMut() -> Element + 'static,
    fallback: impl Fn(&str) -> Element + 'static,
) -> Element {
    let mut broken: Option<(K, String)> = None;
    let el = Element::reactive(move || {
        let key = key();
        if let Some(message) = FAILED.with(|failed| failed.borrow_mut().take()) {
            broken = Some((key, message));
        } else if broken.as_ref().is_none_or(|(at, _)| *at != key) {
            match attempt(&mut view) {
                Ok(el) => {
                    broken = None;
                    return el;
                }
                Err(message) => broken = Some((key, message)),
            }
        }
        fallback(broken.as_ref().map_or("", |(_, message)| message))
    });
    if let Element::Reactive(node) = &el {
        node.guard.set(true);
    }
    el
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{label, signal};

    fn shown(el: &Element) -> String {
        let Element::Reactive(n) = el else { panic!("guarded is a reactive element") };
        let inner = n.inner.borrow().clone();
        let Element::Leaf(leaf) = &inner else { return String::new() };
        let text = crate::select::try_text(leaf).map(|t| t.sel_text(&leaf.box_, 0, usize::MAX));
        text.unwrap_or_default()
    }

    #[test]
    fn a_part_that_fails_shows_its_fallback_until_its_key_changes() {
        let (key, bad) = (signal(1), signal(true));
        let el = guarded(
            move || key.get(),
            move || {
                assert!(!bad.get_untracked(), "broken");
                label("fine")
            },
            |message| label(format!("failed: {message}")),
        );
        assert_eq!(shown(&el), "failed: broken");
        bad.set(false);
        key.set(2);
        crate::engine::update_for_test(&el);
        assert_eq!(shown(&el), "fine");
    }

    #[test]
    fn a_failed_update_inside_is_kept_to_the_part_it_is_in() {
        let bad = signal(false);
        let el = guarded(
            || (),
            move || crate::text(move || {
                assert!(!bad.get(), "late");
                "fine".to_string()
            }),
            |message| label(format!("failed: {message}")),
        );
        let root = crate::column([el.clone(), label("beside")]);
        crate::engine::update_for_test(&root);
        assert_eq!(shown(&el), "fine");
        bad.set(true);
        crate::engine::update_for_test(&root);
        assert_eq!(shown(&el), "failed: late");
    }

    #[test]
    fn a_caught_panic_is_told_and_the_rest_goes_on() {
        let told = Rc::new(RefCell::new(Vec::new()));
        assert_eq!(caught(|| 1), Some(1));
        let to = told.clone();
        on_panic(move |message, place| to.borrow_mut().push((message.to_string(), place.contains("fault.rs:"))));
        assert_eq!(caught(|| -> i32 { panic!("no {}", 5) }), None);
        assert_eq!(caught(|| 2), Some(2));
        settled();
        assert_eq!(*told.borrow(), [("no 5".to_string(), true)]);
        HOOK.with(|h| *h.borrow_mut() = None);
    }
}
