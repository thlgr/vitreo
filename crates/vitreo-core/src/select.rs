//! Read-only text selection over `label`/`text` leaves inside a `.selectable()` scope.
//!
//! A scope is any element marked `.selectable()`; the selection spans its text leaves in
//! document order. Positions are `(leaf, char offset)` where offsets index the leaf's painted
//! lines plus one separator between wrapped lines.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use crate::element::{ButtonNode, ChoiceNode, Element, SliderNode, TextNode};
use crate::leaf::{Leaf, LeafNode};
use crate::rich::RichNode;
use crate::style::BoxStyle;
use crate::window::Scoped;
use crate::Rect;

/// Default highlight, painted at 40% alpha so it reads on dark and light themes.
pub const DEFAULT_COLOR: u32 = 0x3B82F6;

type LeafRc = Rc<LeafNode<dyn Leaf>>;
type LeafWeak = Weak<LeafNode<dyn Leaf>>;

struct Selection {
    scope: Element,
    color: u32,
    anchor: (LeafWeak, usize),
    focus: (LeafWeak, usize),
    dragging: bool,
    marked: Vec<LeafWeak>,
}

#[derive(Default)]
pub(crate) struct WindowState {
    current: RefCell<Option<Selection>>,
    last_scope: RefCell<Option<(Element, u32)>>,
}

const CURRENT: Scoped<RefCell<Option<Selection>>> = Scoped::new(|window| &window.select.current);
const LAST_SCOPE: Scoped<RefCell<Option<(Element, u32)>>> = Scoped::new(|window| &window.select.last_scope);

thread_local! {
    static SCOPE_DEPTH: Cell<u32> = const { Cell::new(0) };
    static CHANGES: Cell<Option<crate::Signal<u32>>> = const { Cell::new(None) };
}

/// Changes when a selection is finished or cleared, not while it is being dragged.
pub fn selection_changes() -> crate::Signal<u32> {
    CHANGES.get().unwrap_or_else(|| {
        let made = crate::signal(0);
        CHANGES.set(Some(made));
        made
    })
}

fn changed() {
    if let Some(changes) = CHANGES.get() {
        changes.update(|n| *n = n.wrapping_add(1));
    }
}

/// Where the finished selection is, line by line. Empty while there is none or it is being made.
pub fn selection_rects() -> Vec<Rect> {
    CURRENT.with(|slot| {
        let slot = slot.borrow();
        let Some(sel) = slot.as_ref().filter(|s| !s.dragging) else { return Vec::new() };
        let list = leaves(&sel.scope);
        let Some((start, end)) = ordered(sel, &list) else { return Vec::new() };
        let mut out = Vec::new();
        for (i, leaf) in list.iter().enumerate().take(end.0 + 1).skip(start.0) {
            let node = text(leaf);
            let (a, b) = leaf_span(i, start, end, node.sel_len(&leaf.box_));
            if a < b {
                out.extend(node.range_rects(&leaf.box_, a, b));
            }
        }
        out
    })
}

/// Tracks `.selectable()` ancestors during a synchronous tree walk (hover cursor).
pub(crate) struct ScopeGuard(bool);

impl ScopeGuard {
    pub(crate) fn enter(is_scope: bool) -> Self {
        if is_scope {
            SCOPE_DEPTH.with(|d| d.set(d.get() + 1));
        }
        ScopeGuard(is_scope)
    }
}

impl Drop for ScopeGuard {
    fn drop(&mut self) {
        if self.0 {
            SCOPE_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
        }
    }
}

pub(crate) fn in_scope() -> bool {
    SCOPE_DEPTH.with(Cell::get) > 0
}

