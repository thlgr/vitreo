use std::rc::Rc;
use crate::clock::Instant;

use crate::damage;
use crate::element::{self, Cursor, Element, Rect};
use crate::idhash::IdSet;
use crate::leaf::PointerResult;
use crate::win;

use super::focus::{focusable_at, focusable_element, repaint_focus, FocusAt};
use super::layers::stir_kept_at;
use super::paint::{repaint_damage, repaint_region};
use super::scroll::{cancel_scroll, scroll_offset, scroll_to, scrollbar};
use super::update::update_frame;
use super::{
    cast_rect, child_range, hover_paints, id_of, root_bg, stacked, stacked_run, union_rect,
    LastPress, AUX_DOWN, CLICK_COUNT, DEFERRED_CLICK, DRAG, HAS_FOCUSABLE, HAS_OUTSIDE_CLICKS,
    HOVER, HOVER_IDS, LAST_CLICK, LAST_PRESS, MOVE_DRAG, POINTER, SCROLL_DRAG, SETTLED_FOCUS,
};

#[derive(Clone)]
pub(super) struct HoverEntry {
    pub(super) id: usize,
    pub(super) rect: Rect,
    pub(super) el: Element,
}

/// Whether an element is the frontmost pointer target at a client coordinate.
pub fn pointer_over(element: &Element, x: i32, y: i32) -> bool {
    let Some(root) = win::root() else { return false };
    let mut chain = Vec::new();
    hover_walk(&root, x, y, root_bg(&root), false, &mut chain, &mut false, &mut false);
    chain.last().is_some_and(|entry| entry.id == id_of(element))
}

pub fn last_click() -> Option<(i32, i32)> {
    LAST_CLICK.with(|c| c.get())
}

pub(crate) fn is_hovered(el: &Element) -> bool {
    let id = id_of(el);
    HOVER_IDS.with(|h| h.borrow().contains(&id))
}

pub(super) fn apply_cursor_style(el: &Element, hand: &mut bool, beam: &mut bool) {
    use crate::element::Cursor;
    match el.with_box(|s| s.cursor.get()) {
        Cursor::Auto => {}
        Cursor::Default => { *hand = false; *beam = false; }
        Cursor::Pointer => { *hand = true; *beam = false; }
        Cursor::Text => { *hand = false; *beam = true; }
        Cursor::EwResize | Cursor::NsResize | Cursor::NwseResize | Cursor::NeswResize => { *hand = false; *beam = false; }
    }
}

