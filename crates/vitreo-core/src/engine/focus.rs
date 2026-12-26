use std::rc::{Rc, Weak};
use std::time::Duration;
use crate::clock::Instant;

use crate::damage;
use crate::element::{self, ContainerNode, Element, Rect};
use crate::leaf::{Leaf, LeafNode};
use crate::win;

use super::paint::{repaint_damage, repaint_rects};
use super::pointer::no_click;
use super::{
    id_of, root_bg, stacked, ModalFocusCache, Registry, WaitingFocus, EPOCH, FOCUSABLE, FOCUSED,
    FOCUS_NAMES, FULL, GLOBAL_CHAR, GLOBAL_KEY, GLOBAL_KEY_UP, HAS_FOCUSABLE, IME_RECT,
    KEY_CAPTURE, MODALS, MODAL_FOCUS, OPEN_MODALS, SETTLED_FOCUS, TAB_FOCUS, WAITING_FOCUS,
    WINDOW_KEYS,
};

pub(super) fn repaint_focus(root: &Element, before: Option<String>, after: Option<String>) {
    let mut dmg = damage::Damage::new();
    repaint_focus_damage(root, &before, &after, &mut dmg);
    repaint_damage(root, root_bg(root), &dmg);
}

pub(super) fn repaint_focus_damage(root: &Element, before: &Option<String>, after: &Option<String>, dmg: &mut damage::Damage) {
    if !tree_unlinked() {
        FOCUSABLE.with(|r| r.for_each_live(|leaf| {
            if let Some(key) = leaf.state.focus_key() {
                if (before.as_deref() == Some(key) || after.as_deref() == Some(key))
                    && shown_under(&leaf.box_.link, root)
                {
                    dmg.add(leaf.box_.rect.get());
                }
            }
        }));
        return;
    }
    repaint_focus_walk(root, before, after, dmg);
}

pub(super) fn repaint_focus_walk(el: &Element, before: &Option<String>, after: &Option<String>, dmg: &mut damage::Damage) {
    match el {
        Element::Leaf(leaf) => {
            if let Some(key) = leaf.state.focus_key() {
                if before.as_deref() == Some(key) || after.as_deref() == Some(key) {
                    dmg.add(leaf.box_.rect.get());
                }
            }
        }
        Element::Container(c) => {
            for child in c.children.borrow().iter() {
                repaint_focus_walk(child, before, after, dmg);
            }
        }
        Element::Show(n) => {
            if n.value.get() {
                repaint_focus_walk(&n.inner, before, after, dmg);
            }
        }
        Element::Reactive(n) => repaint_focus_walk(&n.inner.borrow(), before, after, dmg),
    }
}

/// True if `key` lives inside the topmost open modal (or no modal is open).
pub(super) fn focus_in_modal(root: &Element, key: &str) -> bool {
    let epoch = EPOCH.get();
    let known = MODAL_FOCUS.with(|m| match &*m.borrow() {
        Some(cached) if cached.epoch == epoch && cached.key == key => Some(cached.answer),
        _ => None,
    });
    if let Some(answer) = known { return answer; }
    let answer = if tree_unlinked() { focus_in_modal_walk(root, key) } else { focus_over_modals(root, key) };
    MODAL_FOCUS.with(|m| *m.borrow_mut() = Some(ModalFocusCache { key: key.to_string(), epoch, answer }));
    answer
}

pub(super) struct OpenModal {
    node: Weak<ContainerNode>,
    took_from: Option<String>,
}

pub(super) const FOCUS_WAIT: Duration = Duration::from_secs(1);

/// `Element::modal` changed for `c`, which may be in the tree since before it was one.
pub(crate) fn modal_changed(c: &Rc<ContainerNode>) {
    MODALS.with(|list| list.add(c));
    EPOCH.set(EPOCH.get() + 1);
}