pub(crate) enum TextLeaf<'a> {
    Plain(&'a TextNode),
    Rich(&'a RichNode),
}

impl TextLeaf<'_> {
    pub(crate) fn sel_len(&self, box_: &BoxStyle) -> usize {
        match self { Self::Plain(n) => n.sel_len(box_), Self::Rich(n) => n.sel_len(box_) }
    }

    fn offset_at(&self, box_: &BoxStyle, x: i32, y: i32) -> usize {
        match self { Self::Plain(n) => n.offset_at(box_, x, y), Self::Rich(n) => n.offset_at(box_, x, y) }
    }

    pub(crate) fn sel_text(&self, box_: &BoxStyle, a: usize, b: usize) -> String {
        match self { Self::Plain(n) => n.sel_text(box_, a, b), Self::Rich(n) => n.sel_text(box_, a, b) }
    }

    pub(crate) fn range_rects(&self, box_: &BoxStyle, a: usize, b: usize) -> Vec<Rect> {
        match self { Self::Plain(n) => n.range_rects(box_, a, b), Self::Rich(n) => n.range_rects(box_, a, b) }
    }

    fn word_at(&self, box_: &BoxStyle, offset: usize) -> (usize, usize) {
        match self { Self::Plain(n) => n.word_at(box_, offset), Self::Rich(n) => n.word_at(box_, offset) }
    }

    fn mark(&self) -> &Cell<Option<(usize, usize, u32)>> {
        match self { Self::Plain(n) => &n.sel, Self::Rich(n) => &n.sel }
    }
}

pub(crate) fn word_range(chars: &[char], offset: usize) -> (usize, usize) {
    if chars.is_empty() {
        return (0, 0);
    }
    let idx = offset.min(chars.len() - 1);
    let class = |c: char| -> u8 {
        if c.is_alphanumeric() || c == '_' { 0 } else if c.is_whitespace() { 1 } else { 2 }
    };
    let target = class(chars[idx]);
    let mut a = idx;
    while a > 0 && class(chars[a - 1]) == target { a -= 1; }
    let mut b = idx + 1;
    while b < chars.len() && class(chars[b]) == target { b += 1; }
    (a, b)
}

pub(crate) fn try_text(leaf: &LeafRc) -> Option<TextLeaf<'_>> {
    let any = leaf.state.as_any();
    any.downcast_ref::<TextNode>()
        .map(TextLeaf::Plain)
        .or_else(|| any.downcast_ref::<RichNode>().map(TextLeaf::Rich))
}

fn text(leaf: &LeafRc) -> TextLeaf<'_> {
    try_text(leaf).expect("selection leaves are text")
}

fn collect(el: &Element, out: &mut Vec<LeafRc>) {
    if el.hidden() || el.box_style().is_some_and(|s| s.no_select.get()) {
        return;
    }
    match el {
        Element::Container(c) => {
            for child in c.children.borrow().iter() {
                collect(child, out);
            }
        }
        Element::Show(n) => collect(&n.inner, out),
        Element::Reactive(n) => collect(&n.inner.borrow(), out),
        Element::Leaf(leaf) => {
            let r = leaf.box_.rect.get();
            if try_text(leaf).is_some() && r.w > 0 && r.h > 0 {
                out.push(leaf.clone());
            }
        }
    }
}

/// Text leaves of `scope` grouped into paragraphs (children of a wrapping container share one).
pub(crate) fn paragraphs(scope: &Element) -> Vec<Vec<LeafRc>> {
    fn walk(el: &Element, flow: bool, out: &mut Vec<Vec<LeafRc>>) {
        if el.hidden() || el.box_style().is_some_and(|s| s.no_select.get()) {
            return;
        }
        match el {
            Element::Container(c) => {
                let starts = c.wrap.get() && !flow;
                if starts {
                    out.push(Vec::new());
                }
                for child in c.children.borrow().iter() {
                    walk(child, flow || starts, out);
                }
                if starts {
                    out.push(Vec::new());
                }
            }
            Element::Show(n) => walk(&n.inner, flow, out),
            Element::Reactive(n) => walk(&n.inner.borrow(), flow, out),
            Element::Leaf(leaf) if try_text(leaf).is_some() && leaf.box_.rect.get().w > 0 => match out.last_mut().filter(|_| flow) {
                Some(words) => words.push(leaf.clone()),
                None => out.push(vec![leaf.clone()]),
            },
            Element::Leaf(_) => {}
        }
    }
    let mut out = Vec::new();
    walk(scope, false, &mut out);
    out.retain(|words| !words.is_empty());
    out
}