pub(super) fn hover_walk(
    el: &Element,
    x: i32,
    y: i32,
    bg: u32,
    parent_hovered: bool,
    chain: &mut Vec<HoverEntry>,
    hand: &mut bool,
    beam: &mut bool,
) {
    if el.hidden() {
        return;
    }
    match el {
        Element::Show(n) => {
            return hover_walk(&n.inner, x, y, bg, parent_hovered, chain, hand, beam)
        }
        Element::Reactive(n) => {
            return hover_walk(
                &n.inner.borrow(),
                x,
                y,
                bg,
                parent_hovered,
                chain,
                hand,
                beam,
            )
        }
        _ => {}
    }
    let style = el.box_style().unwrap();
    if !style.pointer_events.get() || (style.hover_only.get() && !parent_hovered) {
        return;
    }
    let r = el.rect();
    if style.disabled.get() {
        // It hears of the pointer for its tooltip alone, which may say why it is off.
        if r.contains(x, y) { chain.push(HoverEntry { id: id_of(el), rect: r, el: el.clone() }); }
        return;
    }
    let _scope = crate::select::ScopeGuard::enter(style.select.get().is_some());
    if let Element::Container(c) = el {
        if c.overflow_hidden.get() && !r.contains(x, y) { return; }
        let on_scrollbar = scrollbar(c)
            .map(|bar| bar.track.contains(x, y))
            .unwrap_or(false);
        let children = c.children.borrow();
        let run = child_range(c, &children, Rect { x, y, w: 1, h: 1 });
        if !r.contains(x, y) && (on_scrollbar || !children[run.clone()].iter()
            .any(|child| !child.hidden() && child.with_box(|s| s.pointer_events.get()) && child.rect().contains(x, y)))
        {
            return;
        }
        chain.push(HoverEntry {
            id: id_of(el),
            rect: union_rect(el),
            el: el.clone(),
        });
        if style.on_click.borrow().is_some() || style.pointer.get() || on_scrollbar {
            *hand = true;
        }
        apply_cursor_style(el, hand, beam);
        if !on_scrollbar {
            let child = stacked_run(c, &children, run).rev()
                .find(|child| !child.hidden() && child.with_box(|s| s.pointer_events.get()) && child.rect().contains(x, y));
            if let Some(child) = child {
                hover_walk(
                    child,
                    x,
                    y,
                    style.bg.get().unwrap_or(bg),
                    true,
                    chain,
                    hand,
                    beam,
                );
            }
        }
    } else if r.contains(x, y) {
        chain.push(HoverEntry {
            id: id_of(el),
            rect: r,
            el: el.clone(),
        });
        if style.on_click.borrow().is_some() || style.pointer.get() {
            *hand = true;
        }
        if let Element::Leaf(leaf) = el {
            match leaf.state.hover_cursor(&leaf.box_, x, y) {
                Some(Cursor::Text) => {
                    *beam = true;
                    *hand = false;
                }
                Some(Cursor::Pointer) => *hand = true,
                _ => {}
            }
            if !*hand && crate::select::in_scope() && !leaf.box_.no_select.get()
            && leaf.state.as_any().is::<crate::element::TextNode>() {
                *beam = true;
            }
        }
        apply_cursor_style(el, hand, beam);
    }
}

pub fn hover(x: i32, y: i32) {
    let Some(root) = win::root() else { return };
    let moved = POINTER.get() != Some((x, y));
    let mut damage = damage::Damage::new();
    for r in sample_hover(&root, x, y, moved) { damage.add(r); }
    repaint_damage(&root, root_bg(&root), &damage);
}

#[cfg(test)]
pub(crate) fn hover_for_test(root: &Element, x: i32, y: i32) {
    sample_hover(root, x, y, true);
}

/// `moved`: the pointer came to `(x, y)`, rather than what is under it having changed.
pub(super) fn sample_hover(root: &Element, x: i32, y: i32, moved: bool) -> Vec<Rect> {
    POINTER.set(Some((x, y)));
    let mut chain = Vec::new();
    let mut hand = false;
    let mut beam = false;
    hover_walk(&root, x, y, root_bg(&root), false, &mut chain, &mut hand, &mut beam);
    win::set_cursor_kind(hand, beam);
    let own = |el: &Element| match el {
        Element::Leaf(leaf) => leaf.state.hover_cursor(&leaf.box_, x, y),
        _ => None,
    };
    if let Some(cursor) = chain.iter().rev().map(|entry| match entry.el.with_box(|s| s.cursor.get()) {
        crate::Cursor::Auto => own(&entry.el).filter(|c| *c == crate::Cursor::NsResize).unwrap_or(crate::Cursor::Auto),
        set => set,
    })
        .find(|cursor| *cursor != crate::Cursor::Auto)
        .filter(|cursor| matches!(cursor, crate::Cursor::EwResize | crate::Cursor::NsResize | crate::Cursor::NwseResize | crate::Cursor::NeswResize))
    {
        win::set_resize_cursor(cursor);
    }
    let same = HOVER.with(|h| {
        let old = h.borrow();
        old.len() == chain.len() && old.iter().zip(&chain).all(|(a, b)| a.id == b.id)
    });
    if same && !win::debug_enabled() {
        if moved { notify_pointer_move(chain.iter().map(|e| &e.el), x, y); }
        HOVER.with(|h| *h.borrow_mut() = chain);
        return Vec::new();
    }
    let ids: IdSet<usize> = chain.iter().map(|e| e.id).collect();
    let old = HOVER.take();
    let old_ids = HOVER_IDS.replace(ids.clone());
    if win::debug_enabled() {
        let top = chain.last().map(|e| e.id).unwrap_or(0);
        win::set_title(&format!(
            "h:{} c:{} k:{} g:{}",
            top,
            !chain.is_empty() as u8,
            hand as u8,
            win::cursor()
        ));
    }
    let mut damage = Vec::new();
    if old_ids != ids {
        let mut changed: Vec<HoverEntry> = Vec::new();
        for e in old.iter().rev() {
            if !ids.contains(&e.id) {
                changed.push(e.clone());
            }
        }
        for e in chain.iter() {
            if !old_ids.contains(&e.id) {
                changed.push(e.clone());
            }
        }
        for e in &changed { stir_kept_at(&e.el); }
        damage = hover_damage(&changed);
    }
    for e in old.iter().filter(|e| !ids.contains(&e.id)).chain(chain.iter().filter(|e| !old_ids.contains(&e.id))) {
        crate::look::hover_changed(&e.el, moved);
    }
    let entered: Vec<Element> = chain.iter().filter(|e| !old_ids.contains(&e.id)).map(|e| e.el.clone()).collect();
    let movers: Vec<Element> = chain.iter().map(|e| e.el.clone()).collect();
    HOVER.with(|h| *h.borrow_mut() = chain);
    notify_hover(old.iter().filter(|e| !ids.contains(&e.id)).map(|e| &e.el), false);
    notify_hover(entered.iter(), true);
    if moved { notify_pointer_move(movers.iter(), x, y); }
    damage
}

