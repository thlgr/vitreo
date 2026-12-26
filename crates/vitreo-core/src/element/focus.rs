use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use crate::window::Scoped;

use super::input::{EditKind, EditSnapshot, InputNode};

#[derive(Default)]
pub(crate) struct WindowState {
    focus: RefCell<Option<String>>,
    carets: RefCell<HashMap<String, usize>>,
    input_states: RefCell<HashMap<String, SavedInput>>,
    focus_ring: Cell<Option<crate::Signal<Option<String>>>>,
    focus_held: Cell<Option<crate::Signal<Option<String>>>>,
    keyboard_modality: Cell<bool>,
    select_all: RefCell<Option<String>>,
    caret_line: RefCell<Option<(String, usize, usize)>>,
}

pub(super) const FOCUS: Scoped<RefCell<Option<String>>> = Scoped::new(|window| &window.input.focus);
pub(super) const CARETS: Scoped<RefCell<HashMap<String, usize>>> = Scoped::new(|window| &window.input.carets);
pub(super) const INPUT_STATES: Scoped<RefCell<HashMap<String, SavedInput>>> = Scoped::new(|window| &window.input.input_states);
const RING: Scoped<Cell<Option<crate::Signal<Option<String>>>>> = Scoped::new(|window| &window.input.focus_ring);
const HELD: Scoped<Cell<Option<crate::Signal<Option<String>>>>> = Scoped::new(|window| &window.input.focus_held);
const KEYBOARD: Scoped<Cell<bool>> = Scoped::new(|window| &window.input.keyboard_modality);
pub(super) const SELECT_ALL: Scoped<RefCell<Option<String>>> = Scoped::new(|window| &window.input.select_all);
pub(super) const CARET_LINE: Scoped<RefCell<Option<(String, usize, usize)>>> = Scoped::new(|window| &window.input.caret_line);

#[derive(Clone, Default)]
pub(super) struct SavedInput {
    pub(super) value: String,
    pub(super) caret: usize,
    pub(super) sel: Option<usize>,
    pub(super) undo: Vec<EditSnapshot>,
    pub(super) redo: Vec<EditSnapshot>,
    pub(super) hist_kind: EditKind,
    // The revision of the undo and redo stacks saved (`InputNode::hist`).
    pub(super) hist: u64,
}

thread_local! {
    static HIST: Cell<u64> = const { Cell::new(0) };
}

pub(super) fn new_hist() -> u64 {
    HIST.with(|n| {
        n.set(n.get() + 1);
        n.get()
    })
}

/// Gives the keyboard focus to the input or `.focusable` element with this key. One that is not
/// shown yet, in a dialog that opens or a list that loads, gets it when it is, within a second
/// and unless the focus went elsewhere since. One behind a `modal` does not take it.
pub fn focus(key: &str) {
    crate::engine::stop_waiting_for_focus();
    crate::engine::stir_kept_twice();
    let left = FOCUS.with(|f| f.borrow_mut().replace(key.to_string()));
    if left.as_deref() != Some(key) {
        // The caret leaves one input and shows in the other now, not at its next blink.
        let keys = [left.unwrap_or_default(), key.to_string()];
        crate::win::defer(move || crate::engine::repaint_inputs(&[&keys[0], &keys[1]]));
    }
    CARETS.with(|c| {
        c.borrow_mut().entry(key.to_string()).or_insert(usize::MAX);
    });
    refresh_ring();
}

pub fn blur() {
    crate::engine::stop_waiting_for_focus();
    crate::engine::stir_kept_twice();
    if let Some(left) = FOCUS.with(|f| f.borrow_mut().take()) {
        crate::win::defer(move || crate::engine::repaint_inputs(&[&left]));
    }
    refresh_ring();
}

/// The focus key whose element draws its focus ring now (CSS `:focus-visible`): the focused
/// element while the last input came from the keyboard, `None` after a pointer press.
/// Read it in the ring's property closure: `.border(1, move || if ring.get().as_deref() == Some("k") { .. })`.
pub fn focus_ring() -> crate::Signal<Option<String>> {
    RING.with(|r| match r.get() {
        Some(ring) => ring,
        None => {
            let ring = crate::signal(if KEYBOARD.get() { focus_key() } else { None });
            r.set(Some(ring));
            ring
        }
    })
}