/// Whether a space stands between two words of one paragraph: they are apart, or on two lines.
pub(crate) fn spaced(before: Rect, after: Rect) -> bool {
    after.y >= before.y + before.h - 1 || after.x > before.x + before.w + 1
}

pub(crate) fn leaves(scope: &Element) -> Vec<LeafRc> {
    let mut out = Vec::new();
    collect(scope, &mut out);
    out
}

enum Found {
    Miss,
    Blocked,
    /// A text field: blocks selection and, unlike buttons, replaces the current one.
    Field,
    Scope(Element, u32),
}

fn interactive_leaf(leaf: &LeafRc, x: i32, y: i32) -> bool {
    let any = leaf.state.as_any();
    leaf.state.focus_key().is_some() || any.is::<ButtonNode>() || any.is::<SliderNode>() || any.is::<ChoiceNode>()
        || any.downcast_ref::<RichNode>().is_some_and(|n| n.over_link(&leaf.box_, x, y))
}

/// Walks the topmost path under the pointer; interactive elements between the scope and the
/// target keep their clicks instead of starting a selection.
fn find(el: &Element, x: i32, y: i32, scope: Option<(Element, u32)>) -> Found {
    if el.hidden() {
        return Found::Miss;
    }
    match el {
        Element::Show(n) => return find(&n.inner, x, y, scope),
        Element::Reactive(n) => return find(&n.inner.borrow(), x, y, scope),
        _ => {}
    }
    let Some(style) = el.box_style() else { return Found::Miss };
    if !style.pointer_events.get() || !el.rect().contains(x, y) {
        return Found::Miss;
    }
    let inside = scope.is_some();
    let own = style.select.get().map(|color| (el.clone(), color));
    let is_scope = own.is_some();
    let scope = own.or(scope);
    let interactive = style.on_click.borrow().is_some()
        || style.on_drag.borrow().is_some()
        || style.dnd.borrow().as_ref().is_some_and(|d| d.source.is_some());
    let found = match el {
        Element::Container(c) => {
            let kids = c.children.borrow();
            let range = crate::engine::child_range(c, &kids, Rect { x, y, w: 1, h: 1 });
            let child = crate::engine::stacked_run(c, &kids, range).rev().find(|child| {
                !child.hidden() && child.with_box(|s| s.pointer_events.get()) && child.rect().contains(x, y)
            });
            match child.map(|child| find(child, x, y, scope.clone())) {
                Some(Found::Miss) | None => scope.map_or(Found::Miss, |(s, c)| Found::Scope(s, c)),
                Some(found) => found,
            }
        }
        Element::Leaf(leaf) if leaf.state.focus_key().is_some() => Found::Field,
        Element::Leaf(leaf) if interactive_leaf(leaf, x, y) => Found::Blocked,
        _ => scope.map_or(Found::Miss, |(s, c)| Found::Scope(s, c)),
    };
    let claims = if inside { matches!(found, Found::Scope(..)) } else { matches!(found, Found::Miss) };
    if !is_scope && interactive && claims {
        return Found::Blocked;
    }
    found
}

fn position_at(leaves: &[LeafRc], x: i32, y: i32) -> Option<(usize, usize)> {
    if leaves.is_empty() {
        return None;
    }
    let mut band: Option<(usize, i32)> = None;
    for (i, leaf) in leaves.iter().enumerate() {
        let r = leaf.box_.rect.get();
        if y >= r.y && y < r.y + r.h {
            let dist = if x < r.x { r.x - x } else if x >= r.x + r.w { x - (r.x + r.w) + 1 } else { 0 };
            if band.is_none_or(|(_, best)| dist < best) {
                band = Some((i, dist));
            }
        }
    }
    if let Some((i, _)) = band {
        return Some((i, text(&leaves[i]).offset_at(&leaves[i].box_, x, y)));
    }
    let mut above: Option<(usize, i32)> = None;
    for (i, leaf) in leaves.iter().enumerate() {
        let r = leaf.box_.rect.get();
        let bottom = r.y + r.h;
        if bottom <= y && above.is_none_or(|(_, b)| bottom >= b) {
            above = Some((i, bottom));
        }
    }
    Some(match above {
        Some((i, _)) => (i, text(&leaves[i]).sel_len(&leaves[i].box_)),
        None => (0, 0),
    })
}