pub(super) fn notify_pointer_move<'a>(elements: impl Iterator<Item = &'a Element>, x: i32, y: i32) {
    for el in elements {
        el.with_box(|s| {
            if !s.has_cold() || s.disabled.get() {
                return;
            }
            if let Some(f) = s.on_pointer_move.borrow().as_ref() {
                let r = s.rect.get();
                f(x - r.x, y - r.y);
            }
        });
    }
}

pub(super) fn notify_hover<'a>(elements: impl Iterator<Item = &'a Element>, hovered: bool) {
    for el in elements {
        el.with_box(|s| {
            for (told, off) in [(&s.on_hover, hovered && s.disabled.get()), (&s.on_tip, false)] {
                if let Some(f) = told.borrow().as_ref().filter(|_| !off) {
                    crate::popup::set_event_rect(s.rect.get());
                    f(hovered);
                }
            }
        });
    }
}

pub(super) fn end_hover() -> Vec<HoverEntry> {
    let old = HOVER.take();
    HOVER_IDS.with(|ids| ids.borrow_mut().clear());
    for entry in &old {
        stir_kept_at(&entry.el);
        crate::look::hover_changed(&entry.el, true);
    }
    notify_hover(old.iter().map(|entry| &entry.el), false);
    old
}

pub fn hover_left() {
    POINTER.set(None);
    win::set_cursor_kind(false, false);
    if win::debug_enabled() { win::set_title(&format!("h:0 c:0 k:0 g:{}", win::cursor())); }
    for r in hover_damage(&end_hover()) {
        repaint_region(r);
    }
}

pub(super) fn hover_damage(entries: &[HoverEntry]) -> Vec<Rect> {
    let mut dmg = damage::Damage::new();
    for e in entries {
        if hover_paints(&e.el) {
            dmg.add(e.rect);
        } else if let Element::Container(c) = &e.el {
            for child in c.children.borrow().iter() {
                if !child.hidden() && child.with_box(|s| s.hover_only.get()) {
                    dmg.add(cast_rect(child));
                }
            }
        }
    }
    dmg.rects
}