/// `el` was disabled, or is in use again.
pub(crate) fn disabled_changed(el: &Element, off: bool) {
    fn holds(el: &Element, key: &str) -> bool {
        match el {
            Element::Show(n) => holds(&n.inner, key),
            Element::Reactive(n) => holds(&n.inner.borrow(), key),
            Element::Container(c) => {
                c.focusable.borrow().as_deref() == Some(key) || c.children.borrow().iter().any(|child| holds(child, key))
            }
            Element::Leaf(leaf) => {
                leaf.state.focus_key() == Some(key) || leaf.box_.focusable.borrow().as_deref() == Some(key)
            }
        }
    }
    EPOCH.set(EPOCH.get() + 1);
    if let Some(key) = element::focus_key().filter(|key| off && holds(el, key)) {
        win::defer(move || if element::focused(&key) { element::blur() });
    }
}

pub(crate) fn stop_waiting_for_focus() {
    WAITING_FOCUS.with(|waiting| *waiting.borrow_mut() = None);
}

pub(super) fn shown_modals(root: &Element) -> Vec<Rc<ContainerNode>> {
    let mut modals = MODALS.with(Registry::live);
    modals.retain(|c| c.modal.get() && c.shown.get() && (Element::Container(c.clone()).same(root) || shown_under(&c.box_.link, root)));
    modals
}

pub(super) fn settle_focus(root: &Element, structural: bool) {
    let (now, before) = (element::focus_key(), SETTLED_FOCUS.with(|settled| settled.borrow().clone()));
    let waits = WAITING_FOCUS.with(|waiting| waiting.borrow().is_some());
    if !structural && now == before && !waits { return; }
    let closed = if structural { note_modals(root, &before) } else { Vec::new() };
    let may = |key: &String| focus_in_modal(root, key);
    let stays = |key: &String| {
        may(key) && !closed.iter().any(|modal| modal.node.upgrade().is_some_and(|c| focus_place(&Element::Container(c), key).is_some()))
    };
    if now.as_ref().is_some_and(stays) {
        stop_waiting_for_focus();
        return settled_on(now);
    }
    if let Some(key) = &now {
        let asked = before.as_ref() != Some(key);
        // What a modal covers does not take the focus, which stays where it was (HTML `inert`).
        let covered = asked && !may(key) && focus_place(root, key).is_some();
        if let Some(before) = before.filter(|before| covered && may(before)) {
            return element::focus(&before);
        }
        element::blur();
        if asked && !covered && !may(key) {
            WAITING_FOCUS.with(|waiting| {
                *waiting.borrow_mut() = Some(WaitingFocus { key: key.clone(), since: Instant::now() });
            });
        }
    }
    let back = closed.iter().rev().filter_map(|modal| modal.took_from.clone()).find(may);
    let waiting = WAITING_FOCUS.with(|waiting| waiting.borrow().clone()).filter(|w| w.since.elapsed() < FOCUS_WAIT);
    let next = match waiting {
        Some(w) if may(&w.key) => Some(w.key),
        // The modal that opens around it, if one does, gives the focus back to what had it last.
        Some(_) => {
            if back.is_some() { settled_on(back); }
            return;
        }
        None => back,
    };
    stop_waiting_for_focus();
    if let Some(key) = &next { element::focus(key); }
    settled_on(next);
}

pub(super) fn settled_on(key: Option<String>) {
    SETTLED_FOCUS.with(|settled| *settled.borrow_mut() = key);
}

pub(super) fn note_modals(root: &Element, before: &Option<String>) -> Vec<OpenModal> {
    let shown = shown_modals(root);
    let is = |modal: &OpenModal, c: &Rc<ContainerNode>| std::ptr::eq(modal.node.as_ptr(), Rc::as_ptr(c));
    let known = OPEN_MODALS.take();
    let (mut open, closed): (Vec<_>, Vec<_>) = known.into_iter().partition(|modal| shown.iter().any(|c| is(modal, c)));
    // One that opens as another closes takes over what that one would have given back.
    let mut from = before.clone();
    for modal in closed.iter().rev() {
        let held = |key: &String| {
            !focus_in_modal(root, key) || modal.node.upgrade().is_some_and(|c| focus_place(&Element::Container(c), key).is_some())
        };
        if from.as_ref().is_some_and(held) { from = modal.took_from.clone(); }
    }
    for c in &shown {
        if open.iter().any(|modal| is(modal, c)) { continue; }
        let took_from = from.clone().filter(|_| !c.keeps_focus.get());
        open.push(OpenModal { node: Rc::downgrade(c), took_from });
    }
    OPEN_MODALS.with(|known| *known.borrow_mut() = open);
    closed
}