fn index_of(leaves: &[LeafRc], weak: &LeafWeak) -> Option<usize> {
    let target = weak.upgrade()?;
    leaves.iter().position(|leaf| Rc::ptr_eq(leaf, &target))
}

fn damage(leaf: &LeafRc) {
    crate::engine::invalidate_region_of(&Element::Leaf(leaf.clone()), leaf.box_.rect.get().inflate(1));
}

fn set_mark(leaf: &LeafRc, value: Option<(usize, usize, u32)>) {
    let node = text(leaf);
    if node.mark().get() != value {
        node.mark().set(value);
        damage(leaf);
    }
}

fn ordered(sel: &Selection, leaves: &[LeafRc]) -> Option<((usize, usize), (usize, usize))> {
    let a = (index_of(leaves, &sel.anchor.0)?, sel.anchor.1);
    let b = (index_of(leaves, &sel.focus.0)?, sel.focus.1);
    Some(if a <= b { (a, b) } else { (b, a) })
}

fn leaf_span(i: usize, start: (usize, usize), end: (usize, usize), len: usize) -> (usize, usize) {
    (
        if i == start.0 { start.1.min(len) } else { 0 },
        if i == end.0 { end.1.min(len) } else { len },
    )
}

fn apply(list: Option<&[LeafRc]>) {
    CURRENT.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(sel) = slot.as_mut() else { return };
        let owned;
        let leaves = match list {
            Some(list) => list,
            None => {
                owned = leaves(&sel.scope);
                &owned
            }
        };
        let mut marked = Vec::new();
        if let Some((start, end)) = ordered(sel, leaves) {
            for (i, leaf) in leaves.iter().enumerate().take(end.0 + 1).skip(start.0) {
                let (a, b) = leaf_span(i, start, end, text(leaf).sel_len(&leaf.box_));
                let value = (a < b || (i != end.0 && a <= b)).then_some((a, b.max(a), sel.color));
                set_mark(leaf, value);
                marked.push(Rc::downgrade(leaf));
            }
        }
        for old in std::mem::take(&mut sel.marked).into_iter().filter_map(|w| w.upgrade()) {
            let ptr = Rc::as_ptr(&old);
            if !marked.iter().any(|m| std::ptr::addr_eq(m.as_ptr(), ptr)) {
                set_mark(&old, None);
            }
        }
        sel.marked = marked;
    });
}

pub(crate) fn active() -> bool {
    CURRENT.with(|slot| slot.borrow().is_some())
}

/// Clears the current selection, if any.
pub fn clear_selection() {
    let old = CURRENT.with(|slot| slot.borrow_mut().take());
    if let Some(sel) = old {
        for leaf in sel.marked.into_iter().filter_map(|w| w.upgrade()) {
            set_mark(&leaf, None);
        }
        if !sel.dragging {
            changed();
        }
    }
}

// Interactive elements return `Blocked` so clicking a Copy button preserves the selection.
pub(crate) fn press(root: &Element, x: i32, y: i32) -> bool {
    let found = find(root, x, y, None);
    if matches!(found, Found::Blocked) {
        return false;
    }
    clear_selection();
    let Found::Scope(scope, color) = found else { return false };
    let list = leaves(&scope);
    let Some((i, offset)) = position_at(&list, x, y) else { return false };
    let anchor = (Rc::downgrade(&list[i]), offset);
    LAST_SCOPE.with(|s| *s.borrow_mut() = Some((scope.clone(), color)));
    CURRENT.with(|slot| {
        *slot.borrow_mut() = Some(Selection {
            scope,
            color,
            focus: anchor.clone(),
            anchor,
            dragging: true,
            marked: Vec::new(),
        })
    });
    crate::element::blur();
    true
}