/// Collects `on_click_outside` callbacks, treating `holds` (portal ancestors of a popup at `(x, y)`) as inside.
pub(super) fn outside_clicks(el: &Element, x: i32, y: i32, parent_hovered: bool, holds: &IdSet<usize>, out: &mut Vec<Rc<dyn Fn()>>) {
    if el.hidden() { return; }
    match el {
        Element::Show(n) => return outside_clicks(&n.inner, x, y, parent_hovered, holds, out),
        Element::Reactive(n) => return outside_clicks(&n.inner.borrow(), x, y, parent_hovered, holds, out),
        _ => {}
    }
    let s = el.box_style().unwrap();
    if s.hover_only.get() && !parent_hovered { return; }
    if !el.rect().contains(x, y) {
        if let Some(callback) = s.on_click_outside.borrow().as_ref() {
            if !holds.contains(&id_of(el)) { out.push(callback.clone()); }
        }
    }
    if let Element::Container(c) = el {
        for child in stacked(c, &c.children.borrow()).rev() {
            outside_clicks(child, x, y, is_hovered(el), holds, out);
        }
    }
}

pub(super) fn dispatch_pointer(
    root: &Element,
    x: i32,
    y: i32,
    run: impl FnOnce(&Element, i32, i32, bool) -> bool,
) -> bool {
    LAST_CLICK.with(|c| c.set(Some((x, y))));
    crate::popup::dismiss_tooltip();
    let mut outside = Vec::new();
    if HAS_OUTSIDE_CLICKS.get() {
        outside_clicks(root, x, y, false, &crate::popup::holders_at(x, y), &mut outside);
    }
    let handled = run(root, x, y, false);
    for callback in outside {
        callback();
    }
    handled
}

/// Consecutive click count at the same position within the system double-click time (2 = double click; 0 for keyboard/accessibility presses).
pub fn click_count() -> u32 {
    CLICK_COUNT.get()
}

pub(crate) fn no_click() {
    CLICK_COUNT.set(0);
}

pub(super) fn count_press(x: i32, y: i32, at_least: u32) -> u32 {
    let now = Instant::now();
    let before = LAST_PRESS.get().filter(|p| {
        now.duration_since(p.at) <= win::double_click_time() && (p.x - x).abs() <= 4 && (p.y - y).abs() <= 4
    });
    let count = before.map_or(1, |p| p.count + 1).max(at_least);
    LAST_PRESS.set(Some(LastPress { at: now, x, y, count }));
    CLICK_COUNT.set(count);
    count
}

pub fn click(x: i32, y: i32) {
    let count = count_press(x, y, 1);
    press_at(x, y);
    if count == 2 {
        crate::select::select_word();
    }
}

pub(super) fn press_at(x: i32, y: i32) {
    let Some(root) = win::root() else { return };
    hover(x, y);
    crate::select::press(&root, x, y);
    if crate::dnd::press(&root, x, y) {
        // Drag sources click on release, so starting a drag never triggers their action.
        DEFERRED_CLICK.set(Some((x, y)));
        return;
    }
    dispatch_click(&root, x, y);
}

pub(super) fn dispatch_click(root: &Element, x: i32, y: i32) {
    let before = element::focus_key();
    element::note_modality(false);
    if HAS_FOCUSABLE.get() {
        match focusable_at(root, x, y) {
            FocusAt::Element(key) => element::focus(&key),
            FocusAt::Input => {}
            FocusAt::Nothing => {
                if before.as_deref().is_some_and(|key| focusable_element(root, key).is_some()) {
                    element::blur();
                }
            }
        }
    }
    if before != element::focus_key() {
        // What waits for a field to lose the focus runs before the button that took it.
        crate::watch::settle();
        // A modal that this press opens gives the focus back to what the press gave it to.
        SETTLED_FOCUS.with(|settled| *settled.borrow_mut() = element::focus_key());
    }
    dispatch_pointer(root, x, y, hit);
    let after = element::focus_key();
    if before != after {
        repaint_focus(root, before, after);
    }
}

/// Simulates a left click at `(x, y)` on `root` without OS window capture or repainting.
pub fn click_at(root: &Element, x: i32, y: i32) -> bool {
    POINTER.set(Some((x, y)));
    let handled = dispatch_pointer(root, x, y, hit);
    crate::look::release();
    handled
}

pub(super) fn aux_index(button: crate::element::AuxButton) -> usize {
    button as usize
}