/// Registries and parent links are incomplete until the pending whole-tree pass runs.
pub(super) fn tree_unlinked() -> bool {
    FULL.get()
}

pub(super) fn focus_over_modals(root: &Element, key: &str) -> bool {
    // Boxes made `.focusable` are in no registry.
    let Some(leaf) = focused_leaf(root, key) else { return HAS_FOCUSABLE.get() && focus_in_modal_walk(root, key) };
    let mut chain = vec![Rc::as_ptr(&leaf) as *const () as usize];
    let mut parent = leaf.box_.link.parent();
    while let Some(node) = parent {
        chain.push(id_of(&node));
        parent = node.link().parent();
    }
    shown_modals(root).into_iter().all(|modal| !painted_after(&Element::Container(modal), &chain))
}

/// True if `el` paints after the node described by ancestor `chain` (node first, root last).
pub(super) fn painted_after(el: &Element, chain: &[usize]) -> bool {
    let mut below = el.clone();
    loop {
        if chain.contains(&id_of(&below)) { return false; }
        let Some(holder) = below.link().parent() else { return false };
        let Some(at) = chain.iter().position(|id| *id == id_of(&holder)) else {
            below = holder;
            continue;
        };
        // Inside it.
        if at == 0 { return true; }
        let Element::Container(c) = &holder else { return false };
        let other = chain[at - 1];
        let children = c.children.borrow();
        let place = |id: usize| {
            children.iter().position(|child| id_of(child) == id).map(|index| {
                let child = &children[index];
                (child.with_box(|s| s.z_index.get()), child.abs().is_some(), index)
            })
        };
        return match (place(id_of(&below)), place(other)) {
            (Some(mine), Some(theirs)) => mine > theirs,
            _ => false,
        };
    }
}

pub(super) fn focus_in_modal_walk(root: &Element, key: &str) -> bool {
    focus_place(root, key) == Some(true)
}

/// Whether no modal in `root` covers the shown element with this focus key; `None` without one.
pub(super) fn focus_place(root: &Element, key: &str) -> Option<bool> {
    fn walk(el: &Element, key: &str, total: &mut usize, found: &mut Option<usize>) {
        if el.box_style().is_some_and(|s| s.disabled.get()) {
            return;
        }
        match el {
            Element::Container(c) => {
                if !c.shown.get() {
                    return;
                }
                if c.modal.get() {
                    *total += 1;
                }
                if found.is_none() && c.focusable.borrow().as_deref() == Some(key) {
                    *found = Some(*total);
                }
                for child in stacked(c, &c.children.borrow()) {
                    walk(child, key, total, found);
                }
            }
            Element::Show(n) => {
                if n.value.get() {
                    walk(&n.inner, key, total, found);
                }
            }
            Element::Reactive(n) => walk(&n.inner.borrow(), key, total, found),
            Element::Leaf(leaf) => {
                let boxed = || leaf.box_.shown.get() && leaf.box_.focusable.borrow().as_deref() == Some(key);
                if found.is_none() && (leaf.state.focus_key() == Some(key) || boxed()) {
                    *found = Some(*total);
                }
            }
        }
    }
    let mut total = 0usize;
    let mut found: Option<usize> = None;
    walk(root, key, &mut total, &mut found);
    found.map(|at| at == total)
}

pub(super) fn find_focused(el: &Element, key: &str) -> Option<Rc<LeafNode<dyn Leaf>>> {
    match el {
        Element::Leaf(leaf) => (leaf.state.focus_key() == Some(key)).then(|| leaf.clone()),
        Element::Container(c) => {
            for child in c.children.borrow().iter() {
                if let Some(n) = find_focused(child, key) {
                    return Some(n);
                }
            }
            None
        }
        Element::Show(n) => {
            if n.value.get() {
                find_focused(&n.inner, key)
            } else {
                None
            }
        }
        Element::Reactive(n) => find_focused(&n.inner.borrow(), key),
    }
}

pub(super) fn focused_leaf(root: &Element, key: &str) -> Option<Rc<LeafNode<dyn Leaf>>> {
    leaf_named(root, key).filter(|leaf| !Element::Leaf(leaf.clone()).is_disabled())
}