pub(crate) fn drag(x: i32, y: i32) -> bool {
    let scope = CURRENT.with(|slot| {
        slot.borrow().as_ref().filter(|s| s.dragging).map(|s| s.scope.clone())
    });
    let Some(scope) = scope else { return false };
    let list = leaves(&scope);
    if let Some((i, offset)) = position_at(&list, x, y) {
        CURRENT.with(|slot| {
            if let Some(sel) = slot.borrow_mut().as_mut() {
                sel.focus = (Rc::downgrade(&list[i]), offset);
            }
        });
        apply(Some(&list));
    }
    true
}

pub(crate) fn release() {
    let ended = CURRENT.with(|slot| {
        let mut slot = slot.borrow_mut();
        let sel = slot.as_mut().filter(|s| s.dragging)?;
        sel.dragging = false;
        Some(sel.anchor.1 == sel.focus.1 && sel.anchor.0.ptr_eq(&sel.focus.0))
    });
    match ended {
        Some(true) => clear_selection(),
        Some(false) => changed(),
        None => {}
    }
}

/// Double-click: grow a collapsed selection to the word under it.
pub(crate) fn select_word() {
    let target = CURRENT.with(|slot| {
        let slot = slot.borrow();
        let sel = slot.as_ref()?;
        (sel.anchor.0.ptr_eq(&sel.focus.0) && sel.anchor.1 == sel.focus.1)
            .then(|| (sel.anchor.0.upgrade(), sel.anchor.1))
    });
    let Some((Some(leaf), offset)) = target else { return };
    let (a, b) = text(&leaf).word_at(&leaf.box_, offset);
    CURRENT.with(|slot| {
        if let Some(sel) = slot.borrow_mut().as_mut() {
            sel.anchor = (Rc::downgrade(&leaf), a);
            sel.focus = (Rc::downgrade(&leaf), b);
        }
    });
    apply(None);
    changed();
}

/// Selects every text leaf of the most recently clicked scope.
pub fn select_all() -> bool {
    let Some((scope, color)) = LAST_SCOPE.with(|s| s.borrow().clone()) else { return false };
    let list = leaves(&scope);
    let (Some(first), Some(last)) = (list.first(), list.last()) else { return false };
    let end = text(last).sel_len(&last.box_);
    clear_selection();
    CURRENT.with(|slot| {
        *slot.borrow_mut() = Some(Selection {
            scope,
            color,
            anchor: (Rc::downgrade(first), 0),
            focus: (Rc::downgrade(last), end),
            dragging: false,
            marked: Vec::new(),
        })
    });
    apply(Some(&list));
    changed();
    true
}

/// What of an element marked `.copy_as(...)` a selection holds, when it is copied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyPart {
    /// The selected text of the element, as it would be copied without `copy_as`.
    pub plain: String,
    /// The selection holds all of the element's text.
    pub whole: bool,
    /// The selection holds nothing outside the element.
    pub alone: bool,
    /// Every text of the element in its order, selected or not; empty when `whole`.
    pub leaves: Vec<CopyLeaf>,
}

/// One text of a `CopyPart`: what is before the selection, in it and after it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CopyLeaf {
    pub before: String,
    pub inside: String,
    pub after: String,
}

/// The selected text as it reads on screen, whatever `copy_as` makes of it.
pub fn selected_plain_text() -> Option<String> {
    selection_said(false)
}

/// The selected text; leaves on separate visual rows are joined with newlines. An element
/// marked `.copy_as(f)` that the selection crosses gives `f`'s text for its part instead.
pub fn selected_text() -> Option<String> {
    selection_said(true)
}