/// An aux button went down at `(x, y)`: the host calls this, and `aux_up` on release.
pub fn aux_down(button: crate::element::AuxButton, x: i32, y: i32) {
    hover(x, y);
    note_aux_down(button, x, y);
}

pub(super) fn note_aux_down(button: crate::element::AuxButton, x: i32, y: i32) {
    element::note_modality(false);
    crate::popup::dismiss_tooltip();
    AUX_DOWN.with(|d| {
        let mut all = d.get();
        all[aux_index(button)] = Some((x, y));
        d.set(all);
    });
}

/// An aux button came up at `(x, y)`: the innermost element over both the press and the
/// release with an `on_aux_click` is asked, then its ancestors. Returns whether one took it.
pub fn aux_up(button: crate::element::AuxButton, x: i32, y: i32) -> bool {
    let Some(root) = win::root() else { return false };
    aux_up_at(&root, button, x, y)
}

/// `aux_up` on `root`, for headless tests (`aux_down` first).
pub fn aux_up_at(root: &Element, button: crate::element::AuxButton, x: i32, y: i32) -> bool {
    let down = AUX_DOWN.with(|d| {
        let mut all = d.get();
        let down = all[aux_index(button)].take();
        d.set(all);
        down
    });
    let Some((dx, dy)) = down else { return false };
    aux_walk(root, button, (x, y), (dx, dy), false)
}

pub(super) fn aux_walk(el: &Element, button: crate::element::AuxButton, up: (i32, i32), down: (i32, i32), parent_hovered: bool) -> bool {
    if el.hidden()
        || el.box_style().is_some_and(|s| !s.pointer_events.get() || s.disabled.get() || (s.hover_only.get() && !parent_hovered))
    {
        return false;
    }
    let over = |r: Rect| r.contains(up.0, up.1) && r.contains(down.0, down.1);
    match el {
        Element::Show(n) => aux_walk(&n.inner, button, up, down, parent_hovered),
        Element::Reactive(n) => aux_walk(&n.inner.borrow(), button, up, down, parent_hovered),
        Element::Container(c) => {
            let r = c.rect.get();
            if c.overflow_hidden.get() && !r.contains(up.0, up.1) { return false; }
            let hovered = is_hovered(el);
            let kids: Vec<Element> = {
                let children = c.children.borrow();
                let run = child_range(c, &children, Rect { x: up.0, y: up.1, w: 1, h: 1 });
                stacked_run(c, &children, run).rev().cloned().collect()
            };
            for child in &kids {
                if !child.hidden()
                    && child.with_box(|s| s.pointer_events.get())
                    && child.rect().contains(up.0, up.1)
                {
                    // The topmost child under the pointer answers for what is under it.
                    if aux_walk(child, button, up, down, hovered) { return true; }
                    break;
                }
            }
            if !over(r) { return false; }
            match c.on_aux_click.borrow().as_ref() {
                Some(f) => {
                    crate::popup::set_event_rect(r);
                    f(button)
                }
                None => false,
            }
        }
        Element::Leaf(leaf) => {
            let r = leaf.box_.rect.get();
            if !over(r) { return false; }
            match leaf.box_.on_aux_click.borrow().as_ref() {
                Some(f) => {
                    crate::popup::set_event_rect(r);
                    f(button)
                }
                None => false,
            }
        }
    }
}

pub fn context_menu(x: i32, y: i32) {
    let Some(root) = win::root() else { return };
    hover(x, y);
    dispatch_pointer(&root, x, y, hit_context_menu);
}

/// Where the pointer was last seen in the window; `None` while it is outside.
pub fn pointer() -> Option<(i32, i32)> {
    POINTER.get()
}

/// Simulates a right-click context menu event at `(x, y)` on `root` without OS window capture or repainting.
pub fn context_menu_at(root: &Element, x: i32, y: i32) -> bool {
    POINTER.set(Some((x, y)));
    dispatch_pointer(root, x, y, hit_context_menu)
}