fn leaf_named(root: &Element, key: &str) -> Option<Rc<LeafNode<dyn Leaf>>> {
    let known = FOCUSED.with(|f| f.borrow().as_ref().and_then(Weak::upgrade));
    if let Some(leaf) = known {
        if leaf.state.focus_key() == Some(key) && shown_under(&leaf.box_.link, root) {
            return Some(leaf);
        }
    }
    let found = if tree_unlinked() {
        find_focused(root, key)
    } else {
        FOCUSABLE.with(Registry::live).into_iter().find(|leaf| {
            leaf.state.focus_key() == Some(key) && shown_under(&leaf.box_.link, root)
        })
    };
    FOCUSED.with(|f| *f.borrow_mut() = found.as_ref().map(Rc::downgrade));
    found
}

pub(crate) fn leaf_with_key(root: &Element, key: &str) -> Option<Rc<LeafNode<dyn Leaf>>> {
    if element::focused(key) {
        return focused_leaf(root, key);
    }
    let shown = |leaf: &Rc<LeafNode<dyn Leaf>>| leaf.state.focus_key() == Some(key) && shown_under(&leaf.box_.link, root);
    FOCUSABLE.with(Registry::live).into_iter().find(shown)
}

pub(crate) fn repaint_inputs(keys: &[&str]) {
    let Some(root) = win::root() else { return };
    let named = |key: &&str| focused_leaf(&root, key).map(Element::Leaf).or_else(|| {
        let known = names_focusable(key).then(|| focus_layers(&root).0);
        known?.into_iter().find(|(k, ..)| **k == **key).map(|(_, _, el, _)| el)
    });
    let rects: Vec<Rect> = keys.iter().filter_map(named).map(|el| el.rect()).collect();
    if !rects.is_empty() {
        repaint_rects(&rects);
    }
}

pub(super) fn shown_under(link: &element::Link, root: &Element) -> bool {
    depth_under(link, root).is_some()
}

pub(super) fn depth_under(link: &element::Link, root: &Element) -> Option<usize> {
    let mut parent = link.parent();
    let mut depth = 0;
    while let Some(node) = parent {
        depth += 1;
        match &node {
            Element::Show(n) if !n.value.get() => return None,
            Element::Container(c) if !c.shown.get() => return None,
            _ => {}
        }
        if node.same(root) { return Some(depth); }
        parent = node.link().parent();
    }
    None
}

pub fn char_input(c: char) -> bool {
    if c.is_control() {
        return false;
    }
    let nobody = || GLOBAL_CHAR.with(|g| g.borrow().as_ref().is_some_and(|f| f(c)));
    let Some(key) = element::focus_key() else { return nobody() };
    let Some(root) = win::root() else { return false };
    if !focus_in_modal(&root, &key) {
        return false;
    }
    let Some(leaf) = focused_leaf(&root, &key) else { return nobody() };
    crate::popup::set_event_rect(leaf.box_.rect.get());
    leaf.state.on_char(&leaf.box_, c)
}

/// Whether the input with this focus key is shown and nothing modal covers it.
pub fn reachable(key: &str) -> bool {
    win::root().is_some_and(|root| focused_leaf(&root, key).is_some() && focus_in_modal(&root, key))
}

/// Takes the characters typed while no input has the focus; `false` leaves one unused.
pub fn set_global_char(f: impl Fn(char) -> bool + 'static) {
    GLOBAL_CHAR.with(|g| *g.borrow_mut() = Some(Box::new(f)));
}

pub fn set_global_key(f: impl Fn(u32) -> bool + 'static) {
    GLOBAL_KEY.with(|g| *g.borrow_mut() = Some(Box::new(f)));
}

/// Hears every key before the focused element and everyone else (DOM `keydown` on the window with
/// `capture`); true takes it.
pub fn set_key_capture(f: impl Fn(u32) -> bool + 'static) {
    KEY_CAPTURE.with(|g| *g.borrow_mut() = Some(Box::new(f)));
}

/// Hears every key let go of while the window has the keyboard (DOM `keyup`); true takes it.
pub fn set_global_key_up(f: impl Fn(u32) -> bool + 'static) {
    GLOBAL_KEY_UP.with(|g| *g.borrow_mut() = Some(Box::new(f)));
}