fn selection_said(as_marked: bool) -> Option<String> {
    CURRENT.with(|slot| {
        let slot = slot.borrow();
        let sel = slot.as_ref()?;
        let list = leaves(&sel.scope);
        let (start, end) = ordered(sel, &list)?;
        let pieces: Vec<(LeafRc, usize, usize)> = list
            .iter()
            .enumerate()
            .take(end.0 + 1)
            .skip(start.0)
            .map(|(i, leaf)| {
                let (a, b) = leaf_span(i, start, end, text(leaf).sel_len(&leaf.box_));
                (leaf.clone(), a, b)
            })
            .collect();
        let paragraphs = paragraphs(&sel.scope);
        let mut out = String::new();
        let mut prev: Option<Rect> = None;
        let mut at = 0;
        while at < pieces.len() {
            let owner = copy_owner(&pieces[at].0, &sel.scope);
            let mut stop = at + 1;
            while stop < pieces.len() && same_owner(&copy_owner(&pieces[stop].0, &sel.scope), &owner) {
                stop += 1;
            }
            let group = &pieces[at..stop];
            let first = group[0].0.box_.rect.get();
            if let Some(p) = prev {
                if first.y >= p.y + p.h - 1 {
                    out.push('\n');
                } else if first.x > p.x + p.w + 1 {
                    out.push(' ');
                }
            }
            let plain = join(group, &paragraphs);
            let alone = group.len() == pieces.len();
            match owner.as_ref().filter(|_| as_marked) {
                Some(el) => out.push_str(&copied_as(el, group, plain, alone)),
                None => out.push_str(&plain),
            }
            prev = Some(group[group.len() - 1].0.box_.rect.get());
            at = stop;
        }
        (!out.is_empty()).then_some(out)
    })
}

fn join(pieces: &[(LeafRc, usize, usize)], paragraphs: &[Vec<LeafRc>]) -> String {
    let flow_of = |leaf: &LeafRc| paragraphs.iter().position(|words| words.len() > 1 && words.iter().any(|w| Rc::ptr_eq(w, leaf)));
    let mut out = String::new();
    let mut prev: Option<Rect> = None;
    let mut last_flow = None;
    for (leaf, a, b) in pieces {
        let node = text(leaf);
        let r = leaf.box_.rect.get();
        let flow = flow_of(leaf);
        let same = flow.is_some() && flow == std::mem::replace(&mut last_flow, flow);
        if let Some(p) = prev {
            if same {
                if spaced(p, r) {
                    out.push(' ');
                }
            } else if r.y >= p.y + p.h - 1 {
                out.push('\n');
            } else if r.x > p.x + p.w + 1 {
                out.push(' ');
            }
        }
        out.push_str(&node.sel_text(&leaf.box_, *a, *b));
        prev = Some(r);
    }
    out
}

/// The outermost holder of `leaf` below `scope` marked `.copy_as(...)`.
fn copy_owner(leaf: &LeafRc, scope: &Element) -> Option<Element> {
    let mut found = None;
    let mut parent = leaf.box_.link.parent();
    while let Some(node) = parent {
        if node.same(scope) {
            break;
        }
        if node.box_style().is_some_and(|s| s.copy_as.borrow().is_some()) {
            found = Some(node.clone());
        }
        parent = node.link().parent();
    }
    found
}

fn same_owner(a: &Option<Element>, b: &Option<Element>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.same(b),
        (None, None) => true,
        _ => false,
    }
}

fn copied_as(el: &Element, group: &[(LeafRc, usize, usize)], plain: String, alone: bool) -> String {
    let all = leaves(el);
    let (first, last) = (&group[0], &group[group.len() - 1]);
    let whole = all.first().is_some_and(|l| Rc::ptr_eq(l, &first.0))
        && all.last().is_some_and(|l| Rc::ptr_eq(l, &last.0))
        && first.1 == 0
        && last.2 >= text(&last.0).sel_len(&last.0.box_);
    let f = el.box_style().and_then(|s| s.copy_as.borrow().clone());
    match f {
        Some(f) => f(CopyPart { plain, whole, alone, leaves: if whole { Vec::new() } else { all.iter().map(|l| copy_leaf(l, group)).collect() } }),
        None => plain,
    }
}