/// The focus key that has the keyboard focus now, as a signal (CSS `:focus` / `:focus-within`
/// for whoever holds that key): read it in a property closure of the element that shows it.
pub fn focus_signal() -> crate::Signal<Option<String>> {
    HELD.with(|h| match h.get() {
        Some(held) => held,
        None => {
            let held = crate::signal(focus_key());
            h.set(Some(held));
            held
        }
    })
}

fn refresh_ring() {
    if let Some(held) = HELD.with(Cell::get) {
        let now = focus_key();
        if held.get_untracked() != now {
            held.set(now);
        }
    }
    let Some(ring) = RING.with(Cell::get) else { return };
    let now = if KEYBOARD.get() { focus_key() } else { None };
    if ring.get_untracked() != now {
        ring.set(now);
    }
}

pub(crate) fn note_modality(keyboard: bool) {
    if KEYBOARD.replace(keyboard) != keyboard {
        refresh_ring();
        if let Some(key) = focus_key() {
            crate::win::defer(move || crate::engine::repaint_inputs(&[&key]));
        }
    }
}

pub(crate) fn by_keyboard() -> bool {
    KEYBOARD.get()
}

/// Whether what has this focus key shows it now (see `focus_ring`).
pub(crate) fn ringed(key: &str) -> bool {
    KEYBOARD.get() && focused(key)
}

/// Moves the focus to the next (or, `backward`, the previous) element that takes it, in tree
/// order, inside the topmost modal; wraps around. False when nothing takes the focus.
pub fn focus_next(backward: bool) -> bool {
    crate::engine::focus_next(backward)
}

/// Whether Tab and Shift+Tab that no handler took move the focus (`focus_next`). Off by default.
pub fn set_tab_focus(on: bool) {
    crate::engine::set_tab_focus(on);
}

/// Drops what is kept of an input for when it is shown again: its text and what can be undone.
pub fn forget_input(key: &str) {
    INPUT_STATES.with(|m| drop(m.borrow_mut().remove(key)));
}

pub fn focused(key: &str) -> bool {
    FOCUS.with(|f| f.borrow().as_deref() == Some(key))
}

pub fn set_caret(key: &str, n: usize) {
    crate::engine::stir_kept_twice();
    CARETS.with(|c| {
        c.borrow_mut().insert(key.to_string(), n);
    });
}

/// Selects all the text of the input `key` (the DOM's `input.select()`), once it is on screen.
pub fn select_all(key: &str) {
    set_caret(key, usize::MAX);
    SELECT_ALL.with(|s| *s.borrow_mut() = Some(key.to_string()));
    let key = key.to_string();
    crate::win::defer(move || crate::engine::repaint_inputs(&[&key]));
}

pub fn caret_of(key: &str) -> Option<usize> {
    CARETS.with(|c| c.borrow().get(key).copied())
}

/// Replaces the characters `range` of the input `key` on screen, as typing there would: Undo
/// takes it back. `ends` is the selection left, its far end the caret. Called from `on_change`
/// it is part of the edit being made. False when the input is not on screen.
pub fn replace_in(key: &str, range: (usize, usize), with: &str, ends: (usize, usize)) -> bool {
    on_input(key, |node| node.replace_with(range, with, ends, !node.changing.get())).is_some()
}

/// The two ends of what is selected in the input `key` on screen, in order; the caret twice when
/// nothing is.
pub fn selection_of(key: &str) -> Option<(usize, usize)> {
    on_input(key, |node| {
        let caret = node.clamp_caret(node.caret.get());
        node.sel_range().unwrap_or((caret, caret))
    })
}

fn on_input<R>(key: &str, f: impl FnOnce(&InputNode) -> R) -> Option<R> {
    let root = crate::win::root()?;
    let leaf = crate::engine::leaf_with_key(&root, key)?;
    leaf.state.as_any().downcast_ref::<InputNode>().map(f)
}

/// The visual line the caret of the focused input `key` is on, and how many it has, as last drawn.
pub fn caret_line(key: &str) -> Option<(usize, usize)> {
    CARET_LINE.with(|l| l.borrow().as_ref().filter(|(k, ..)| k == key).map(|(_, line, lines)| (*line, *lines)))
}

pub fn focus_key() -> Option<String> {
    FOCUS.with(|f| f.borrow().clone())
}

/// Whether the focus is in an input, or a leaf of the app's that takes text, and not only on a
/// button or a row: what a shortcut of a single character asks before it takes the key.
pub fn typing() -> bool {
    focus_key().is_some_and(|key| crate::engine::reachable(&key))
}