pub(crate) fn key_up(vk: u32) -> bool {
    GLOBAL_KEY_UP.with(|g| g.borrow().as_ref().is_some_and(|f| f(vk)))
}

/// Provides an override IME anchor rect (e.g. for custom text views); returning `None` falls back to the focused input.
pub fn set_ime_rect(f: impl Fn() -> Option<Rect> + 'static) {
    IME_RECT.with(|g| *g.borrow_mut() = Some(Box::new(f)));
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn ime_rect() -> Option<Rect> {
    IME_RECT.with(|g| g.borrow().as_ref().and_then(|f| f())).or_else(|| {
        let leaf = focused_leaf(&win::root()?, &element::focus_key()?)?;
        let input = leaf.state.as_any().downcast_ref::<element::InputNode>()?;
        Some(input.caret_rect(&leaf.box_))
    })
}

pub fn key(vk: u32, ctrl: bool, shift: bool) -> bool {
    element::note_modality(true);
    no_click();
    if key_unfocused(vk, ctrl, shift) || (menu_key(vk, ctrl, shift) && focus_menu()) {
        return true;
    }
    vk == 0x09 && !ctrl && TAB_FOCUS.get() && focus_next(shift)
}

/// The Menu key, or Shift+F10.
pub(super) fn menu_key(vk: u32, ctrl: bool, shift: bool) -> bool {
    vk == 0x5D || (vk == 0x79 && shift && !ctrl)
}

pub(super) fn focus_menu() -> bool {
    let (Some(key), Some(root)) = (element::focus_key(), win::root()) else { return false };
    if !focus_in_modal(&root, &key) {
        return false;
    }
    let el = focusable_element(&root, &key).or_else(|| focused_leaf(&root, &key).map(Element::Leaf));
    el.is_some_and(menu_of)
}

pub(super) fn menu_of(el: Element) -> bool {
    let mut next = Some(el);
    while let Some(node) = next {
        if let Some(menu) = node.box_style().filter(|s| s.has_cold()).map(|s| s.on_context_menu.borrow()) {
            if let Some(open) = menu.as_ref() {
                let r = node.rect();
                crate::popup::set_event_rect(r);
                open(r.x, r.y + r.h);
                return true;
            }
        }
        next = node.link().parent();
    }
    false
}

pub(super) fn key_unfocused(vk: u32, ctrl: bool, shift: bool) -> bool {
    if KEY_CAPTURE.with(|g| g.borrow().as_ref().is_some_and(|f| f(vk))) || (ctrl && crate::select::key(vk)) {
        return true;
    }
    // Non-input focused elements bubble keys before window/global handlers (like DOM keydown).
    if HAS_FOCUSABLE.get() {
        if let (Some(key), Some(root)) = (element::focus_key(), win::root()) {
            if let Some(el) = focusable_element(&root, &key) {
                if takes_key(&el, vk, ctrl, shift) || press_key(&el, vk, ctrl) || bubble_key(el.link().parent(), vk, ctrl, shift) {
                    return true;
                }
            }
        }
    }
    if window_keys(vk) {
        return true;
    }
    let handled = GLOBAL_KEY.with(|g| {
        let mut slot = g.borrow_mut();
        match slot.as_mut() {
            Some(f) => f(vk),
            None => false,
        }
    });
    if handled {
        return true;
    }
    let Some(key) = element::focus_key() else { return false };
    let Some(root) = win::root() else { return false };
    if !focus_in_modal(&root, &key) {
        return false;
    }
    let Some(leaf) = focused_leaf(&root, &key) else { return false };
    crate::popup::set_event_rect(leaf.box_.rect.get());
    leaf.state.on_key(&leaf.box_, vk, ctrl, shift)
        || (HAS_FOCUSABLE.get() && bubble_key(Some(Element::Leaf(leaf)), vk, ctrl, shift))
}

/// Weak set of live `.focusable()` keys to skip tree walks when focus is on an input.
pub(super) struct FocusNames {
    keys: Vec<Weak<str>>,
    sweep_at: usize,
}

impl Default for FocusNames {
    fn default() -> Self {
        Self { keys: Vec::new(), sweep_at: 64 }
    }
}

pub(crate) fn note_focusable() {
    HAS_FOCUSABLE.set(true);
}

pub(crate) fn name_focusable(key: &Rc<str>) {
    note_focusable();
    FOCUS_NAMES.with(|names| {
        let mut names = names.borrow_mut();
        if names.keys.len() >= names.sweep_at {
            names.keys.retain(|key| key.strong_count() > 0);
            names.sweep_at = (names.keys.len() * 2).max(64);
        }
        names.keys.push(Rc::downgrade(key));
    });
}

pub(super) fn names_focusable(key: &str) -> bool {
    FOCUS_NAMES.with(|names| names.borrow().keys.iter().any(|name| name.upgrade().is_some_and(|name| *name == *key)))
}

pub(crate) fn set_tab_focus(on: bool) {
    TAB_FOCUS.set(on);
}

pub(super) fn bubble_key(mut el: Option<Element>, vk: u32, ctrl: bool, shift: bool) -> bool {
    while let Some(node) = el {
        if takes_key(&node, vk, ctrl, shift) {
            return true;
        }
        el = node.link().parent();
    }
    false
}

pub(super) fn takes_key(el: &Element, vk: u32, ctrl: bool, shift: bool) -> bool {
    el.box_style().is_some_and(|s| {
        s.on_key.borrow().as_ref().is_some_and(|f| {
            crate::popup::set_event_rect(s.rect.get());
            f(vk, ctrl, shift)
        })
    })
}

pub(super) fn press_key(el: &Element, vk: u32, ctrl: bool) -> bool {
    if ctrl || win::alt_down() || !matches!(vk, crate::key::ENTER | crate::key::SPACE) {
        return false;
    }
    el.press()
}

pub(crate) struct WindowKey {
    pub(super) f: Box<dyn Fn(u32) -> bool>,
    pub(super) at: element::WeakElement,
}

pub(crate) fn add_window_key(el: &Element, f: Box<dyn Fn(u32) -> bool>) -> Rc<WindowKey> {
    let key = Rc::new(WindowKey { f, at: el.downgrade() });
    WINDOW_KEYS.with(|all| all.add(&key));
    key
}

pub(super) fn window_keys(vk: u32) -> bool {
    if WINDOW_KEYS.with(Registry::is_empty) {
        return false;
    }
    let Some(root) = win::root() else { return false };
    for key in window_keys_in(&root) {
        if (key.f)(vk) {
            return true;
        }
    }
    false
}

pub(super) fn window_keys_in(root: &Element) -> Vec<Rc<WindowKey>> {
    let chain_of = |el: &Element| {
        let mut chain = vec![id_of(el)];
        let mut parent = el.link().parent();
        while let Some(node) = parent {
            chain.push(id_of(&node));
            parent = node.link().parent();
        }
        chain
    };
    let shown = |el: &Element| !el.hidden() && (el.same(root) || shown_under(el.link(), root));
    let modals: Vec<Element> = shown_modals(root).into_iter().map(Element::Container).collect();
    let mut found: Vec<(Vec<usize>, Rc<WindowKey>)> = Vec::new();
    for key in WINDOW_KEYS.with(Registry::live) {
        let Some(el) = key.at.upgrade().filter(shown) else { continue };
        let chain = chain_of(&el);
        if modals.iter().any(|modal| painted_after(modal, &chain)) {
            continue;
        }
        // Before the first one that it paints over; one element's own handlers, the last first.
        let at = found.iter().position(|(other, _)| other[0] == chain[0] || painted_after(&el, other));
        found.insert(at.unwrap_or(found.len()), (chain, key));
    }
    found.into_iter().map(|(_, key)| key).collect()
}

/// Returns `(key, is_input)` for an input or `.focusable()` element.
pub(crate) fn focus_key_of(el: &Element) -> Option<(Rc<str>, bool)> {
    match el {
        _ if el.box_style().is_some_and(|s| s.disabled.get()) => None,
        Element::Leaf(leaf) => match leaf.state.focus_key() {
            Some(key) => Some((Rc::from(key), true)),
            None => leaf.box_.focusable.borrow().clone().map(|k| (k, false)),
        },
        Element::Container(c) => c.focusable.borrow().clone().map(|k| (k, false)),
        _ => None,
    }
}

/// What takes the focus, each with the modal layer it is on, and how many of those there are.
fn focus_layers(root: &Element) -> (Vec<(Rc<str>, bool, Element, usize)>, usize) {
    fn walk(el: &Element, total: &mut usize, out: &mut Vec<(Rc<str>, bool, Element, usize)>) {
        if el.box_style().is_some_and(|s| s.disabled.get()) {
            return;
        }
        match el {
            Element::Container(c) => {
                if !c.shown.get() {
                    return;
                }
                if c.modal.get() {
                    *total += 1;
                }
                if let Some((key, input)) = focus_key_of(el) {
                    out.push((key, input, el.clone(), *total));
                }
                for child in stacked(c, &c.children.borrow()) {
                    walk(child, total, out);
                }
            }
            Element::Show(n) => {
                if n.value.get() {
                    walk(&n.inner, total, out);
                }
            }
            Element::Reactive(n) => walk(&n.inner.borrow(), total, out),
            Element::Leaf(leaf) => {
                if leaf.box_.shown.get() {
                    if let Some((key, input)) = focus_key_of(el) {
                        out.push((key, input, el.clone(), *total));
                    }
                }
            }
        }
    }
    let (mut total, mut all) = (0, Vec::new());
    walk(root, &mut total, &mut all);
    (all, total)
}

pub(super) fn focus_order(root: &Element) -> Vec<(Rc<str>, bool, Element)> {
    let (all, total) = focus_layers(root);
    all.into_iter().filter(|e| e.3 == total).map(|(k, input, el, _)| (k, input, el)).collect()
}

pub(super) fn focusable_element(root: &Element, key: &str) -> Option<Element> {
    if !names_focusable(key) { return None; }
    focus_order(root).into_iter().find(|(k, input, _)| !*input && &**k == key).map(|(_, _, el)| el)
}

pub(crate) fn focus_next(backward: bool) -> bool {
    let Some(root) = win::root() else { return false };
    focus_next_in(&root, backward)
}

pub(super) fn focus_next_in(root: &Element, backward: bool) -> bool {
    let order = focus_order(root);
    if order.is_empty() {
        return false;
    }
    let before = element::focus_key();
    let at = before.as_deref().and_then(|key| order.iter().position(|(k, ..)| &**k == key));
    let n = order.len();
    let next = match (at, backward) {
        (Some(i), false) => (i + 1) % n,
        (Some(i), true) => (i + n - 1) % n,
        (None, false) => 0,
        (None, true) => n - 1,
    };
    element::note_modality(true);
    element::focus(&order[next].0);
    let after = element::focus_key();
    if before != after {
        repaint_focus(root, before, after);
    }
    true
}

pub(super) enum FocusAt {
    Element(Rc<str>),
    Input,
    Nothing,
}

pub(super) fn focusable_at(el: &Element, x: i32, y: i32) -> FocusAt {
    if el.hidden() || el.box_style().is_some_and(|s| !s.pointer_events.get()) {
        return FocusAt::Nothing;
    }
    let inner = match el {
        Element::Show(n) => return focusable_at(&n.inner, x, y),
        Element::Reactive(n) => return focusable_at(&n.inner.borrow(), x, y),
        Element::Container(c) => {
            let r = c.rect.get();
            if c.overflow_hidden.get() && !r.contains(x, y) {
                return FocusAt::Nothing;
            }
            let kids = c.children.borrow().clone();
            let top = stacked(c, &kids).rev().find(|child| {
                !child.hidden() && child.with_box(|s| s.pointer_events.get()) && child.rect().contains(x, y)
            });
            top.map_or(FocusAt::Nothing, |child| focusable_at(child, x, y))
        }
        Element::Leaf(_) => FocusAt::Nothing,
    };
    if !matches!(inner, FocusAt::Nothing) || !el.rect().contains(x, y) {
        return inner;
    }
    match focus_key_of(el) {
        Some((_, true)) => FocusAt::Input,
        Some((key, false)) => FocusAt::Element(key),
        None => FocusAt::Nothing,
    }
}