fn copy_leaf(leaf: &LeafRc, group: &[(LeafRc, usize, usize)]) -> CopyLeaf {
    let node = text(leaf);
    let len = node.sel_len(&leaf.box_);
    let (a, b) = group.iter().find(|p| Rc::ptr_eq(&p.0, leaf)).map_or((len, len), |p| (p.1, p.2));
    let said = |a: usize, b: usize| if a < b { node.sel_text(&leaf.box_, a, b) } else { String::new() };
    CopyLeaf { before: said(0, a), inside: said(a, b), after: said(b, len) }
}

thread_local! {
    static ON_COPY: RefCell<Option<Rc<dyn Fn(&str) -> bool>>> = const { RefCell::new(None) };
}

/// Ctrl+C on a selection asks `f` first with the text it would copy: `true` means `f` wrote the
/// clipboard itself (rich copy: HTML next to the text), `false` lets vitreo write the text.
pub fn set_on_copy(f: impl Fn(&str) -> bool + 'static) {
    ON_COPY.with(|c| *c.borrow_mut() = Some(Rc::new(f)));
}

/// Ctrl+C / Ctrl+Insert copy a selection; Ctrl+A selects the last clicked scope.
pub(crate) fn key(vk: u32) -> bool {
    match vk {
        0x43 | 0x2D => match selected_text() {
            Some(text) => {
                let hook = ON_COPY.with(|c| c.borrow().clone());
                if !hook.is_some_and(|f| f(&text)) {
                    crate::win::set_clipboard_text(&text);
                }
                true
            }
            None => false,
        },
        0x41 if crate::element::focus_key().is_none() => select_all(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{column, label, row};

    fn layout(root: &Element) {
        crate::engine::layout_tree(root, 400, 300);
    }

    #[test]
    fn drag_selects_across_leaves_and_copies_with_newlines() {
        let first = label("hello world");
        let second = label("second line");
        let root = column([first.clone(), second.clone()]).selectable();
        layout(&root);
        let (r1, r2) = (first.rect(), second.rect());
        assert!(press(&root, r1.x + 1, r1.y + 1));
        assert!(drag(r2.x + r2.w + 20, r2.y + 1));
        release();
        assert_eq!(selected_text().as_deref(), Some("hello world\nsecond line"));
        clear_selection();
        assert_eq!(selected_text(), None);
    }

    #[test]
    fn an_element_marked_copy_as_gives_its_own_text_for_its_part() {
        let message = column([label("first para"), label("second para")])
            .copy_as(|part| if part.whole { "**markdown source**".into() } else { format!("<{}>", part.plain) });
        let after = label("after");
        let root = column([label("before"), message.clone(), after.clone()]).selectable();
        let Element::Container(c) = &root else { unreachable!() };
        for child in c.children.borrow().iter() {
            crate::engine::link_subtree(child, &root);
        }
        layout(&root);
        let first = leaves(&root)[0].box_.rect.get();
        let r = after.rect();
        assert!(press(&root, first.x + 1, first.y + 1));
        assert!(drag(r.x + r.w + 20, r.y + 1));
        release();
        assert_eq!(selected_text().as_deref(), Some("before\n**markdown source**\nafter"));
        let m = message.rect();
        assert!(press(&root, m.x + 1, m.y + m.h - 2));
        assert!(drag(r.x + r.w + 20, r.y + 1));
        release();
        assert_eq!(selected_text().as_deref(), Some("<second para>\nafter"));
        assert_eq!(selected_plain_text().as_deref(), Some("second para\nafter"));
        clear_selection();
    }

    #[test]
    fn a_part_says_which_of_its_texts_the_selection_holds() {
        let heard = Rc::new(RefCell::new(None));
        let told = heard.clone();
        let second = label("two words");
        let message = column([label("first"), second.clone(), label("third")]).copy_as(move |part| {
            *told.borrow_mut() = Some(part.clone());
            part.plain
        });
        let root = column([message.clone()]).selectable();
        crate::engine::link_subtree(&message, &root);
        layout(&root);
        let r = second.rect();
        assert!(press(&root, r.x + 1, r.y + 1));
        let four = crate::win::measure_text("two ", 14, 400).0;
        assert!(drag(r.x + four, r.y + 1));
        release();
        let said = selected_text().unwrap();
        let part = heard.borrow_mut().take().unwrap();
        assert!(part.alone && !part.whole);
        let leaf = |before: &str, inside: &str, after: &str| CopyLeaf { before: before.into(), inside: inside.into(), after: after.into() };
        assert_eq!(part.leaves.len(), 3);
        assert_eq!((&part.leaves[0], &part.leaves[2]), (&leaf("first", "", ""), &leaf("third", "", "")));
        assert_eq!(part.leaves[1], leaf("", &said, &"two words"[said.len()..]));
        clear_selection();
    }

    #[test]
    fn styled_runs_select_with_plain_text_and_links_keep_their_clicks() {
        let clicked = crate::signal(false);
        let first = label("intro");
        let styled = crate::rich(vec![
            crate::Span::new("fn ").weight(600),
            crate::Span::new("main").mono(),
            crate::Span::new(" docs").on_click(move || clicked.set(true)),
        ]);
        let root = column([first.clone(), styled.clone()]).selectable();
        layout(&root);
        let (r1, r2) = (first.rect(), styled.rect());
        assert!(press(&root, r1.x + 1, r1.y + 1));
        assert!(drag(r2.x + r2.w + 20, r2.y + 1));
        release();
        assert_eq!(selected_text().as_deref(), Some("intro\nfn main docs"));
        clear_selection();
        assert!(!press(&root, r2.x + r2.w - 2, r2.y + 1), "a link press is not a selection");
    }

    #[test]
    fn click_without_drag_leaves_no_selection_and_buttons_block() {
        let text = label("plain");
        let clickable = row([label("go")]).on_click(|| {});
        let root = column([text.clone(), clickable.clone()]).selectable();
        layout(&root);
        let r = text.rect();
        assert!(press(&root, r.x + 1, r.y + 1));
        release();
        assert_eq!(selected_text(), None);
        let c = clickable.rect();
        assert!(!press(&root, c.x + 1, c.y + 1));
    }

    #[test]
    fn pressing_a_button_keeps_the_selection() {
        let text = label("keep me");
        let button = row([label("copy")]).on_click(|| {});
        let root = column([column([text.clone()]).selectable(), button.clone()]);
        layout(&root);
        let r = text.rect();
        assert!(press(&root, r.x + 1, r.y + 1));
        select_word();
        release();
        assert_eq!(selected_text().as_deref(), Some("keep"));
        let b = button.rect();
        assert!(!press(&root, b.x + 1, b.y + 1));
        assert_eq!(selected_text().as_deref(), Some("keep"));
        clear_selection();
    }

    #[test]
    fn double_click_selects_word_and_select_all_covers_scope() {
        let text = label("alpha beta");
        let root = column([text.clone(), label("gamma")]).selectable();
        layout(&root);
        let r = text.rect();
        assert!(press(&root, r.x + 1, r.y + 1));
        select_word();
        release();
        assert_eq!(selected_text().as_deref(), Some("alpha"));
        assert!(select_all());
        assert_eq!(selected_text().as_deref(), Some("alpha beta\ngamma"));
        clear_selection();
    }

    #[test]
    fn unselectable_text_is_skipped() {
        let gutter = label("12").unselectable();
        let code = label("let x");
        let root = column([row([gutter, code.clone()])]).selectable();
        layout(&root);
        let r = code.rect();
        assert!(press(&root, r.x + 1, r.y + 1));
        release();
        assert!(select_all());
        assert_eq!(selected_text().as_deref(), Some("let x"));
        clear_selection();
    }

    #[test]
    fn text_outside_a_scope_is_not_selectable() {
        let text = label("static");
        let root = column([text.clone()]);
        layout(&root);
        let r = text.rect();
        assert!(!press(&root, r.x + 1, r.y + 1));
    }
}