/// The system says this press is the second of a double click.
pub fn double_click(x: i32, y: i32) {
    let count = count_press(x, y, 2);
    press_at(x, y);
    if count == 2 {
        crate::select::select_word();
    }
}

pub(super) fn hit_context_menu(el: &Element, x: i32, y: i32, parent_hovered: bool) -> bool {
    hit_walk(el, x, y, parent_hovered, true)
}

pub(super) fn hit(el: &Element, x: i32, y: i32, parent_hovered: bool) -> bool {
    hit_walk(el, x, y, parent_hovered, false)
}

pub(super) fn hit_walk(el: &Element, x: i32, y: i32, parent_hovered: bool, context_menu: bool) -> bool {
    if el.hidden()
        || el.box_style().is_some_and(|s| !s.pointer_events.get() || (s.hover_only.get() && !parent_hovered))
    {
        return false;
    }
    if el.box_style().is_some_and(|s| s.disabled.get()) {
        // What is behind it does not get the press either.
        return !context_menu && el.rect().contains(x, y);
    }
    if !context_menu && !matches!(el, Element::Show(_) | Element::Reactive(_)) && el.rect().contains(x, y) {
        el.with_box(|s| {
            if let Some(f) = s.on_pointer_down.borrow().as_ref() {
                crate::popup::set_event_rect(s.rect.get());
                f();
            }
        });
    }
    match el {
        Element::Show(n) => hit_walk(&n.inner, x, y, parent_hovered, context_menu),
        Element::Reactive(n) => hit_walk(&n.inner.borrow(), x, y, parent_hovered, context_menu),
        Element::Container(c) => {
            let r = c.rect.get();
            if c.overflow_hidden.get() && !r.contains(x, y) { return false; }
            let hovered = is_hovered(el);
            if !context_menu {
                if let Some(bar) = scrollbar(c) {
                    if bar.track.contains(x, y) {
                        cancel_scroll(c);
                        if bar.thumb.contains(x, y) {
                            DRAG.with(|d| *d.borrow_mut() = None);
                            SCROLL_DRAG.with(|d| *d.borrow_mut() = Some((c.clone(), y - bar.thumb.y)));
                            repaint_region(bar.track);
                        } else {
                            let old = scroll_offset(c);
                            let step = (r.h - 48).max(40);
                            let next = if y < bar.thumb.y { old - step } else { old + step };
                            scroll_to(c, next, x, y);
                        }
                        return true;
                    }
                }
            }
            let kids: Vec<Element> = {
                let children = c.children.borrow();
                let run = child_range(c, &children, Rect { x, y, w: 1, h: 1 });
                stacked_run(c, &children, run).rev().cloned().collect()
            };
            for child in &kids {
                if !child.hidden()
                    && child.with_box(|s| s.pointer_events.get())
                    && child.rect().contains(x, y)
                    && hit_walk(child, x, y, hovered, context_menu)
                {
                    return true;
                }
            }
            if !r.contains(x, y) { return false; }
            if context_menu {
                if let Some(f) = c.on_context_menu.borrow().as_ref() {
                    crate::popup::set_event_rect(r);
                    f(x, y);
                    return true;
                }
                return c.modal.get();
            }
            if let Some(f) = c.on_click.borrow().as_ref() {
                crate::popup::set_event_rect(r);
                f();
            }
            if c.on_drag.borrow().is_some() {
                MOVE_DRAG.with(|d| *d.borrow_mut() = Some((el.clone(), x, y)));
                return true;
            }
            c.on_click.borrow().is_some() || c.on_pointer_down.borrow().is_some() || c.modal.get()
        }
        Element::Leaf(leaf) => {
            let r = leaf.box_.rect.get();
            if !r.contains(x, y) { return false; }
            if context_menu {
                if let Some(f) = leaf.box_.on_context_menu.borrow().as_ref() {
                    crate::popup::set_event_rect(r);
                    f(x, y);
                    return true;
                }
                return false;
            }
            crate::look::press(leaf);
            match leaf.state.pointer_down(&leaf.box_, x, y, win::shift_down()) {
                PointerResult::Drag => {
                    DRAG.with(|d| *d.borrow_mut() = Some(el.clone()));
                    true
                }
                PointerResult::Handled => true,
                PointerResult::Ignored => {
                    if let Some(f) = leaf.box_.on_click.borrow().as_ref() {
                        crate::popup::set_event_rect(r);
                        f();
                    }
                    if leaf.box_.on_drag.borrow().is_some() {
                        MOVE_DRAG.with(|d| *d.borrow_mut() = Some((el.clone(), x, y)));
                    }
                    leaf.box_.on_click.borrow().is_some()
                        || leaf.box_.on_drag.borrow().is_some()
                        || leaf.box_.on_pointer_down.borrow().is_some()
                }
            }
        }
    }
}

pub fn move_mouse(x: i32, y: i32) {
    let scroll_drag = SCROLL_DRAG.with(|d| d.borrow().clone());
    if let Some((c, grab_y)) = scroll_drag {
        if let Some(bar) = scrollbar(&c) {
            let travel = bar.track.h - bar.thumb.h;
            let max = c.scroll_max.get();
            let top = (y - grab_y - bar.track.y).clamp(0, travel);
            let value = if travel > 0 {
                (top as i64 * max as i64 / travel as i64) as i32
            } else {
                0
            };
            scroll_to(&c, value, x, y);
        }
        return;
    }
    if crate::select::drag(x, y) {
        return;
    }
    let drag = DRAG.with(|d| d.borrow().clone());
    if let Some(Element::Leaf(leaf)) = drag {
        leaf.state.pointer_drag(&leaf.box_, x, y);
        return;
    }
    if let Some(root) = win::root() {
        if crate::dnd::drag(&root, x, y) {
            POINTER.set(Some((x, y)));
            update_frame();
            return;
        }
    }
    let moving = MOVE_DRAG.with(|d| {
        let mut drag = d.borrow_mut();
        let (el, last_x, last_y) = drag.as_mut()?;
        let result = (el.clone(), x - *last_x, y - *last_y);
        *last_x = x;
        *last_y = y;
        Some(result)
    });
    if let Some((el, dx, dy)) = moving {
        POINTER.set(Some((x, y)));
        el.with_box(|s| {
            let Some(cold) = s.cold_if_owned() else { return };
            if let Some(f) = cold.borrow_mut(|c| &c.on_drag).as_mut() {
                f(dx, dy);
            }
        });
        update_frame();
        return;
    }
    hover(x, y);
}

pub fn release(x: i32, y: i32) {
    crate::select::release();
    crate::dnd::note_release(true);
    let dropped = win::root().is_some_and(|root| crate::dnd::release(&root, x, y));
    if let (Some((cx, cy)), false) = (DEFERRED_CLICK.take(), dropped) {
        if let Some(root) = win::root() {
            dispatch_click(&root, cx, cy);
        }
    }
    crate::look::release();
    if end_drag() || dropped { hover(x, y); }
}

pub(crate) fn capture_lost() {
    crate::look::release();
    crate::select::release();
    crate::dnd::note_release(false);
    crate::dnd::cancel();
    DEFERRED_CLICK.take();
    if end_drag() {
        if let Some((x, y)) = POINTER.get() { hover(x, y); }
    }
}

pub(super) fn end_drag() -> bool {
    let scroller = SCROLL_DRAG.with(|d| d.borrow_mut().take());
    if let Some((c, _)) = scroller {
        if let Some(bar) = scrollbar(&c) { repaint_region(bar.track); }
    }
    let moving = MOVE_DRAG.with(|d| d.borrow_mut().take());
    let moved = moving.is_some();
    if let Some((el, ..)) = moving {
        el.with_box(|s| {
            if s.has_cold() {
                if let Some(f) = s.on_drag_end.borrow().as_ref() {
                    f();
                }
            }
        });
    }
    let drag = DRAG.with(|d| d.borrow_mut().take());
    if let Some(Element::Leaf(leaf)) = &drag {
        leaf.state.pointer_up(&leaf.box_);
    }
    moved
}