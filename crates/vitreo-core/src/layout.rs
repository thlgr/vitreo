use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use crate::element::{
    Align, ContainerKind, ContainerNode, Element, GridItem, GridTracks, Justify, LayoutKey,
    NaturalHeight, Rect, Track, NOT_PATCHABLE,
};
use crate::style::ScrollShift;

#[derive(Clone, Copy)]
struct LayoutItem {
    index: usize,
    base: i32,
    floor: i32,
    flex: i32,
    size: i32,
    frozen: bool,
}

thread_local! {
    static SCRATCH: RefCell<Vec<Vec<LayoutItem>>> = const { RefCell::new(Vec::new()) };
}

struct Scratch(Vec<LayoutItem>);

impl Scratch {
    fn take(cap: usize) -> Self {
        let mut v = SCRATCH.with(|pool| pool.borrow_mut().pop()).unwrap_or_default();
        v.clear();
        if v.capacity() < cap {
            v.reserve(cap - v.len());
        }
        Self(v)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let mut v = std::mem::take(&mut self.0);
        v.clear();
        SCRATCH.with(|pool| {
            let mut pool = pool.borrow_mut();
            if pool.len() < 16 {
                pool.push(v);
            }
        });
    }
}

#[cfg(test)]
thread_local! {
    /// What the layouts run on this thread cost: (nodes moved, leaves laid out).
    pub(crate) static COST: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) };
    /// Containers the layouts run on this thread laid out (not kept).
    pub(crate) static LAID: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// The relayout boundaries laid out alone, by `engine::id_of`.
    pub(crate) static ALONE: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub(crate) fn wrap_words(value: &str, width: i32, measure: impl FnMut(&str) -> i32) -> Vec<(String, i32)> {
    let mut lines = Vec::new();
    wrap_from(value, 0, width, measure, |line, w, _| lines.push((line, w)));
    lines
}

pub(crate) fn wrap_words_ranged(value: &str, width: i32, measure: impl FnMut(&str) -> i32) -> Vec<(String, i32, Range<usize>)> {
    let mut lines = Vec::new();
    wrap_from(value, 0, width, measure, |line, w, range| lines.push((line, w, range)));
    lines
}

pub(crate) fn rewrap_words(
    old_value: &str,
    mut old: Vec<(String, i32, Range<usize>)>,
    value: &str,
    width: i32,
    measure: impl FnMut(&str) -> i32,
) -> Vec<(String, i32, Range<usize>)> {
    // A line depends only on its own words and the next line's first word, so lines before the diff stay identical.
    let kept = kept_lines(old_value, &old, value);
    let from = if kept == 0 { 0 } else { old[kept].2.start };
    old.truncate(kept);
    wrap_from(value, from, width, measure, |line, w, range| old.push((line, w, range)));
    old
}

pub(crate) fn kept_lines(old_value: &str, old: &[(String, i32, Range<usize>)], value: &str) -> usize {
    let same = common_prefix(old_value, value);
    // The character after the word is part of what ends it (a break, or what follows a hyphen).
    let decided = |end: usize| end + old_value[end..].chars().next().map_or(1, char::len_utf8);
    old.get(1..).map_or(0, |next| {
        next.partition_point(|l| next_word(old_value, l.2.start).is_some_and(|word| decided(word.end) <= same))
    })
}

// Measure words individually for cross-width cache reuse; rounded-up sums only err wide,
// so whole-line measurement is only needed when the estimate exceeds `width` or on line finish.
fn wrap_from(
    value: &str,
    from: usize,
    width: i32,
    mut measure: impl FnMut(&str) -> i32,
    mut push: impl FnMut(String, i32, Range<usize>),
) {
    let space_w = measure(" ");
    let mut line = String::new();
    let mut line_w = 0;
    let mut exact = true;
    let mut range = from..from;
    let mut at = from;
    while let Some(word) = next_word(value, at) {
        at = word.end;
        let text = &value[word.clone()];
        let word_w = measure(text);
        if line.is_empty() {
            line.push_str(text);
            (line_w, exact) = (word_w, true);
            range = word;
            continue;
        }
        let end = line.len();
        // The parts of a word that may break after a hyphen follow each other without a space.
        let spaced = word.start > range.end;
        if spaced {
            line.push(' ');
        }
        line.push_str(text);
        let estimate = line_w + if spaced { space_w } else { 0 } + word_w;
        if estimate <= width {
            (line_w, exact) = (estimate, false);
            range.end = word.end;
            continue;
        }
        let joined = measure(&line);
        if joined <= width {
            (line_w, exact) = (joined, true);
            range.end = word.end;
            continue;
        }
        line.truncate(end);
        let finished = if exact { line_w } else { measure(&line) };
        push(std::mem::replace(&mut line, text.to_string()), finished, std::mem::replace(&mut range, word));
        (line_w, exact) = (word_w, true);
    }
    let finished = if exact { line_w } else { measure(&line) };
    push(line, finished, range);
}

fn is_break(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

pub(crate) fn hyphen_break(value: &str, at: usize) -> bool {
    let hyphen = at >= 2 && value.as_bytes()[at - 1] == b'-';
    hyphen
        && value[..at - 1].chars().next_back().is_some_and(char::is_alphanumeric)
        && value[at..].chars().next().is_some_and(char::is_alphanumeric)
}

fn next_word(value: &str, at: usize) -> Option<Range<usize>> {
    let bytes = value.as_bytes();
    let start = at + bytes[at..].iter().position(|&b| !is_break(b))?;
    let end = (start + 1..bytes.len()).find(|&i| is_break(bytes[i]) || (bytes[i - 1] == b'-' && hyphen_break(value, i)));
    Some(start..end.unwrap_or(bytes.len()))
}

type WrappedLine = (String, i32, Range<usize>);

pub(crate) fn shape_lines(
    value: &str,
    lines: Vec<WrappedLine>,
    style: crate::element::TextWrap,
    width: i32,
    measure: impl FnMut(&str) -> i32,
) -> Vec<WrappedLine> {
    use crate::element::TextWrap;
    match style {
        TextWrap::Wrap => lines,
        TextWrap::Pretty => without_orphan(value, lines, width, measure),
        TextWrap::Balance => balanced(value, lines, width, measure),
    }
}

fn without_orphan(value: &str, mut lines: Vec<WrappedLine>, width: i32, mut measure: impl FnMut(&str) -> i32) -> Vec<WrappedLine> {
    let [.., (_, _, before), (_, last_w, last)] = lines.as_slice() else { return lines };
    let alone = next_word(value, last.start).is_some_and(|word| word.end >= last.end);
    if !alone || last_w.saturating_mul(3) >= width {
        return lines;
    }
    let words: Vec<Range<usize>> =
        std::iter::successors(next_word(value, before.start), |w| next_word(value, w.end)).take_while(|w| w.end <= before.end).collect();
    let [.., stays, moves] = words.as_slice() else { return lines };
    let mut one_line = |from: usize, to: usize| {
        let mut line = None;
        wrap_from(&value[..to], from, i32::MAX, &mut measure, |text, w, range| line = Some((text, w, range)));
        line
    };
    let (Some(shorter), Some(longer)) = (one_line(before.start, stays.end), one_line(moves.start, last.end)) else { return lines };
    if longer.1 <= width {
        lines.truncate(lines.len() - 2);
        lines.extend([shorter, longer]);
    }
    lines
}

/// Binary-searches the narrowest width keeping the same line count (capped at 6 lines like CSS).
fn balanced(value: &str, lines: Vec<WrappedLine>, width: i32, mut measure: impl FnMut(&str) -> i32) -> Vec<WrappedLine> {
    let count = lines.len();
    if !(2..=6).contains(&count) {
        return lines;
    }
    let (mut lo, mut hi, mut best) = (0, width, lines);
    while lo + 1 < hi {
        let mid = lo + (hi - lo) / 2;
        let tried = wrap_words_ranged(value, mid, &mut measure);
        if tried.len() <= count && tried.iter().all(|l| l.1 <= mid) {
            (hi, best) = (mid, tried);
        } else {
            lo = mid;
        }
    }
    best
}

fn common_prefix(a: &str, b: &str) -> usize {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let n = a.len().min(b.len());
    let mut i = 0;
    // Blocks first: slice equality is a memcmp.
    while i + 64 <= n && a[i..i + 64] == b[i..i + 64] {
        i += 64;
    }
    i + a[i..n].iter().zip(&b[i..n]).take_while(|(x, y)| x == y).count()
}

pub(crate) fn truncate_at(
    value: &str, max_width: i32, place: crate::element::Ellipsis, mut measure: impl FnMut(&str) -> i32,
) -> (std::borrow::Cow<'_, str>, i32) {
    use crate::element::Ellipsis;
    let from = match place {
        Ellipsis::End => return truncate_ellipsis(value, max_width, measure),
        Ellipsis::Start => 0,
        Ellipsis::Before(tail) => match usize::from(tail).checked_sub(1).map(|n| value.char_indices().rev().nth(n)) {
            None | Some(None) | Some(Some((0, _))) => return truncate_ellipsis(value, max_width, measure),
            Some(Some((at, _))) => at,
        },
    };
    let full_w = measure(value);
    if full_w <= max_width {
        return (value.into(), full_w);
    }
    let (body, tail) = if place == Ellipsis::Start { (value, "") } else { value.split_at(from) };
    let bounds: Vec<usize> = body.char_indices().map(|(i, _)| i).chain([body.len()]).collect();
    let shown = |kept: usize| match place {
        Ellipsis::Start => format!("…{}", &body[bounds[bounds.len() - 1 - kept]..]),
        _ => format!("{}…{tail}", &body[..bounds[kept]]),
    };
    let (mut lo, mut hi) = (0usize, bounds.len().saturating_sub(2));
    let mut best = shown(0);
    let mut best_w = measure(&best);
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let candidate = shown(mid);
        let w = measure(&candidate);
        if w <= max_width {
            (lo, best, best_w) = (mid, candidate, w);
        } else {
            hi = mid - 1;
        }
    }
    (best.into(), best_w)
}

pub(crate) fn clamped_line(line: &str, max_width: i32, mut measure: impl FnMut(&str) -> i32) -> (String, i32) {
    let whole = format!("{}…", line.trim_end());
    let w = measure(&whole);
    if w <= max_width {
        return (whole, w);
    }
    // `line` fits on its own, so the search is told of text that does not.
    let (cut, w) = truncate_ellipsis(&whole, max_width, measure);
    (cut.into_owned(), w)
}

pub(crate) fn truncate_ellipsis(value: &str, max_width: i32, mut measure: impl FnMut(&str) -> i32) -> (std::borrow::Cow<'_, str>, i32) {
    let full_w = measure(value);
    if full_w <= max_width {
        return (value.into(), full_w);
    }
    if max_width <= 0 {
        return ("".into(), 0);
    }
    let ell_w = measure("…");
    if ell_w > max_width {
        return ("".into(), 0);
    }
    let boundaries: Vec<usize> = value.char_indices().map(|(i, _)| i).collect();
    let mut lo = 0usize;
    let mut hi = boundaries.len().saturating_sub(1);
    let mut best = ("…".to_string(), ell_w);
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let mut cand = String::with_capacity(boundaries[mid] + 3);
        cand.push_str(&value[..boundaries[mid]]);
        cand.push('…');
        let w = measure(&cand);
        if w <= max_width {
            lo = mid;
            best = (cand, w);
        } else {
            hi = mid - 1;
        }
    }
    (best.0.into(), best.1)
}

pub(crate) fn room_taken(el: &Element) -> i32 {
    if el.hidden() { return 0; }
    el.rect().h + margin_top(el) + margin_bottom(el)
}

fn margin_top(el: &Element) -> i32 {
    el.with_box(|s| s.margin_top.get())
}
fn margin_right(el: &Element) -> i32 {
    el.with_box(|s| s.margin_right.get())
}
fn margin_bottom(el: &Element) -> i32 {
    el.with_box(|s| s.margin_bottom.get())
}
fn margin_left(el: &Element) -> i32 {
    el.with_box(|s| s.margin_left.get())
}
fn flex_of(el: &Element) -> i32 {
    el.with_box(|s| s.flex.get())
}
fn stretch_of(el: &Element) -> bool {
    el.with_box(|s| s.stretch.get())
}

fn flow(c: &ContainerNode) -> Vec<Element> {
    c.children
        .borrow()
        .iter()
        .filter(|k| !k.hidden() && k.abs().is_none())
        .cloned()
        .collect()
}

pub fn natural_w(el: &Element) -> i32 {
    if el.hidden() {
        return 0;
    }
    match el {
        Element::Show(n) => return natural_w(&n.inner),
        Element::Reactive(n) => return natural_w(&n.inner.borrow()),
        _ => {}
    }
    let style = el.box_style().unwrap();
    if let Some(width) = style.w.get() {
        return clamp_w(style, width);
    }
    match el {
        Element::Leaf(leaf) => clamp_w(style, leaf.state.natural_width(&leaf.box_)),
        Element::Container(c) => {
            if let Some(width) = c.natural_w.get() {
                return width;
            }
            if c.kind == ContainerKind::Grid {
                let width = clamp_w(style, natural_w_grid(c) + style.pad_h() + style.scrollbar_gutter.get());
                c.natural_w.set(Some(width));
                return width;
            }
            if c.kind == ContainerKind::Table {
                let width = clamp_w(style, natural_w_table(c) + style.pad_h() + style.scrollbar_gutter.get());
                c.natural_w.set(Some(width));
                return width;
            }
            let children = c.children.borrow();
            let in_flow = children.iter().filter(|k| !k.hidden() && k.abs().is_none());
            let inner = if c.vertical {
                in_flow
                    .map(|k| natural_w(k) + margin_left(k) + margin_right(k))
                    .max()
                    .unwrap_or(0)
            } else {
                let mut sum = 0;
                let mut count = 0;
                for k in in_flow {
                    sum += natural_w(k) + margin_left(k) + margin_right(k);
                    count += 1;
                }
                sum + c.gap.get() * (count - 1).max(0)
            };
            let width = clamp_w(style, inner + style.pad_h() + style.scrollbar_gutter.get());
            c.natural_w.set(Some(width));
            width
        }
        _ => unreachable!(),
    }
}

/// True if no ancestor layout depends on `el`'s natural width.
pub(crate) fn width_unasked(el: &Element) -> bool {
    if el.abs().is_some() {
        return false;
    }
    let mut holder = true;
    let mut parent = el.link().parent();
    while let Some(node) = parent {
        if let Element::Container(c) = &node {
            if (holder && (!c.vertical || c.kind != ContainerKind::Flex))
                || matches!(c.kind, ContainerKind::Grid | ContainerKind::Table)
                || c.natural_w.get().is_some()
            {
                return false;
            }
            holder = false;
        }
        parent = node.link().parent();
    }
    true
}

fn natural_w_for_parent(el: &Element, available: i32) -> i32 {
    let max_full = match el {
        Element::Leaf(leaf) => leaf.state.caps_to_parent(),
        Element::Show(n) => return natural_w_for_parent(&n.inner, available),
        Element::Reactive(n) => return natural_w_for_parent(&n.inner.borrow(), available),
        _ => false,
    };
    let width = natural_w(el);
    if max_full && available > 0 { width.min(available) } else { width }
}

pub(crate) fn shift_flow(el: &Element, dy: i32) {
    shift(el, 0, dy);
}

pub(crate) fn shift(el: &Element, dx: i32, dy: i32) {
    if dx == 0 && dy == 0 {
        return;
    }
    shift_nodes(el, dx, dy, crate::engine::touching());
}

fn shift_nodes(el: &Element, dx: i32, dy: i32, note: bool) {
    crate::stats::work::add(crate::stats::work::MOVED, 1);
    #[cfg(test)]
    COST.with(|cost| cost.set((cost.get().0 + 1, cost.get().1)));
    match el {
        Element::Container(c) => {
            let note = note && crate::engine::moved(el, dx, dy);
            let r = c.rect.get();
            c.rect.set(Rect { x: r.x + dx, y: r.y + dy, w: r.w, h: r.h });
            for child in c.children.borrow().iter() {
                if !child.hidden() {
                    shift_nodes(child, dx, dy, note);
                }
            }
        }
        Element::Show(n) => shift_nodes(&n.inner, dx, dy, note),
        Element::Reactive(n) => {
            let inner = n.inner.borrow();
            shift_nodes(&inner, dx, dy, note);
            n.rect.set(inner.rect());
        }
        _ => {
            if note { crate::engine::moved(el, dx, dy); }
            let r = el.rect();
            el.set_rect(Rect { x: r.x + dx, y: r.y + dy, w: r.w, h: r.h });
        }
    }
}

fn layout_abs(c: &Rc<ContainerNode>, bg: u32) {
    if !c.may_hold_abs() { return; }
    let r = c.rect.get();
    let kids: Vec<Element> = c
        .children
        .borrow()
        .iter()
        .filter(|k| !k.hidden() && k.abs().is_some())
        .cloned()
        .collect();
    for k in kids {
        if c.top_layer.get() {
            if let Some((anchor, placement)) = crate::popup::anchor_of(crate::engine::id_of(&k)) {
                layout_anchored(&k, anchor, placement, r, bg);
                continue;
            }
        }
        let a = k.abs().unwrap();
        let (ml, mr, mt, mb) = (margin_left(&k), margin_right(&k), margin_top(&k), margin_bottom(&k));
        let (fixed_w, fixed_h) = k.with_box(|s| (s.w.get(), s.h.get()));
        let w = fixed_w.unwrap_or_else(|| {
            if let (Some(left), Some(right)) = (a.left, a.right) {
                (r.w - left - right - ml - mr).max(0)
            } else {
                natural_w_for_parent(&k, r.w)
            }
        });
        let h = fixed_h.or_else(|| match (a.top, a.bottom) {
            (Some(top), Some(bottom)) => Some((r.h - top - bottom - mt - mb).max(0)),
            _ => None,
        });
        let x = if let Some(l) = a.left {
            r.x + l + ml
        } else if let Some(rt) = a.right {
            r.x + r.w - rt - w - mr
        } else {
            r.x
        };
        let y = if let Some(t) = a.top {
            r.y + t + mt
        } else if let Some(b) = a.bottom {
            let nh = measure(&k, x, r.y, w, bg);
            let hh = h.map(|v| k.with_box(|s| clamp_h(s, v))).unwrap_or(nh);
            r.y + r.h - b - hh - mb
        } else {
            r.y
        };
        layout(&k, x, y, w, h, bg);
    }
}

fn layout_anchored(k: &Element, anchor: Rect, placement: crate::popup::Placement, view: Rect, bg: u32) {
    let w = k.with_box(|s| s.w.get()).unwrap_or_else(|| natural_w_for_parent(k, view.w).min(view.w));
    let h = measure(k, view.x, view.y, w, bg);
    let (x, y) = crate::popup::place(anchor, (w, h), view, placement);
    layout(k, x, y, w, None, bg);
}

fn layout_container(c: &Rc<ContainerNode>, x: i32, y: i32, w: i32, h: Option<i32>, parent_bg: u32) -> i32 {
    let bg = c.bg.get().unwrap_or(parent_bg);
    let cw = clamp_w(c, c.w.get().unwrap_or(w));
    let ch_opt = c.h.get().or(h).map(|v| clamp_h(c, v));
    let scroll = c.scroll.get().map(|s| s.get_untracked()).unwrap_or(0);
    let key = LayoutKey { width: cw, height: ch_opt, parent_bg: bg, scroll };
    if c.layout_key.get() == Some(key) || placed_as_measured(c, key) {
        c.layout_key.set(Some(key));
        // A child restacked without changing the layout: this is where it is looked at again.
        if !c.children_known() { c.note_children(); }
        crate::stats::work::add(crate::stats::work::KEPT, 1);
        let r = c.rect.get();
        if x != r.x || y != r.y {
            shift(&Element::Container(c.clone()), x - r.x, y - r.y);
        }
        return r.h;
    }
    crate::stats::work::add(crate::stats::work::LAID, 1);
    #[cfg(test)]
    LAID.with(|laid| laid.set(laid.get() + 1));
    let height = layout_container_inner(c, x, y, w, h, parent_bg);
    c.layout_key.set(Some(key));
    height
}

/// True when placing a measured container at its own height needs no second pass (no flex/stretch children).
fn placed_as_measured(c: &ContainerNode, key: LayoutKey) -> bool {
    let Some(LayoutKey { width, height: None, parent_bg, scroll }) = c.layout_key.get() else {
        return false;
    };
    if (width, parent_bg, scroll) != (key.width, key.parent_bg, key.scroll)
        || key.height != Some(c.rect.get().h)
        || c.h.get().is_some()
    {
        return false;
    }
    if c.kind == ContainerKind::Grid {
        return false;
    }
    if c.kind == ContainerKind::Table {
        return true;
    }
    if !c.vertical && c.wrap.get() {
        return true;
    }
    if !c.children_known() { c.note_children(); }
    c.rigid()
}

fn across(align: Align, free: i32) -> i32 {
    match align {
        Align::Start => 0,
        Align::Center => (free / 2).max(0),
        Align::End => free.max(0),
    }
}

/// Places `k` using its previous width to predict aligned x, avoiding a post-layout subtree shift.
fn place_child(c: &ContainerNode, k: &Element, x0: i32, top: i32, room: i32, height: i32, bg: u32) {
    let align = c.align.get();
    layout(k, x0 + across(align, room - k.rect().w), top, room, Some(height), bg);
    cut(k, room);
    let r = k.rect();
    let dx = x0 + across(align, room - r.w) - r.x;
    if dx != 0 {
        shift(k, dx, 0);
    }
}

fn settle_child(c: &ContainerNode, k: &Element, left: i32, top: i32, inner_w: i32, bg: u32) -> i32 {
    let x0 = left + margin_left(k);
    let room = (inner_w - margin_left(k) - margin_right(k)).max(0);
    let measured = measure(k, x0 + across(c.align.get(), room - k.rect().w), top, room, bg);
    let height = k.with_box(|s| clamp_h(s, measured));
    place_child(c, k, x0, top, room, height, bg);
    height
}

fn finish_scroll(c: &Rc<ContainerNode>, used: i32, ch: i32) {
    let Some(sig) = c.scroll.get() else { return };
    let content_h = used + c.pad_v();
    let max_scroll = (content_h - ch).max(0);
    c.cold_mut().set(|c| &c.scroll_max, max_scroll);
    let raw = sig.get();
    let sy = if raw < 0 { max_scroll.saturating_add(raw).max(0) } else { raw.min(max_scroll) };
    if raw < 0 && max_scroll > 0 && sy != raw {
        sig.set(sy);
    }
    set_scroll(c, sy);
}

/// Fast-path partial relayout for rigid `Justify::Start` columns: re-lays out `[from, to)` and shifts trailing siblings.
fn relayout_changed(c: &Rc<ContainerNode>, x: i32, y: i32, w: i32, h: Option<i32>, parent_bg: u32) -> Option<i32> {
    if c.kind != ContainerKind::Flex {
        return None;
    }
    let (from, to) = c.changed.replace((0, 0));
    let bg = c.bg.get().unwrap_or(parent_bg);
    let patchable = c.patchable.get();
    // Refresh children flags if invalidated (e.g. lazy row toggle) before checking rigidity.
    if from < to && !c.children_known() { c.note_children(); }
    if from >= to || patchable == NOT_PATCHABLE || patchable != bg || !c.rigid() || !matches!(c.justify.get(), Justify::Start) {
        return None;
    }
    let cw = clamp_w(c, c.w.get().unwrap_or(w));
    let was = c.rect.get();
    if was.w != cw {
        return None;
    }
    let (from, to) = (from as usize, (to as usize).min(c.children.borrow().len()));
    let in_flow = |k: &Element| !k.hidden() && k.abs().is_none();
    if from >= to || c.children.borrow()[from..to].iter().any(|k| in_flow(k) && flex_of(k) > 0) {
        return None;
    }
    crate::stats::work::add(crate::stats::work::PATCHED, 1);
    shift(&Element::Container(c.clone()), x - was.x, y - was.y);
    set_scroll(c, 0);
    let (px, py, gap) = (c.pad_left(), c.pad_top(), c.gap.get());
    let inner_w = (cw - c.pad_h() - c.scrollbar_gutter.get()).max(0);
    let children = c.children.borrow();
    let below = |k: &Element| { let r = k.rect(); r.y + r.h + margin_bottom(k) };
    let before = children[..from].iter().rev().find(|k| in_flow(k));
    let mut cursor = before.map_or(y + py, below);
    let mut first = before.is_none();
    for (i, k) in children.iter().enumerate().skip(from) {
        if !in_flow(k) {
            continue;
        }
        if !first {
            cursor += gap;
        }
        first = false;
        cursor += margin_top(k);
        if i < to {
            cursor += settle_child(c, k, x + px, cursor, inner_w, bg) + margin_bottom(k);
            continue;
        }
        let r = k.rect();
        // Standing where it would be put: so is every child after it.
        if r.y == cursor {
            break;
        }
        shift(k, 0, cursor - r.y);
        cursor += r.h + margin_bottom(k);
    }
    let used = children.iter().rev().find(|k| in_flow(k)).map_or(0, |last| below(last) - (y + py));
    drop(children);
    let ch = c.h.get().or(h).map(|v| clamp_h(c, v)).unwrap_or_else(|| clamp_h(c, used + c.pad_v()));
    c.rect.set(Rect { x, y, w: cw, h: ch });
    c.note_size();
    c.trim_child_index(from);
    layout_abs(c, bg);
    finish_scroll(c, used, ch);
    Some(ch)
}

fn scroll_across(c: &ContainerNode, s: crate::signal::Signal<crate::element::ScrollX>, px: i32, view: i32) -> (i32, i32) {
    let children = c.children.borrow();
    let in_flow = children.iter().filter(|k| !k.hidden() && k.abs().is_none());
    let wants = |k: &Element| k.with_box(|s| s.min_w.get()).unwrap_or_else(|| natural_w(k));
    let content = in_flow.map(|k| wants(k) + margin_left(k) + margin_right(k)).max().unwrap_or(0).max(view);
    let was = s.get_untracked();
    let now = crate::element::ScrollX { at: was.at.clamp(0, content - view), view, content };
    if was != now {
        // After this layout, which already has it right: the write is for who draws a scrollbar.
        crate::win::defer(move || {
            let at = s.with_untracked(|s| s.at).clamp(0, now.max());
            s.set(crate::element::ScrollX { at, ..now });
        });
    }
    (px - now.at, content)
}

fn layout_container_inner(c: &Rc<ContainerNode>, x: i32, y: i32, w: i32, h: Option<i32>, parent_bg: u32) -> i32 {
    if crate::engine::touching() {
        crate::engine::laid(&Element::Container(c.clone()));
    }
    if c.scroll_x.get().is_none() {
        if let Some(height) = relayout_changed(c, x, y, w, h, parent_bg) {
            return height;
        }
    }
    c.patchable.set(NOT_PATCHABLE);
    c.clear_child_index();
    c.note_children();
    set_scroll(c, 0);
    let bg = c.bg.get().unwrap_or(parent_bg);
    let gap = c.gap.get();
    let (px, py) = (c.pad_left(), c.pad_top());
    let cw = clamp_w(c, c.w.get().unwrap_or(w));
    let ch_opt = c.h.get().or(h).map(|v| clamp_h(c, v));
    let inner_w = (cw - c.pad_h() - c.scrollbar_gutter.get()).max(0);

    if c.kind == ContainerKind::Grid {
        return layout_grid(c, x, y, cw, ch_opt, bg);
    }
    if c.kind == ContainerKind::Table {
        return layout_table(c, x, y, cw, ch_opt, bg);
    }
    if !c.vertical && c.wrap.get() {
        let kids = flow(c);
        return layout_wrapped(c, &kids, x, y, cw, ch_opt, bg);
    }
    let (px, inner_w) = match c.scroll_x.get() {
        Some(s) => scroll_across(c, s, px, inner_w),
        None => (px, inner_w),
    };
    if c.vertical {
        let scroller = c.scroll.get().is_some();
        let align = c.align.get();
        let justify = c.justify.get();
        let children = c.children.borrow();
        let mut scratch = Scratch::take(children.len());
        let items = &mut scratch.0;
        let mut fixed = 0;
        let mut content = 0;
        let mut has_flex = false;
        // Measure at predicted y so subsequent placement avoids shifting the child's subtree.
        let mut likely_y = y + py;
        for (index, k) in children.iter().enumerate() {
            if k.hidden() || k.abs().is_some() {
                continue;
            }
            if !items.is_empty() {
                fixed += gap;
                likely_y += gap;
            }
            let mt = margin_top(k);
            let mb = margin_bottom(k);
            let ml = margin_left(k);
            let mr = margin_right(k);
            fixed += mt + mb;
            likely_y += mt;
            let kw = (inner_w - ml - mr).max(0);
            let kx = x + px + ml + across(align, kw - k.rect().w);
            let flex = flex_of(k);
            let flexed = ch_opt.is_some() && flex > 0;
            let base = if flexed { 0 } else { measure(k, kx, likely_y, kw, bg) };
            // Inside scroll containers flex items keep CSS min-height: auto so content overflows and scrolls;
            // elsewhere they default to min-height: 0.
            let floor = k.with_box(|s| s.min_h.get()).unwrap_or_else(|| {
                if flexed && scroller && !clips_content(k) { measure(k, kx, likely_y, kw, bg) } else { 0 }
            });
            let size = base.max(floor);
            likely_y += size + mb;
            content += size;
            has_flex |= flex > 0;
            items.push(LayoutItem { index, base, floor, flex, size, frozen: flex == 0 });
        }
        let ch = ch_opt.unwrap_or_else(|| clamp_h(c, fixed + content + c.pad_v()));
        let inner_h = (ch - c.pad_v()).max(0);
        if has_flex {
            grow_in_place(items, inner_h - fixed);
        }
        // CSS: a flex item stops growing at its max size; the rest stays free for `justify`.
        let mut used = fixed;
        for item in items.iter_mut() {
            if let Some(cap) = children[item.index].with_box(|s| s.max_h.get()) {
                item.size = item.size.min(cap.max(0)).max(item.floor);
            }
            used += item.size;
        }
        let leftover = (inner_h - used).max(0);
        let len = items.len();
        let mut cursor = y + py;
        for (i, item) in items.iter().enumerate() {
            let k = &children[item.index];
            if i > 0 {
                cursor += gap;
            }
            cursor += margin_top(k);
            let extra = justify_offset(justify, leftover, i, len);
            let ml = margin_left(k);
            let offered_w = (inner_w - ml - margin_right(k)).max(0);
            place_child(c, k, x + px + ml, cursor + extra, offered_w, item.size, bg);
            cursor += item.size + margin_bottom(k);
        }
        drop(scratch);
        drop(children);
        c.rect.set(Rect { x, y, w: cw, h: ch });
        c.note_size();
        layout_abs(c, bg);
        finish_scroll(c, used, ch);
        if c.rigid() && matches!(justify, Justify::Start) {
            c.patchable.set(bg);
        }
        ch
    } else {
        let cw = if c.w.get().is_none() && w <= 0 {
            clamp_w(c, natural_w(&Element::Container(c.clone())))
        } else {
            cw
        };
        let inner_w = (cw - c.pad_h() - c.scrollbar_gutter.get()).max(0);
        let align = c.align.get();
        let justify = c.justify.get();
        let children = c.children.borrow();
        let mut scratch = Scratch::take(children.len());
        let items = &mut scratch.0;
        let mut fixed = 0;
        let mut has_flex = false;
        for (index, k) in children.iter().enumerate() {
            if k.hidden() || k.abs().is_some() {
                continue;
            }
            if !items.is_empty() {
                fixed += gap;
            }
            fixed += margin_left(k) + margin_right(k);
            let flex = flex_of(k);
            let base = if flex > 0 { 0 } else { natural_w_for_parent(k, inner_w) };
            let floor = k.with_box(|s| s.min_w.get()).unwrap_or(0);
            has_flex |= flex > 0;
            items.push(LayoutItem { index, base, floor, flex, size: base.max(floor), frozen: flex == 0 });
        }
        if has_flex {
            grow_in_place(items, inner_w - fixed);
        }
        let mut total = fixed;
        for item in items.iter_mut() {
            if let Some(cap) = children[item.index].with_box(|s| s.max_w.get()) {
                item.size = item.size.min(cap.max(0)).max(item.floor);
            }
            total += item.size;
        }
        let over = total - inner_w;
        let squeezed = over > 0;
        if squeezed {
            fit(&children, items, over);
            total = fixed + items.iter().map(|it| it.size).sum::<i32>();
        }
        let leftover = (inner_w - total).max(0);
        let inner_h_opt = ch_opt.map(|v| (v - c.pad_v()).max(0));
        // Predict cross-axis offset from prior heights to avoid post-layout shifts.
        let drop_of = |k: &Element, inner_h: i32| {
            if stretch_of(k) { 0 } else { across(align, inner_h - k.rect().h - margin_top(k) - margin_bottom(k)) }
        };
        let likely_h = inner_h_opt.unwrap_or((c.rect.get().h - c.pad_v()).max(0));
        let len = items.len();
        let mut cursor = x + px;
        let mut maxh = 0;
        for (i, item) in items.iter().enumerate() {
            let k = &children[item.index];
            if i > 0 {
                cursor += gap;
            }
            cursor += margin_left(k);
            let extra = justify_offset(justify, leftover, i, len);
            let mt = margin_top(k);
            let mb = margin_bottom(k);
            let hh = if stretch_of(k) { inner_h_opt.map(|h| (h - mt - mb).max(0)) } else { None };
            let top = y + py + mt;
            layout(k, cursor + extra, top + drop_of(k, likely_h), item.size, hh, bg);
            if squeezed { cut(k, item.size); }
            if let Some(ih) = inner_h_opt {
                let dy = top + drop_of(k, ih) - k.rect().y;
                if dy != 0 {
                    shift_flow(k, dy);
                }
            }
            maxh = maxh.max(k.rect().h + mt + mb);
            cursor += item.size + margin_right(k);
        }
        let ch = ch_opt.unwrap_or_else(|| clamp_h(c, maxh + c.pad_v()));
        if ch_opt.is_none() {
            let ih = (ch - c.pad_v()).max(0);
            for item in items.iter() {
                let k = &children[item.index];
                let dy = y + py + margin_top(k) + drop_of(k, ih) - k.rect().y;
                if dy != 0 {
                    shift_flow(k, dy);
                }
            }
        }
        drop(scratch);
        drop(children);
        c.rect.set(Rect { x, y, w: cw, h: ch });
        c.note_size();
        layout_abs(c, bg);
        ch
    }
}

fn justify_offset(justify: Justify, leftover: i32, i: usize, len: usize) -> i32 {
    match justify {
        Justify::Start => 0,
        Justify::Center => leftover / 2,
        Justify::Between if len > 1 => leftover * i as i32 / (len as i32 - 1),
        _ => 0,
    }
}

fn clamp_w(s: &crate::style::BoxStyle, w: i32) -> i32 {
    w.min(s.max_w.get().unwrap_or(i32::MAX)).max(s.min_w.get().unwrap_or(0)).max(0)
}

fn clamp_h(s: &crate::style::BoxStyle, h: i32) -> i32 {
    h.min(s.max_h.get().unwrap_or(i32::MAX)).max(s.min_h.get().unwrap_or(0)).max(0)
}

/// Scroll containers and `overflow: hidden` boxes have no content-based minimum size in CSS.
fn clips_content(el: &Element) -> bool {
    el.with_container(|c| c.clips()).unwrap_or(false)
}

#[derive(Clone, Copy)]
struct ShrinkPolicy {
    yields: bool,
    cut: bool,
}

fn shrink_policy(el: &Element) -> ShrinkPolicy {
    el.with_target(|el| match el {
        Element::Container(c) => ShrinkPolicy { yields: c.w.get().is_none() && c.clips(), cut: false },
        Element::Leaf(leaf) => {
            let free = leaf.box_.w.get().is_none();
            ShrinkPolicy {
                yields: free && leaf.state.caps_to_parent(),
                cut: free && leaf.state.cut_to_fit(),
            }
        }
        _ => unreachable!(),
    })
}

/// Shrinks overflowing row items: yielding boxes proportionally first, then cutting single-line text from the end.
fn fit(children: &[Element], items: &mut [LayoutItem], mut over: i32) {
    let policy: Vec<ShrinkPolicy> = items.iter().map(|it| shrink_policy(&children[it.index])).collect();
    while over > 0 {
        let total: i32 = items.iter().enumerate()
            .filter(|&(i, it)| policy[i].yields && it.size > it.floor.max(1))
            .map(|(_, it)| it.size)
            .sum();
        if total == 0 { break; }
        let (asked, mut before) = (over, 0);
        for (i, it) in items.iter_mut().enumerate() {
            if !policy[i].yields || it.size <= it.floor.max(1) { continue; }
            let weight = it.size;
            let share = flex_share(asked, before, weight, total).min(it.size - it.floor.max(1));
            before += weight;
            it.size -= share;
            over -= share;
        }
    }
    for (i, it) in items.iter_mut().enumerate().rev() {
        if over <= 0 { break; }
        if !policy[i].cut { continue; }
        let share = over.min((it.size - it.floor).max(0));
        it.size -= share;
        over -= share;
    }
}

fn cut(el: &Element, room: i32) {
    match el {
        Element::Show(n) if n.value.get() => cut(&n.inner, room),
        Element::Reactive(n) => {
            let inner = n.inner.borrow();
            cut(&inner, room);
            n.rect.set(inner.rect());
        }
        Element::Leaf(leaf) => {
            let r = leaf.box_.rect.get();
            if r.w > room && leaf.box_.w.get().is_none() && leaf.state.cut_to_fit() {
                leaf.box_.rect.set(Rect { w: room.max(0), ..r });
            }
        }
        _ => {}
    }
}

/// CSS flex resolution: distributes `room` by weight, freezing items that hit `floor`.
fn grow_in_place(items: &mut [LayoutItem], room: i32) {
    loop {
        let total: i32 = items.iter().filter(|it| !it.frozen).map(|it| it.flex).sum();
        if total == 0 {
            return;
        }
        let taken: i32 = items.iter().map(|it| if it.frozen { it.size } else { it.base }).sum();
        let free = (room - taken).max(0);
        let mut weight = 0;
        let mut violated = false;
        for it in items.iter_mut().filter(|it| !it.frozen) {
            it.size = it.base + flex_share(free, weight, it.flex, total);
            weight += it.flex;
            violated |= it.size < it.floor;
        }
        if !violated {
            return;
        }
        for it in items.iter_mut() {
            if !it.frozen && it.size < it.floor {
                it.size = it.floor;
                it.frozen = true;
            }
        }
    }
}

/// Integer flex share using cumulative edge rounding (matches Chromium pixel snapping).
fn flex_share(free: i32, before: i32, weight: i32, total: i32) -> i32 {
    let edge = |w: i32| ((free as i64 * w as i64 * 2 + total as i64) / (2 * total as i64)) as i32;
    edge(before + weight) - edge(before)
}

/// Basis width in a wrapping row: flex items with `min_width` start from it (CSS `flex: 1 1 0`).
fn wrapped_basis(el: &Element, available: i32) -> i32 {
    let floor = if flex_of(el) > 0 { el.with_box(|s| s.min_w.get()) } else { None };
    floor.map_or_else(|| natural_w_for_parent(el, available), |w| w.min(available))
}

fn layout_wrapped(
    c: &Rc<ContainerNode>,
    kids: &[Element],
    x: i32,
    y: i32,
    w: i32,
    h: Option<i32>,
    bg: u32,
) -> i32 {
    let (px, py, gap) = (c.pad_left(), c.pad_top(), c.gap.get());
    let available = (w - c.pad_h() - c.scrollbar_gutter.get()).max(0);
    let mut top = y + py;
    let mut start = 0;
    while start < kids.len() {
        let mut end = start;
        let mut used = 0;
        while end < kids.len() {
            let width = wrapped_basis(&kids[end], available)
                + margin_left(&kids[end]) + margin_right(&kids[end]);
            let next = used + if end > start { gap } else { 0 } + width;
            if end > start && next > available {
                break;
            }
            used = next;
            end += 1;
        }
        let line = &kids[start..end];
        let free = (available - used).max(0);
        let flex: i32 = line.iter().map(flex_of).sum();
        let mut cursor = x + px;
        let mut weight = 0;
        for (i, child) in line.iter().enumerate() {
            let extra = if flex > 0 {
                let extra = flex_share(free, weight, flex_of(child), flex);
                weight += flex_of(child);
                extra
            } else {
                0
            };
            let offset = if flex > 0 { 0 } else { justify_offset(c.justify.get(), free, i, line.len()) };
            cursor += margin_left(child);
            let width = wrapped_basis(child, available) + extra;
            layout(
                child,
                cursor + offset,
                top + margin_top(child),
                width,
                None,
                bg,
            );
            cut(child, (available - margin_left(child) - margin_right(child)).max(0));
            cursor += width + margin_right(child) + gap;
        }
        let height = line
            .iter()
            .map(|child| child.rect().h + margin_top(child) + margin_bottom(child))
            .max()
            .unwrap_or(0);
        for child in line {
            let extra = height - child.rect().h - margin_top(child) - margin_bottom(child);
            shift_flow(child, across(c.align.get(), extra));
        }
        top += height;
        if end < kids.len() {
            top += gap;
        }
        start = end;
    }
    let height = h.unwrap_or_else(|| clamp_h(c, top - y + c.pad_bottom.get()));
    c.rect.set(Rect { x, y, w, h: height });
    c.note_size();
    layout_abs(c, bg);
    height
}

fn grid_gaps(c: &ContainerNode) -> (i32, i32) {
    let base = c.gap.get();
    match c.grid.borrow().as_deref() {
        Some(spec) => (spec.col_gap.unwrap_or(base), spec.row_gap.unwrap_or(base)),
        None => (base, base),
    }
}

fn grid_item_of(el: &Element) -> GridItem {
    el.with_box(|b| b.grid_item.get())
}

fn distribute_fr(sizes: &mut [i32], weights: &[f32], free: i32) {
    if free <= 0 {
        return;
    }
    let total: f32 = weights.iter().copied().filter(|&w| w > 0.0).sum();
    if total <= 0.0 {
        return;
    }
    let mut acc = 0.0f32;
    let mut given = 0i32;
    for (size, &w) in sizes.iter_mut().zip(weights.iter()) {
        if w <= 0.0 {
            continue;
        }
        acc += w;
        let target = (free as f32 * (acc / total)).round() as i32;
        let share = (target - given).max(0);
        *size += share;
        given += share;
    }
}

struct PlacedGridItem {
    index: usize,
    row: usize,
    col: usize,
    row_span: usize,
    col_span: usize,
}

fn grid_place_items(kids: &[Element], num_cols: usize) -> (Vec<PlacedGridItem>, usize) {
    let num_cols = num_cols.max(1);
    let mut occupied: Vec<Vec<bool>> = Vec::new();
    let mut placed: Vec<Option<PlacedGridItem>> = (0..kids.len()).map(|_| None).collect();

    let is_free = |occ: &[Vec<bool>], r: usize, c: usize, rs: usize, cs: usize| -> bool {
        for rr in r..r + rs {
            if let Some(row) = occ.get(rr) {
                for cc in c..c + cs {
                    if row.get(cc).copied().unwrap_or(false) {
                        return false;
                    }
                }
            }
        }
        true
    };
    let reserve = |occ: &mut Vec<Vec<bool>>, r: usize, c: usize, rs: usize, cs: usize| {
        if occ.len() < r + rs {
            occ.resize_with(r + rs, || vec![false; num_cols]);
        }
        for rr in r..r + rs {
            for cc in c..(c + cs).min(num_cols) {
                occ[rr][cc] = true;
            }
        }
    };

    // Pass 1: explicit row & column.
    for (i, k) in kids.iter().enumerate() {
        let it = grid_item_of(k);
        if it.row_start > 0 && it.col_start > 0 {
            let r = (it.row_start - 1) as usize;
            let c = ((it.col_start - 1) as usize).min(num_cols - 1);
            let rs = (it.row_span.max(1)) as usize;
            let cs = (it.col_span.max(1) as usize).min(num_cols - c);
            reserve(&mut occupied, r, c, rs, cs);
            placed[i] = Some(PlacedGridItem { index: i, row: r, col: c, row_span: rs, col_span: cs });
        }
    }

    // Pass 2: explicit row, auto column.
    for (i, k) in kids.iter().enumerate() {
        if placed[i].is_some() {
            continue;
        }
        let it = grid_item_of(k);
        if it.row_start > 0 {
            let r = (it.row_start - 1) as usize;
            let rs = (it.row_span.max(1)) as usize;
            let cs = (it.col_span.max(1) as usize).min(num_cols);
            let mut c = 0;
            while c + cs <= num_cols && !is_free(&occupied, r, c, rs, cs) {
                c += 1;
            }
            if c + cs > num_cols {
                c = 0;
            }
            reserve(&mut occupied, r, c, rs, cs);
            placed[i] = Some(PlacedGridItem { index: i, row: r, col: c, row_span: rs, col_span: cs });
        }
    }

    // Pass 3: auto-placed (with optional explicit column).
    let mut cur_r = 0usize;
    let mut cur_c = 0usize;
    for (i, k) in kids.iter().enumerate() {
        if placed[i].is_some() {
            continue;
        }
        let it = grid_item_of(k);
        let rs = (it.row_span.max(1)) as usize;
        if it.col_start > 0 {
            let c = ((it.col_start - 1) as usize).min(num_cols - 1);
            let cs = (it.col_span.max(1) as usize).min(num_cols - c);
            let mut r = 0usize;
            while !is_free(&occupied, r, c, rs, cs) {
                r += 1;
            }
            reserve(&mut occupied, r, c, rs, cs);
            placed[i] = Some(PlacedGridItem { index: i, row: r, col: c, row_span: rs, col_span: cs });
        } else {
            let cs = (it.col_span.max(1) as usize).min(num_cols);
            loop {
                if cur_c + cs > num_cols {
                    cur_r += 1;
                    cur_c = 0;
                }
                if is_free(&occupied, cur_r, cur_c, rs, cs) {
                    break;
                }
                cur_c += 1;
            }
            reserve(&mut occupied, cur_r, cur_c, rs, cs);
            placed[i] = Some(PlacedGridItem { index: i, row: cur_r, col: cur_c, row_span: rs, col_span: cs });
            cur_c += cs;
        }
    }

    let num_rows = occupied.len();
    (placed.into_iter().flatten().collect(), num_rows)
}

fn resolve_grid_col_tracks(c: &ContainerNode, kids: &[Element], inner_w: i32, col_gap: i32) -> Vec<Track> {
    let cols = c.grid.borrow().as_deref().and_then(|g| g.cols.clone());
    match cols {
        Some(GridTracks::List(v)) if !v.is_empty() => v,
        Some(GridTracks::AutoFill(min_px)) => {
            let min_px = min_px.max(1);
            let count = ((inner_w + col_gap) / (min_px + col_gap)).max(1) as usize;
            vec![Track::MinMax(min_px, 1.0); count]
        }
        Some(GridTracks::AutoFit(min_px)) => {
            let min_px = min_px.max(1);
            let fit = ((inner_w + col_gap) / (min_px + col_gap)).max(1) as usize;
            let total_span: usize = kids.iter().map(|k| grid_item_of(k).col_span.max(1) as usize).sum();
            let count = fit.min(total_span.max(1));
            vec![Track::MinMax(min_px, 1.0); count]
        }
        _ => vec![Track::Fr(1.0)],
    }
}

fn natural_w_grid(c: &ContainerNode) -> i32 {
    let kids = flow(c);
    let (col_gap, _) = grid_gaps(c);
    let tracks = match c.grid.borrow().as_deref().and_then(|g| g.cols.clone()) {
        Some(GridTracks::List(v)) if !v.is_empty() => v,
        Some(GridTracks::AutoFill(min_px)) | Some(GridTracks::AutoFit(min_px)) => {
            let n = kids.len().max(1);
            return min_px.max(1) * n as i32 + col_gap * (n as i32 - 1);
        }
        _ => vec![Track::Fr(1.0)],
    };
    let num_cols = tracks.len();
    let (placed, _) = grid_place_items(&kids, num_cols);
    let mut col_w = vec![0i32; num_cols];
    for (ci, t) in tracks.iter().enumerate() {
        col_w[ci] = match *t {
            Track::Px(n) => n.max(0),
            Track::MinMax(min_px, _) => min_px.max(0),
            Track::Auto | Track::Fr(_) => 0,
        };
    }
    for p in &placed {
        if p.col_span == 1 && matches!(tracks[p.col], Track::Auto | Track::Fr(_)) {
            let k = &kids[p.index];
            let need = natural_w(k) + margin_left(k) + margin_right(k);
            col_w[p.col] = col_w[p.col].max(need);
        }
    }
    col_w.iter().sum::<i32>() + col_gap * (num_cols as i32 - 1).max(0)
}

fn layout_grid(c: &Rc<ContainerNode>, x: i32, y: i32, w: i32, h: Option<i32>, bg: u32) -> i32 {
    let (px, py) = (c.pad_left(), c.pad_top());
    let (col_gap, row_gap) = grid_gaps(c);
    let inner_w = (w - c.pad_h() - c.scrollbar_gutter.get()).max(0);
    let kids = flow(c);
    let col_tracks = resolve_grid_col_tracks(c, &kids, inner_w, col_gap);
    let num_cols = col_tracks.len();
    let (placed, auto_rows) = grid_place_items(&kids, num_cols);

    // 1. Resolve column widths.
    let mut col_w = vec![0i32; num_cols];
    let mut col_fr = vec![0.0f32; num_cols];
    for (ci, t) in col_tracks.iter().enumerate() {
        match *t {
            Track::Px(n) => col_w[ci] = n.max(0),
            Track::Fr(fr) => col_fr[ci] = fr.max(0.0),
            Track::Auto => {}
            Track::MinMax(min_px, fr) => {
                col_w[ci] = min_px.max(0);
                col_fr[ci] = fr.max(0.0);
            }
        }
    }
    for p in &placed {
        if p.col_span == 1 && matches!(col_tracks[p.col], Track::Auto) {
            let k = &kids[p.index];
            let need = natural_w(k) + margin_left(k) + margin_right(k);
            col_w[p.col] = col_w[p.col].max(need);
        }
    }
    for p in &placed {
        if p.col_span > 1 {
            let k = &kids[p.index];
            let need = natural_w(k) + margin_left(k) + margin_right(k);
            let cur: i32 = col_w[p.col..p.col + p.col_span].iter().sum::<i32>()
                + col_gap * (p.col_span as i32 - 1);
            if need > cur {
                let auto_cols: Vec<usize> = (p.col..p.col + p.col_span)
                    .filter(|&ci| matches!(col_tracks[ci], Track::Auto))
                    .collect();
                if !auto_cols.is_empty() {
                    let deficit = need - cur;
                    let each = deficit / auto_cols.len() as i32;
                    let rem = deficit % auto_cols.len() as i32;
                    for (idx, ci) in auto_cols.into_iter().enumerate() {
                        col_w[ci] += each + if (idx as i32) < rem { 1 } else { 0 };
                    }
                }
            }
        }
    }
    let fixed_w = col_w.iter().sum::<i32>() + col_gap * (num_cols as i32 - 1).max(0);
    distribute_fr(&mut col_w, &col_fr, (inner_w - fixed_w).max(0));

    let mut col_x = vec![0i32; num_cols];
    let mut cx = 0;
    for ci in 0..num_cols {
        col_x[ci] = cx;
        cx += col_w[ci] + col_gap;
    }

    // 2. Resolve row tracks & measure items.
    let explicit_rows = match c.grid.borrow().as_deref().and_then(|g| g.rows.clone()) {
        Some(GridTracks::List(v)) => v,
        _ => Vec::new(),
    };
    let num_rows = auto_rows.max(explicit_rows.len());
    let mut row_h = vec![0i32; num_rows];
    let mut row_fr = vec![0.0f32; num_rows];
    for ri in 0..num_rows {
        let t = explicit_rows.get(ri).copied().unwrap_or(Track::Auto);
        match t {
            Track::Px(n) => row_h[ri] = n.max(0),
            Track::Fr(fr) => {
                if h.is_some() {
                    row_fr[ri] = fr.max(0.0);
                }
            }
            Track::Auto => {}
            Track::MinMax(min_px, fr) => {
                row_h[ri] = min_px.max(0);
                if h.is_some() {
                    row_fr[ri] = fr.max(0.0);
                }
            }
        }
    }

    let mut measured = vec![0i32; placed.len()];
    for (pi, p) in placed.iter().enumerate() {
        let k = &kids[p.index];
        let cell_w: i32 = col_w[p.col..p.col + p.col_span].iter().sum::<i32>()
            + col_gap * (p.col_span as i32 - 1);
        let ml = margin_left(k);
        let mr = margin_right(k);
        let avail_w = (cell_w - ml - mr).max(0);
        let mh = measure(k, x + px + col_x[p.col] + ml, y + py, avail_w, bg);
        measured[pi] = mh;
        if p.row_span == 1 {
            let t = explicit_rows.get(p.row).copied().unwrap_or(Track::Auto);
            if matches!(t, Track::Auto) || (matches!(t, Track::Fr(_)) && h.is_none()) {
                row_h[p.row] = row_h[p.row].max(mh + margin_top(k) + margin_bottom(k));
            }
        }
    }
    for (pi, p) in placed.iter().enumerate() {
        if p.row_span > 1 {
            let k = &kids[p.index];
            let need = measured[pi] + margin_top(k) + margin_bottom(k);
            let cur: i32 = row_h[p.row..p.row + p.row_span].iter().sum::<i32>()
                + row_gap * (p.row_span as i32 - 1);
            if need > cur {
                let target = (p.row..p.row + p.row_span)
                    .rev()
                    .find(|&ri| !matches!(explicit_rows.get(ri), Some(Track::Px(_))))
                    .unwrap_or(p.row + p.row_span - 1);
                row_h[target] += need - cur;
            }
        }
    }

    let fixed_h = row_h.iter().sum::<i32>() + row_gap * (num_rows as i32 - 1).max(0);
    if let Some(ch) = h {
        let inner_h = (ch - c.pad_v()).max(0);
        distribute_fr(&mut row_h, &row_fr, (inner_h - fixed_h).max(0));
    }

    let mut row_y = vec![0i32; num_rows];
    let mut ry = 0;
    for ri in 0..num_rows {
        row_y[ri] = ry;
        ry += row_h[ri] + row_gap;
    }

    // 3. Place every item in its spanned cell.
    let align = c.align.get();
    for (pi, p) in placed.iter().enumerate() {
        let k = &kids[p.index];
        let cell_w: i32 = col_w[p.col..p.col + p.col_span].iter().sum::<i32>()
            + col_gap * (p.col_span as i32 - 1);
        let cell_h: i32 = row_h[p.row..p.row + p.row_span].iter().sum::<i32>()
            + row_gap * (p.row_span as i32 - 1);
        let (ml, mr, mt, mb) = (margin_left(k), margin_right(k), margin_top(k), margin_bottom(k));
        let avail_w = (cell_w - ml - mr).max(0);
        let avail_h = (cell_h - mt - mb).max(0);
        let cx = x + px + col_x[p.col] + ml;
        let cy = y + py + row_y[p.row] + mt;
        let has_fixed_h = k.with_box(|s| s.h.get().is_some());
        if matches!(align, Align::Start) && !has_fixed_h {
            layout(k, cx, cy, avail_w, Some(avail_h), bg);
        } else {
            let kh = measured[pi].min(avail_h);
            let dy = across(align, avail_h - kh);
            layout(k, cx, cy + dy, avail_w, Some(kh), bg);
        }
        cut(k, avail_w);
    }

    let used_h = row_h.iter().sum::<i32>() + row_gap * (num_rows as i32 - 1).max(0);
    let ch = h.unwrap_or_else(|| clamp_h(c, used_h + c.pad_v()));
    c.rect.set(Rect { x, y, w, h: ch });
    c.note_size();
    layout_abs(c, bg);
    finish_scroll(c, used_h, ch);
    ch
}

struct TableRowEntry {
    el: Element,
    group: Option<usize>,
}

struct TableCellEntry {
    el: Element,
    row: usize,
    col: usize,
    row_span: usize,
    col_span: usize,
}

fn collect_table(c: &ContainerNode) -> (Vec<Element>, Vec<TableRowEntry>, Vec<TableCellEntry>, usize) {
    let mut groups: Vec<Element> = Vec::new();
    let mut rows: Vec<TableRowEntry> = Vec::new();
    for child in flow(c) {
        let is_group = child
            .with_container(|n| matches!(n.kind, ContainerKind::TableHead | ContainerKind::TableBody))
            .unwrap_or(false);
        if is_group {
            let gi = groups.len();
            let sub = child.with_container(|n| flow(n)).unwrap_or_default();
            groups.push(child);
            for r in sub {
                rows.push(TableRowEntry { el: r, group: Some(gi) });
            }
        } else {
            rows.push(TableRowEntry { el: child, group: None });
        }
    }

    let mut occupied: Vec<Vec<bool>> = vec![Vec::new(); rows.len()];
    let mut cells: Vec<TableCellEntry> = Vec::new();
    let mut num_cols = 0usize;

    for (ri, row) in rows.iter().enumerate() {
        let row_kids = row.el.with_container(|n| flow(n)).unwrap_or_default();
        let mut col = 0usize;
        for cell in row_kids {
            while occupied[ri].get(col).copied().unwrap_or(false) {
                col += 1;
            }
            let it = grid_item_of(&cell);
            let cs = it.col_span.max(1) as usize;
            let rs = (it.row_span.max(1) as usize).min(rows.len() - ri);
            for rr in ri..ri + rs {
                if occupied[rr].len() < col + cs {
                    occupied[rr].resize(col + cs, false);
                }
                for cc in col..col + cs {
                    occupied[rr][cc] = true;
                }
            }
            num_cols = num_cols.max(col + cs);
            cells.push(TableCellEntry { el: cell, row: ri, col, row_span: rs, col_span: cs });
            col += cs;
        }
    }
    (groups, rows, cells, num_cols)
}

fn table_intrinsic_cols(cells: &[TableCellEntry], num_cols: usize, col_gap: i32) -> (Vec<i32>, Vec<bool>, Vec<i32>) {
    let mut col_w = vec![0i32; num_cols];
    let mut col_fixed = vec![false; num_cols];
    let mut col_flex = vec![0i32; num_cols];

    for cell in cells {
        if cell.col_span == 1 {
            let need = natural_w(&cell.el) + margin_left(&cell.el) + margin_right(&cell.el);
            col_w[cell.col] = col_w[cell.col].max(need);
            if cell.el.with_box(|s| s.w.get().is_some()) {
                col_fixed[cell.col] = true;
            }
            col_flex[cell.col] = col_flex[cell.col].max(flex_of(&cell.el));
        }
    }
    for cell in cells {
        if cell.col_span > 1 {
            let need = natural_w(&cell.el) + margin_left(&cell.el) + margin_right(&cell.el);
            let cur: i32 = col_w[cell.col..cell.col + cell.col_span].iter().sum::<i32>()
                + col_gap * (cell.col_span as i32 - 1);
            if need > cur {
                let deficit = need - cur;
                let each = deficit / cell.col_span as i32;
                let rem = deficit % cell.col_span as i32;
                for offset in 0..cell.col_span {
                    col_w[cell.col + offset] += each + if (offset as i32) < rem { 1 } else { 0 };
                }
            }
        }
    }
    (col_w, col_fixed, col_flex)
}

fn natural_w_table(c: &ContainerNode) -> i32 {
    let (col_gap, _) = grid_gaps(c);
    let (_, _, cells, num_cols) = collect_table(c);
    if num_cols == 0 {
        return 0;
    }
    let (col_w, _, _) = table_intrinsic_cols(&cells, num_cols, col_gap);
    col_w.iter().sum::<i32>() + col_gap * (num_cols as i32 - 1).max(0)
}

fn layout_table(c: &Rc<ContainerNode>, x: i32, y: i32, w: i32, h: Option<i32>, bg: u32) -> i32 {
    let (px, py) = (c.pad_left(), c.pad_top());
    let (col_gap, row_gap) = grid_gaps(c);
    let inner_w = (w - c.pad_h() - c.scrollbar_gutter.get()).max(0);
    let (groups, rows, cells, num_cols) = collect_table(c);
    let num_rows = rows.len();

    if num_rows == 0 || num_cols == 0 {
        let ch = h.unwrap_or_else(|| clamp_h(c, c.pad_v()));
        c.rect.set(Rect { x, y, w, h: ch });
        c.note_size();
        layout_abs(c, bg);
        finish_scroll(c, 0, ch);
        return ch;
    }

    let (mut col_w, col_fixed, col_flex) = table_intrinsic_cols(&cells, num_cols, col_gap);
    let total_gaps = col_gap * (num_cols as i32 - 1).max(0);
    let sum_w: i32 = col_w.iter().sum();

    if sum_w + total_gaps < inner_w {
        let free = inner_w - sum_w - total_gaps;
        let flex_sum: i32 = col_flex.iter().sum();
        if flex_sum > 0 {
            let weights: Vec<f32> = col_flex.iter().map(|&f| f as f32).collect();
            distribute_fr(&mut col_w, &weights, free);
        } else {
            let any_flex_col = col_fixed.iter().any(|&f| !f);
            let weights: Vec<f32> = col_w
                .iter()
                .enumerate()
                .map(|(i, &cw)| {
                    if any_flex_col && col_fixed[i] { 0.0 } else { cw.max(1) as f32 }
                })
                .collect();
            distribute_fr(&mut col_w, &weights, free);
        }
    } else if sum_w + total_gaps > inner_w {
        let mut over = sum_w + total_gaps - inner_w;
        let any_shrinkable = col_fixed.iter().any(|&f| !f);
        let floor = 16;
        let total: i32 = col_w
            .iter()
            .enumerate()
            .filter(|&(i, &cw)| (!any_shrinkable || !col_fixed[i]) && cw > floor)
            .map(|(_, &cw)| cw - floor)
            .sum();
        if total > 0 {
            let asked = over.min(total);
            let mut before = 0;
            for i in 0..num_cols {
                if (any_shrinkable && col_fixed[i]) || col_w[i] <= floor {
                    continue;
                }
                let weight = col_w[i] - floor;
                let share = flex_share(asked, before, weight, total).min(weight);
                before += weight;
                col_w[i] -= share;
                over -= share;
            }
        }
        let _ = over;
    }

    let mut col_x = vec![0i32; num_cols];
    let mut cx = 0;
    for ci in 0..num_cols {
        col_x[ci] = cx;
        cx += col_w[ci] + col_gap;
    }
    let table_inner_w = col_w.iter().sum::<i32>() + total_gaps;

    // Measure cells at their resolved column widths to compute row heights.
    let mut row_h = vec![0i32; num_rows];
    let mut cell_h_meas = vec![0i32; cells.len()];
    for (ci, cell) in cells.iter().enumerate() {
        let cell_w: i32 = col_w[cell.col..cell.col + cell.col_span].iter().sum::<i32>()
            + col_gap * (cell.col_span as i32 - 1);
        let ml = margin_left(&cell.el);
        let mr = margin_right(&cell.el);
        let avail_w = (cell_w - ml - mr).max(0);
        let row_bg = rows[cell.row].el.with_box(|s| s.bg.get()).unwrap_or(bg);
        let mh = measure(&cell.el, x + px + col_x[cell.col] + ml, y + py, avail_w, row_bg);
        cell_h_meas[ci] = mh;
        if cell.row_span == 1 {
            row_h[cell.row] = row_h[cell.row].max(mh + margin_top(&cell.el) + margin_bottom(&cell.el));
        }
    }
    for (ci, cell) in cells.iter().enumerate() {
        if cell.row_span > 1 {
            let need = cell_h_meas[ci] + margin_top(&cell.el) + margin_bottom(&cell.el);
            let cur: i32 = row_h[cell.row..cell.row + cell.row_span].iter().sum::<i32>()
                + row_gap * (cell.row_span as i32 - 1);
            if need > cur {
                row_h[cell.row + cell.row_span - 1] += need - cur;
            }
        }
    }

    let mut row_y = vec![0i32; num_rows];
    let mut ry = 0;
    for ri in 0..num_rows {
        row_y[ri] = ry;
        ry += row_h[ri] + row_gap;
    }

    // Set each row's rect and note its children so row backgrounds, borders, hover, and clicks work.
    for (ri, row) in rows.iter().enumerate() {
        let r = Rect { x: x + px, y: y + py + row_y[ri], w: table_inner_w, h: row_h[ri] };
        row.el.set_rect(r);
        if let Some(rc) = row.el.with_container(Rc::clone) {
            rc.note_children();
            rc.note_size();
            rc.layout_key.set(None);
        }
    }

    // Place every cell inside its spanned rect.
    for cell in &cells {
        let cell_w: i32 = col_w[cell.col..cell.col + cell.col_span].iter().sum::<i32>()
            + col_gap * (cell.col_span as i32 - 1);
        let cell_h: i32 = row_h[cell.row..cell.row + cell.row_span].iter().sum::<i32>()
            + row_gap * (cell.row_span as i32 - 1);
        let (ml, mr, mt, mb) = (
            margin_left(&cell.el),
            margin_right(&cell.el),
            margin_top(&cell.el),
            margin_bottom(&cell.el),
        );
        let avail_w = (cell_w - ml - mr).max(0);
        let avail_h = (cell_h - mt - mb).max(0);
        let row_bg = rows[cell.row].el.with_box(|s| s.bg.get()).unwrap_or(bg);
        layout(
            &cell.el,
            x + px + col_x[cell.col] + ml,
            y + py + row_y[cell.row] + mt,
            avail_w,
            Some(avail_h),
            row_bg,
        );
        cut(&cell.el, avail_w);
    }

    // Set each thead/tbody group's rect to enclose its rows.
    for (gi, group) in groups.iter().enumerate() {
        let first = rows.iter().enumerate().find(|(_, r)| r.group == Some(gi)).map(|(i, _)| i);
        let last = rows.iter().enumerate().rev().find(|(_, r)| r.group == Some(gi)).map(|(i, _)| i);
        let gr = match (first, last) {
            (Some(a), Some(b)) => Rect {
                x: x + px,
                y: y + py + row_y[a],
                w: table_inner_w,
                h: (row_y[b] + row_h[b]) - row_y[a],
            },
            _ => Rect { x: x + px, y: y + py, w: table_inner_w, h: 0 },
        };
        group.set_rect(gr);
        if let Some(gc) = group.with_container(Rc::clone) {
            gc.note_children();
            gc.note_size();
            gc.layout_key.set(None);
        }
    }

    let used_h = row_h.iter().sum::<i32>() + row_gap * (num_rows as i32 - 1).max(0);
    let ch = h.unwrap_or_else(|| clamp_h(c, used_h + c.pad_v()));
    c.rect.set(Rect { x, y, w, h: ch });
    c.note_size();
    layout_abs(c, bg);
    finish_scroll(c, used_h, ch);
    ch
}

fn effective_width(el: &Element, w: i32) -> i32 {
    el.with_box(|s| clamp_w(s, s.w.get().unwrap_or(w)))
}

// Caches natural height separately from `layout_key` since measure (`None`) and place (`Some`) passes alternate.
fn measure(el: &Element, x: i32, y: i32, w: i32, parent_bg: u32) -> i32 {
    if el.hidden() {
        return 0;
    }
    let cw = effective_width(el, w);
    let container = el.with_container(Rc::clone);
    if let Some(c) = &container {
        if let Some(cached) = c.natural_h.get() {
            if cached.width == cw && cached.parent_bg == parent_bg {
                return cached.height;
            }
        }
    }
    let height = layout(el, x, y, w, None, parent_bg);
    if let Some(c) = container {
        c.natural_h.set(Some(NaturalHeight { width: cw, parent_bg, height }));
    }
    height
}

pub fn layout(el: &Element, x: i32, y: i32, w: i32, h: Option<i32>, parent_bg: u32) -> i32 {
    if el.hidden() {
        return 0;
    }
    match el {
        Element::Show(n) => return layout(&n.inner, x, y, w, h, parent_bg),
        Element::Reactive(n) => {
            let inner = n.inner.borrow();
            let height = layout(&inner, x, y, w, h, parent_bg);
            n.rect.set(inner.rect());
            return height;
        }
        Element::Container(c) => return layout_container(c, x, y, w, h, parent_bg),
        _ => {}
    }
    let Element::Leaf(leaf) = el else { unreachable!() };
    crate::stats::work::add(crate::stats::work::LEAVES, 1);
    #[cfg(test)]
    COST.with(|cost| cost.set((cost.get().0, cost.get().1 + 1)));
    let style = &leaf.box_;
    style.parent_bg.set(parent_bg);
    let fill_width = leaf.state.fills_width()
        || style.flex.get() > 0
        || style.stretch.get()
        || style
            .abs
            .get()
            .map(|a| a.left.is_some() && a.right.is_some())
            .unwrap_or(false);
    let max_w_full = leaf.state.caps_to_parent();
    let width = style
        .w
        .get()
        .unwrap_or_else(|| {
            // Skip measuring natural width when the leaf unconditionally fills the offered width.
            if fill_width && w > 0 && (!max_w_full || leaf.state.aligned()) {
                return w;
            }
            let natural = natural_w(el);
            if max_w_full && w > 0 {
                natural.min(w)
            } else if fill_width && w > 0 {
                w
            } else {
                natural
            }
        })
        .min(style.max_w.get().unwrap_or(i32::MAX))
        .min(if max_w_full && w > 0 { w } else { i32::MAX })
        .max(style.min_w.get().unwrap_or(0))
        .max(0);
    let offered_h = h.map(|v| clamp_h(style, v));
    let height = clamp_h(style, leaf.state.layout_height(style, width, offered_h));
    crate::engine::laid(el);
    style.rect.set(Rect {
        x,
        y,
        w: width,
        h: height,
    });
    height
}

pub(crate) fn set_scroll(c: &Rc<ContainerNode>, value: i32) {
    crate::engine::anchors_moved();
    if let Some(shift) = c.scroll_shift.borrow().as_ref() {
        if shift.y.get() != -value {
            crate::engine::scrolled(c, shift);
            shift.y.set(-value);
        }
    }
}

fn attach_scroll(el: &Element, parent: Option<&Rc<ScrollShift>>) {
    match el {
        Element::Show(n) => attach_scroll(&n.inner, parent),
        Element::Reactive(n) => {
            n.rect.attach(parent);
            attach_scroll(&n.inner.borrow(), parent);
        }
        _ => {
            let changed = el.box_style().unwrap().rect.attach(parent);
            if let Element::Container(c) = el {
                if changed { c.forget_layout(); }
                if c.layout_key.get().is_some()
                    && (c.scroll.get().is_none() || c.scroll_shift.borrow().is_some())
                {
                    return;
                }
                let children = c.children.borrow();
                // A layout that is only being patched attached every child but the changed ones.
                let (from, to) = c.changed.get();
                let patched = from < to && c.patchable.get() != NOT_PATCHABLE && c.children_known()
                    && (c.scroll.get().is_none() || c.scroll_shift.borrow().is_some());
                let kids = if patched { &children[(from as usize).min(children.len())..(to as usize).min(children.len())] } else { &children[..] };
                if c.scroll.get().is_some() {
                    let mut shift = c.cold_mut().borrow_mut(|c| &c.scroll_shift);
                    let shift = shift.get_or_insert_with(|| Rc::new(ScrollShift::default()));
                    *shift.parent.borrow_mut() = parent.cloned();
                    for child in kids { attach_scroll(child, Some(shift)); }
                } else {
                    for child in kids { attach_scroll(child, parent); }
                }
            }
        }
    }
}

/// True if `child` is a relayout boundary: its rect cannot change from internal edits and
/// no ancestor reads its content size (`bound` = whether `holder` is also a boundary).
pub(crate) fn boundary(holder: &ContainerNode, bound: bool, child: &Element) -> bool {
    if child.hidden() {
        return false;
    }
    let Some(c) = child.with_container(Rc::clone) else { return false };
    let (fixed_w, fixed_h) = (c.w.get().is_some(), c.h.get().is_some());
    if fixed_w && fixed_h {
        return true;
    }
    // Not a boundary if an ancestor (or widthless row) queried its natural width.
    if !fixed_w && c.natural_w.get().is_some() {
        return false;
    }
    if let Some(edges) = c.abs.get() {
        // A popup is measured to be put next to its anchor.
        return !holder.top_layer.get()
            && (fixed_w || (edges.left.is_some() && edges.right.is_some()))
            && (fixed_h || (edges.top.is_some() && edges.bottom.is_some()));
    }
    if !bound {
        return false;
    }
    if holder.vertical {
        // A column that scrolls measures a flex item that does not clip what it holds.
        let measured = holder.scroll.get().is_some()
            && c.min_h.get().is_none()
            && !c.clips();
        fixed_h || (c.flex.get() > 0 && !measured)
    } else {
        !holder.wrap.get() && (fixed_w || c.flex.get() > 0) && (fixed_h || c.stretch.get())
    }
}

#[cfg(test)]
pub(crate) fn is_boundary(el: &Element) -> bool {
    let mut held = el.clone();
    while let Some(holder) = held.link().parent() {
        if let Element::Container(c) = &holder {
            return boundary(c, is_boundary(&holder), &held);
        }
        held = holder;
    }
    true
}

/// Returns `(depth, scroll_shift, parent_bg)` for laying `c` out standalone, or `None` if detached/hidden.
fn standing(c: &Rc<ContainerNode>, root: &Element, root_bg: u32) -> Option<(usize, Option<Rc<ScrollShift>>, u32)> {
    if !c.shown.get() {
        return None;
    }
    let (mut depth, mut shift, mut bg) = (0, None, None);
    let mut node = Element::Container(c.clone());
    while !node.same(root) {
        let holder = node.link().parent()?;
        match &holder {
            Element::Show(n) if !n.value.get() => return None,
            Element::Container(h) => {
                if !h.shown.get() {
                    return None;
                }
                if shift.is_none() && h.scroll.get().is_some() {
                    shift = Some(h.scroll_shift.borrow().clone()?);
                }
                bg = bg.or(h.bg.get());
            }
            _ => {}
        }
        depth += 1;
        node = holder;
    }
    Some((depth, shift, bg.unwrap_or(root_bg)))
}

/// Propagates invalidation up from a boundary that cannot be laid out standalone.
fn give_back(c: &Rc<ContainerNode>) {
    let mut node = Element::Container(c.clone());
    while let Some(holder) = node.link().parent() {
        if let Element::Container(h) = &holder {
            let slot = node.link().slot.get() as usize;
            if h.children.borrow().get(slot).is_some_and(|k| k.same(&node)) {
                h.child_changed(slot);
                h.layout_key.set(None);
                h.natural_w.set(None);
                h.natural_h.set(None);
            } else {
                h.forget_layout();
            }
        }
        node = holder;
    }
}

fn boundaries(root: &Element, root_bg: u32) -> Vec<(Rc<ContainerNode>, u32)> {
    let mut found = Vec::new();
    for c in crate::engine::take_boundaries() {
        match standing(&c, root, root_bg) {
            Some((0, _, _)) => {}
            Some((depth, shift, bg)) => {
                attach_scroll(&Element::Container(c.clone()), shift.as_ref());
                found.push((depth, c, bg));
            }
            None => give_back(&c),
        }
    }
    found.sort_by_key(|(depth, _, _)| *depth);
    found.into_iter().map(|(_, c, bg)| (c, bg)).collect()
}

pub fn layout_root(el: &Element, w: i32, h: i32, bg: u32) -> i32 {
    crate::memtag("layout", || {
        // Scope text-measure memoization across the root pass and all standalone boundaries.
        let _measuring = crate::win::measuring_pass();
        crate::engine::anchors_moved();
        // Must run before root `attach_scroll` so invalidated ancestors from `give_back` get attached.
        let alone = boundaries(el, bg);
        attach_scroll(el, None);
        let kept = el.with_container(|c| c.layout_key.get()).flatten();
        let height = layout(el, 0, 0, w, Some(h), bg);
        // A root kept as it was laid out nothing under it: only the boundaries below move.
        if kept.is_none() || el.with_container(|c| c.layout_key.get()).flatten() != kept {
            crate::engine::forget_plans();
        }
        for (c, parent_bg) in alone {
            if c.layout_key.get().is_some() {
                continue;
            }
            crate::engine::plans_laid(&c);
            crate::stats::work::add(crate::stats::work::ALONE, 1);
            #[cfg(test)]
            ALONE.with(|ids| ids.borrow_mut().push(Rc::as_ptr(&c) as usize));
            let r = c.rect.get();
            layout_container(&c, r.x, r.y, r.w, Some(r.h), parent_bg);
            if c.box_.link.casts.get() { crate::engine::recast(&c.box_.link); }
        }
        height
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{canvas, column, row, signal};

    #[test]
    fn relayout_from_cached_natural_heights_matches_a_fresh_layout() {
        fn tree() -> (Element, Vec<Element>) {
            let leaves: Vec<Element> = [10, 30, 12, 5, 7, 22]
                .iter()
                .map(|&h| canvas(40, h, |_| {}))
                .collect();
            let shares = column([leaves[0].clone().flex(1), leaves[1].clone().flex(2)]);
            let card = column([leaves[2].clone(), shares]).gap(4).padding_y(3);
            let side = row([leaves[4].clone(), column([leaves[5].clone()])]).gap(2);
            let root = column([card, leaves[3].clone(), side, column([]).flex(1)]).gap(6);
            (root, leaves)
        }
        let rects = |leaves: &[Element]| leaves.iter().map(|l| { let r = l.rect(); (r.x, r.y, r.w, r.h) }).collect::<Vec<_>>();
        let (cached, cached_leaves) = tree();
        for (w, h) in [(300, 200), (300, 260), (220, 260), (300, 200)] {
            layout_root(&cached, w, h, 0);
            let (fresh, fresh_leaves) = tree();
            layout_root(&fresh, w, h, 0);
            assert_eq!(rects(&cached_leaves), rects(&fresh_leaves), "size {w}x{h}");
        }
    }

    #[test]
    fn a_row_too_narrow_shrinks_ellipsis_text_then_cuts_text_from_its_end() {
        use crate::label;
        // Without a text engine a char is half the font size wide: 10 px here.
        let kids = || {
            let text = |s: &'static str| label(s).font_size(20);
            [text("aaaa"), text("bbbbbbbb").text_ellipsis(true), text("cc"), canvas(30, 10, |_| {})]
        };
        let widths = |width: i32| {
            let kids = kids();
            let tree = row(kids.clone()).width(width);
            layout_root(&tree, 300, 100, 0);
            let last = kids[3].rect();
            (kids.map(|k| k.rect().w), last.x + last.w)
        };
        assert_eq!(widths(170), ([40, 80, 20, 30], 170), "what fits is left alone");
        assert_eq!(widths(150), ([40, 60, 20, 30], 150), "the ellipsis text gives way");
        assert_eq!(widths(75), ([40, 1, 4, 30], 75), "then the text at the end is cut");
        assert_eq!(widths(40), ([10, 0, 0, 30], 40), "a pinned size is never cut");
    }

    #[test]
    fn several_ellipsis_texts_give_way_in_proportion_and_a_pinned_width_does_not() {
        use crate::label;
        let text = |s: &'static str| label(s).font_size(20).text_ellipsis(true);
        let (a, b, c) = (text("aaaaaaaaaaaa"), text("bbbbbb"), text("cccc").width(40));
        let tree = row([a.clone(), b.clone(), c.clone()]).width(160);
        layout_root(&tree, 300, 100, 0);
        assert_eq!([a.rect().w, b.rect().w, c.rect().w], [80, 40, 40]);
    }

    #[test]
    fn a_single_line_text_wider_than_its_column_is_cut_at_the_column() {
        use crate::{label, WhiteSpace};
        let line = label("aaaaaaaa").font_size(20);
        let wrapped = label("aaaa aaaa").font_size(20).white_space(WhiteSpace::Normal);
        let pinned = label("aaaaaaaa").font_size(20).width(80);
        let tree = column([line.clone(), wrapped.clone(), pinned.clone()]).width(50);
        layout_root(&tree, 300, 200, 0);
        assert_eq!((line.rect().w, pinned.rect().w), (50, 80));
        assert!(wrapped.rect().h > line.rect().h, "a text that wraps is not cut: it takes more lines");
    }

    #[test]
    fn a_flexible_child_of_a_wrapping_row_starts_from_its_min_width() {
        let field = canvas(200, 10, |_| {}).flex(1).min_width(20);
        let button = canvas(60, 10, |_| {});
        let tree = row([field.clone(), button.clone()]).gap(10).flex_wrap().stretch();
        layout(&tree, 0, 0, 150, None, 0);
        assert_eq!((field.rect().w, button.rect().y), (80, 0), "one line, the field in what the button leaves");
        layout(&tree, 0, 0, 85, None, 0);
        assert_eq!((field.rect().w, button.rect().y), (85, 20), "no room for both");
    }

    #[test]
    fn a_wrapped_text_ends_at_the_side_it_is_aligned_to() {
        use crate::{label, TextAlign, WhiteSpace};
        let words = label("aa bb").font_size(20).text_align(TextAlign::Right).white_space(WhiteSpace::Normal).stretch().flex(1);
        let tree = column([row([words.clone()]).stretch()]).width(300);
        layout_root(&tree, 300, 200, 0);
        assert_eq!(words.rect().w, 300);
        let line = words.with_leaf::<crate::element::TextNode, _>(|b, n| n.sel_lines(b)[0].x).expect("a text");
        assert!(line > 200, "{line}");
    }

    #[test]
    fn flex_rounding_consumes_all_pixels_on_both_axes_and_wrapped_rows() {
        for vertical in [false, true] {
            let children: Vec<_> = (0..7).map(|_| canvas(0, 0, |_| {}).flex(1)).collect();
            let tree = if vertical { column(children.clone()).height(316).padding_y(2) }
                else { row(children.clone()).width(316).padding_x(2) }.gap(2);
            layout_root(&tree, 316, 316, 0);
            let last = children.last().unwrap().rect();
            assert_eq!(if vertical { last.y + last.h } else { last.x + last.w }, 314);
            let sizes: Vec<_> = children.iter().map(|c| if vertical { c.rect().h } else { c.rect().w }).collect();
            assert_eq!(sizes.iter().sum::<i32>(), 300);
            assert!(sizes.iter().all(|s| (42..=43).contains(s)));
        }
        let children: Vec<_> = (0..7).map(|_| canvas(0, 0, |_| {}).flex(1)).collect();
        let tree = row(children.clone()).width(316).padding_x(2).gap(2).flex_wrap();
        layout_root(&tree, 316, 60, 0);
        let last = children.last().unwrap().rect();
        assert_eq!(last.x + last.w, 314);
    }

    #[test]
    fn scrollbar_gutter_reserves_layout_space_without_moving_the_viewport() {
        let child = column([]).height(200);
        let tree = column([child.clone()]).width(200).height(80).padding_x(10)
            .scrollbar_gutter(14).scrollable(signal(0));
        layout_root(&tree, 200, 80, 0);
        assert_eq!(tree.rect().w, 200);
        assert_eq!(child.rect().x, 10);
        assert_eq!(child.rect().w, 166);
        let natural = column([canvas(50, 10, |_| {})]).padding_x(10).scrollbar_gutter(14);
        assert_eq!(natural_w(&natural), 84);
    }

    #[test]
    fn clamped_container_key_ignores_offered_width_changes() {
        let child = canvas(20, 20, |_| {});
        let tree = column([child.clone()]).width(100).max_width(80);
        layout_root(&tree, 200, 100, 0);
        let Element::Container(c) = &tree else { unreachable!() };
        let key = c.layout_key.get();
        let before = child.rect();
        layout_root(&tree, 320, 100, 0);
        assert_eq!(c.layout_key.get(), key);
        let after = child.rect();
        assert_eq!((after.x, after.y, after.w, after.h), (before.x, before.y, before.w, before.h));
    }

    #[test]
    fn normal_text_wraps_words_collapses_space_and_keeps_long_tokens() {
        let lines = wrap_words("  one   two\nthree oversizedword  ", 7, |s| s.chars().count() as i32);
        assert_eq!(lines, vec![("one two".to_string(), 7), ("three".to_string(), 5), ("oversizedword".to_string(), 13)]);
        assert_eq!(wrap_words("a\u{a0}b", 1, |s| s.chars().count() as i32), vec![("a\u{a0}b".to_string(), 3)]);
        assert_eq!(wrap_words("é 😀", 1, |s| s.chars().count() as i32), vec![("é".to_string(), 1), ("😀".to_string(), 1)]);
    }

    #[test]
    fn word_widths_rounded_up_do_not_break_a_line_that_fits() {
        // 1.4 px per char, rounded up per measure: "ab"=3, " "=2, "ab cd"=7.
        let measure = |s: &str| ((s.chars().count() * 14 + 9) / 10) as i32;
        assert_eq!(wrap_words("ab cd", 7, measure), vec![("ab cd".to_string(), 7)]);
        assert_eq!(wrap_words("ab cd ef", 8, measure), vec![("ab cd".to_string(), 7), ("ef".to_string(), 3)]);
    }

    fn reference_words(value: &str) -> Vec<(bool, &str)> {
        let mut out = Vec::new();
        for word in value.split(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')).filter(|s| !s.is_empty()) {
            let mut start = 0;
            for (i, _) in word.char_indices().skip(1).filter(|&(i, _)| hyphen_break(word, i)) {
                out.push((start == 0, &word[start..i]));
                start = i;
            }
            out.push((start == 0, &word[start..]));
        }
        out
    }

    #[test]
    fn a_word_may_break_after_its_hyphens() {
        let wrap = |value: &str, width: i32| {
            wrap_words(value, width, |s| s.chars().count() as i32).into_iter().map(|l| l.0).collect::<Vec<_>>()
        };
        assert_eq!(wrap("the same-named one", 9), ["the same-", "named one"]);
        assert_eq!(wrap("the same-named one", 18), ["the same-named one"]);
        assert_eq!(wrap("at c2-4 now", 6), ["at c2-", "4 now"]);
        assert_eq!(wrap("is -1 or --flag", 4), ["is", "-1", "or", "--flag"]);
        assert_eq!(wrap("a - b", 2), ["a", "-", "b"]);
    }

    #[test]
    fn pretty_text_leaves_no_word_alone_and_balanced_text_evens_its_lines() {
        use crate::element::TextWrap;
        let measure = |s: &str| s.chars().count() as i32;
        let shape = |value: &str, width: i32, style: TextWrap| {
            let lines = shape_lines(value, wrap_words_ranged(value, width, measure), style, width, measure);
            assert_ranges(value, &lines);
            assert!(lines.iter().all(|l| l.1 == measure(&l.0)));
            lines.into_iter().map(|l| l.0).collect::<Vec<_>>()
        };
        assert_eq!(shape("press it to do so for one message.", 26, TextWrap::Wrap), ["press it to do so for one", "message."]);
        assert_eq!(shape("press it to do so for one message.", 26, TextWrap::Pretty), ["press it to do so for", "one message."]);
        assert_eq!(shape("press it to do so for a small word", 23, TextWrap::Pretty), ["press it to do so for a", "small word"]);
        assert_eq!(shape("press it to do so for absolutely", 23, TextWrap::Pretty), ["press it to do so for", "absolutely"]);
        assert_eq!(shape("incomprehensibilities so", 21, TextWrap::Pretty), ["incomprehensibilities", "so"]);
        assert_eq!(shape("one two three four five", 18, TextWrap::Balance), ["one two three", "four five"]);
        assert_eq!(shape("one two", 18, TextWrap::Balance), ["one two"]);
    }

    fn wrap_reference(value: &str, width: i32, mut measure: impl FnMut(&str) -> i32) -> Vec<(String, i32)> {
        let space_w = measure(" ");
        let mut lines = Vec::new();
        let mut line = String::new();
        let mut line_w = 0;
        let mut exact = true;
        for (spaced, word) in reference_words(value) {
            let space_w = if spaced { space_w } else { 0 };
            let word_w = measure(word);
            if line.is_empty() {
                line.push_str(word);
                (line_w, exact) = (word_w, true);
                continue;
            }
            let end = line.len();
            if spaced {
                line.push(' ');
            }
            line.push_str(word);
            let estimate = line_w + space_w + word_w;
            if estimate <= width {
                (line_w, exact) = (estimate, false);
                continue;
            }
            let joined = measure(&line);
            if joined <= width {
                (line_w, exact) = (joined, true);
                continue;
            }
            line.truncate(end);
            let finished = if exact { line_w } else { measure(&line) };
            lines.push((std::mem::replace(&mut line, word.to_string()), finished));
            (line_w, exact) = (word_w, true);
        }
        let finished = if exact { line_w } else { measure(&line) };
        lines.push((line, finished));
        lines
    }

    // Mock metric with per-char widths, kerning, and round-up so whole-line and word-sum widths diverge.
    fn kerned(s: &str) -> i32 {
        let mut quarters = 0;
        let mut prev = '\0';
        for c in s.chars() {
            quarters += match c {
                'i' | 'l' => 9,
                'm' | 'w' => 27,
                ' ' | '\u{a0}' => 11,
                'é' => 19,
                '😀' => 33,
                _ => 17,
            };
            quarters += match (prev, c) {
                ('a', 'v') | ('v', 'a') | ('o', ' ') => -6,
                (' ', 'w') | ('f', 'i') => -3,
                ('w', ' ') | (' ', 'é') => 5,
                _ => 0,
            };
            prev = c;
        }
        (quarters + 3) / 4
    }

    fn unranged(lines: &[(String, i32, Range<usize>)]) -> Vec<(String, i32)> {
        lines.iter().map(|(line, w, _)| (line.clone(), *w)).collect()
    }

    fn assert_ranges(value: &str, lines: &[(String, i32, Range<usize>)]) {
        let bytes = value.as_bytes();
        for (line, _, range) in lines {
            let words: Vec<&str> = value[range.clone()].split(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')).filter(|w| !w.is_empty()).collect();
            assert_eq!(words.join(" "), *line, "{value:?} {range:?}");
            if !line.is_empty() {
                let (start, end) = (range.start, range.end);
                assert!(!is_break(bytes[start]) && (start == 0 || is_break(bytes[start - 1]) || bytes[start - 1] == b'-'), "{value:?} {range:?}");
                assert!(!is_break(bytes[end - 1]) && (end == bytes.len() || is_break(bytes[end]) || bytes[end - 1] == b'-'), "{value:?} {range:?}");
            }
        }
    }

    const LETTERS: [char; 16] = ['a', 'v', 'o', 'f', 'i', 'w', 'm', 'l', 't', 'e', 'n', 'é', '😀', '\u{a0}', '-', '7'];
    const BREAKS: [char; 5] = [' ', '\t', '\n', '\r', '\x0c'];

    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }

        fn any_char(&mut self) -> char {
            match self.below(8) {
                0 => ' ',
                1 if self.below(4) == 0 => BREAKS[self.below(BREAKS.len())],
                _ => LETTERS[self.below(LETTERS.len())],
            }
        }

        fn text(&mut self, chars: usize) -> String {
            (0..chars).map(|_| self.any_char()).collect()
        }

        fn word(&mut self) -> String {
            let len = 1 + self.below(8);
            (0..len).map(|_| LETTERS[self.below(LETTERS.len())]).collect()
        }

        fn breaks(&mut self) -> String {
            let len = 1 + self.below(3);
            (0..len).map(|_| BREAKS[self.below(BREAKS.len())]).collect()
        }

        fn at(&mut self, s: &str) -> usize {
            let n = s.chars().count();
            s.char_indices().map(|(i, _)| i).chain([s.len()]).nth(self.below(n + 1)).unwrap()
        }

        fn edit(&mut self, s: &str) -> String {
            let (a, b) = (self.at(s), self.at(s));
            let (i, j) = (a.min(b), a.max(b));
            let len = 1 + self.below(12);
            let blank = |c: char| BREAKS.contains(&c);
            match self.below(15) {
                0 => format!("{s}{}", self.any_char()),
                1 => format!("{s} {}", self.word()),
                2 => format!("{s}{}", self.word()),
                3 => format!("{s}{}", self.text(len)),
                4 => format!("{}{}{}", &s[..i], self.text(len), &s[i..]),
                5 => format!("{}{}", &s[..i], &s[j..]),
                6 => format!("{}{}{}", &s[..i], self.text(len), &s[j..]),
                7 => format!("{}{s}", self.text(len)),
                8 => s[j..].to_string(),
                9 => format!("{}{s}", self.breaks()),
                10 => s.trim_start_matches(blank).to_string(),
                11 => format!("{s}{}", self.breaks()),
                12 => s.trim_end_matches(blank).to_string(),
                13 => s[..i].to_string(),
                _ => {
                    let len = self.below(60);
                    self.text(len)
                }
            }
        }
    }

    #[test]
    fn a_text_wrapped_again_from_its_first_changed_line_is_the_text_wrapped_whole() {
        fn check(old: &str, lines: Vec<(String, i32, Range<usize>)>, new: &str, width: i32) -> Vec<(String, i32, Range<usize>)> {
            let whole = wrap_reference(new, width, kerned);
            assert_eq!(wrap_words(new, width, kerned), whole, "{new:?} at {width}");
            let ranged = wrap_words_ranged(new, width, kerned);
            assert_eq!(unranged(&ranged), whole, "{new:?} at {width}");
            assert_ranges(new, &ranged);
            assert_eq!(common_prefix(old, new), old.bytes().zip(new.bytes()).take_while(|(a, b)| a == b).count());
            let again = rewrap_words(old, lines, new, width, kerned);
            assert_eq!(again, ranged, "{old:?} -> {new:?} at {width}");
            again
        }
        let widths = [1, 12, 25, 40, 70, 120, 10_000];
        let fixed = [
            ("", "one two"),
            ("one two", ""),
            ("   ", " \t x \n"),
            ("x", "x y z"),
            ("abc def ghi", "abc de"),
            ("abc def", "abc def "),
            ("abc def ", "abc def"),
            ("aaa bbb", "aaa  bbb"),
            ("aaa bbb", "aaabbb"),
            ("aaabbb", "aaa bbb"),
            ("  lead on", "lead on"),
            ("lead on", "\nlead on"),
            ("é😀 ab", "é😀 abé"),
            ("é😀 ab", "è😀 ab"),
            ("wa va wa va wa", "wa va wa va wa va"),
            ("a\u{a0}b c", "a\u{a0}bc c"),
        ];
        for width in widths {
            for (old, new) in fixed {
                check(old, wrap_words_ranged(old, width, kerned), new, width);
            }
        }
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        for width in widths {
            for _ in 0..24 {
                let len = rng.below(100);
                let mut value = rng.text(len);
                let mut lines = wrap_words_ranged(&value, width, kerned);
                for _ in 0..16 {
                    let next = rng.edit(&value);
                    lines = check(&value, lines, &next, width);
                    value = next;
                }
            }
        }
    }

    #[test]
    fn appending_to_a_long_text_measures_only_its_last_lines() {
        let width = 60;
        let mut value = (0..400).map(|i| format!("w{i}")).collect::<Vec<_>>().join(" ");
        let mut lines = wrap_words_ranged(&value, width, kerned);
        assert!(lines.len() > 50);
        for tail in ["x", " w400", " w401 w402 w403", "y ", "z", "\n", " w404"] {
            let next = format!("{value}{tail}");
            let before = lines.len();
            let mut measured = Vec::new();
            let again = rewrap_words(&value, lines, &next, width, |s| {
                measured.push(s.to_string());
                kerned(s)
            });
            assert_eq!(unranged(&again), wrap_reference(&next, width, kerned), "{tail:?}");
            let last: Vec<&str> = again[before - 2..].iter().flat_map(|l| l.0.split(' ')).collect();
            assert!(measured.iter().filter(|s| s.as_str() != " ").all(|s| s.split(' ').all(|w| last.contains(&w))), "{tail:?}: {measured:?}");
            let mut whole = 0;
            wrap_reference(&next, width, |s| {
                whole += 1;
                kerned(s)
            });
            assert!(measured.len() <= 1 + 3 * last.len() && measured.len() * 20 < whole, "{tail:?}: {} of {whole}", measured.len());
            (value, lines) = (next, again);
        }
    }

    #[test]
    fn shared_offsets_move_nested_scrollers_and_absolute_children() {
        let outer = signal(30);
        let inner = signal(20);
        let leaf = canvas(20, 100, |_| {});
        let badge = canvas(10, 10, |_| {}).abs_top(5);
        let nested = column([leaf.clone(), badge.clone()]).height(40).scrollable(inner);
        let tree = column([canvas(20, 80, |_| {}), nested.clone(), canvas(20, 80, |_| {})])
            .height(60).scrollable(outer);
        layout_root(&tree, 100, 60, 0);
        assert_eq!(nested.rect().y, 50);
        assert_eq!(leaf.rect().y, 30);
        assert_eq!(badge.rect().y, 35);
        let Element::Container(c) = &tree else { unreachable!() };
        let Element::Container(n) = &nested else { unreachable!() };
        set_scroll(c, 50);
        assert_eq!(nested.rect().y, 30);
        assert_eq!(leaf.rect().y, 10);
        set_scroll(n, 40);
        assert_eq!(leaf.rect().y, -10);
        assert_eq!(badge.rect().y, -5);
        outer.set(40);
        inner.set(15);
        layout_root(&tree, 100, 60, 0);
        assert_eq!(nested.rect().y, 40);
        assert_eq!(leaf.rect().y, 25);
        assert_eq!(badge.rect().y, 30);
        let moved = column([nested.clone()]);
        layout_root(&moved, 100, 100, 0);
        assert_eq!(nested.rect().y, 0);
        assert_eq!(leaf.rect().y, -15);
        assert_eq!(badge.rect().y, -10);
        let detached = column([leaf.clone()]);
        layout_root(&detached, 100, 100, 0);
        assert_eq!(leaf.rect().y, 0);
    }

    #[test]
    fn leaf_boxes_apply_padding_dimensions_margins_and_absolute_edges() {
        let leaf = canvas(10, 12, |_| {}).padding_x(3).padding_y(4);
        assert_eq!(natural_w(&leaf), 16);
        assert_eq!(layout(&leaf, 0, 0, 100, None, 0), 20);
        let positioned = leaf.clone().width(24).height(30).abs_right(7).abs_bottom(9);
        let tree = column([positioned.clone()]).width(100).height(80);
        layout_root(&tree, 100, 80, 0);
        assert_eq!((positioned.rect().x, positioned.rect().y), (69, 41));
        let next = canvas(10, 10, |_| {}).margin_left(5).margin_right(7).margin_top(3).margin_bottom(4);
        let sibling = canvas(10, 10, |_| {});
        let tree = column([next.clone(), sibling.clone()]);
        layout(&tree, 0, 0, 100, None, 0);
        assert_eq!((next.rect().x, next.rect().y), (5, 3));
        assert_eq!(sibling.rect().y, 17);
    }

    #[test]
    fn absolute_leaf_can_stretch_between_opposite_edges() {
        let leaf = canvas(10, 10, |_| {}).abs_left(5).abs_right(7).abs_top(3).abs_bottom(9);
        let tree = column([leaf.clone()]).width(100).height(80);
        layout_root(&tree, 100, 80, 0);
        assert_eq!((leaf.rect().x, leaf.rect().y, leaf.rect().w, leaf.rect().h), (5, 3, 88, 68));
    }

    #[test]
    fn wrapped_rows_use_available_width_padding_gaps_and_cross_axis_alignment() {
        let first = canvas(30, 10, |_| {});
        let second = canvas(20, 20, |_| {});
        let third = canvas(30, 10, |_| {});
        let tree = row([first.clone(), second.clone(), third.clone()])
            .flex_wrap()
            .max_width(70)
            .padding(5)
            .gap(4)
            .items_center();
        assert_eq!(natural_w(&tree), 70);
        assert_eq!(layout(&tree, 0, 0, 100, None, 0), 44);
        assert_eq!((first.rect().x, first.rect().y), (5, 10));
        assert_eq!((second.rect().x, second.rect().y), (39, 5));
        assert_eq!((third.rect().x, third.rect().y), (5, 29));
        assert_eq!(layout(&tree, 0, 0, 40, None, 0), 58);
        assert_eq!((second.rect().x, second.rect().y), (5, 19));
        assert_eq!((third.rect().x, third.rect().y), (5, 43));
    }

    #[test]
    fn wrapped_rows_skip_hidden_and_absolute_children_and_allow_oversized_items() {
        let hidden = canvas(100, 100, |_| {}).visible(|| false);
        let overlay = column([canvas(5, 5, |_| {})]).abs_top(0).abs_left(0);
        let item = canvas(80, 10, |_| {});
        let tree = row([hidden, overlay.clone(), item.clone()])
            .flex_wrap()
            .max_width(40);
        assert_eq!(layout(&tree, 10, 20, 100, None, 0), 10);
        assert_eq!((item.rect().x, item.rect().y), (10, 20));
        assert_eq!((overlay.rect().x, overlay.rect().y), (10, 20));
    }

    #[test]
    fn cached_layout_moves_scrolled_and_absolute_children() {
        let scroll = signal(20);
        let leaf = canvas(10, 50, |_| {});
        let overlay = column([canvas(6, 8, |_| {})])
            .width(6).height(8).abs_right(2).abs_top(3);
        let tree = column([leaf.clone(), canvas(10, 50, |_| {}), overlay.clone()])
            .width(40).height(40).scrollable(scroll);
        layout(&tree, 5, 7, 40, None, 0);
        let old_leaf = leaf.rect();
        let old_overlay = overlay.rect();
        layout(&tree, 25, 37, 40, None, 0);
        assert_eq!((leaf.rect().x, leaf.rect().y), (old_leaf.x + 20, old_leaf.y + 30));
        assert_eq!((overlay.rect().x, overlay.rect().y), (old_overlay.x + 20, old_overlay.y + 30));
        assert_eq!(tree.scroll_max(), 60);
        scroll.set(0);
        layout(&tree, 25, 37, 40, None, 0);
        assert_eq!((leaf.rect().x, leaf.rect().y), (25, 37));
    }

    #[test]
    fn cached_layout_reflows_when_constraints_change() {
        let leaf = column([canvas(10, 10, |_| {})]).flex(1);
        let tree = column([canvas(10, 20, |_| {}), leaf.clone()]);
        layout_root(&tree, 100, 80, 0);
        assert_eq!((leaf.rect().y, leaf.rect().h), (20, 60));
        layout_root(&tree, 120, 100, 0);
        assert_eq!((leaf.rect().y, leaf.rect().w, leaf.rect().h), (20, 120, 80));
    }

    #[test]
    fn flex_items_stop_at_max_size_and_center_in_the_rest() {
        let modal = column([]).flex(1).max_height(60).max_width(50);
        let tree = column([modal.clone()]).justify_center().items_center();
        layout_root(&tree, 100, 100, 0);
        assert_eq!((modal.rect().y, modal.rect().h), (20, 60));
        assert_eq!((modal.rect().x, modal.rect().w), (25, 50));
    }

    #[test]
    fn max_height_clamps_elements_and_bounds_scrollable_containers() {
        let leaf = canvas(40, 120, |_| {}).max_height(50);
        assert_eq!(layout(&leaf, 0, 0, 100, None, 0), 50);
        assert_eq!(leaf.rect().h, 50);

        let fixed_leaf = canvas(40, 20, |_| {}).height(100).max_height(45);
        assert_eq!(layout(&fixed_leaf, 0, 0, 100, None, 0), 45);
        assert_eq!(fixed_leaf.rect().h, 45);

        let scroll = signal(0);
        let content = canvas(40, 260, |_| {});
        let scroller = column([content.clone()]).max_height(100).scrollable(scroll);
        let short_scroll = signal(0);
        let short_scroller = column([canvas(40, 40, |_| {})]).max_height(100).scrollable(short_scroll);
        let root = column([scroller.clone(), short_scroller.clone()]);
        layout_root(&root, 200, 400, 0);
        assert_eq!(scroller.rect().h, 100);
        assert_eq!(scroller.scroll_max(), 160);
        assert_eq!(short_scroller.rect().h, 40);
        assert_eq!(short_scroller.scroll_max(), 0);
    }

    #[test]
    fn a_flexible_body_gives_way_under_a_max_height() {
        let dialog = |body: i32| {
            let body = column([canvas(40, body, |_| {})]).flex(1).scrollable(signal(0));
            let all = column([canvas(40, 30, |_| {}), body.clone(), canvas(40, 20, |_| {})]).max_height(150);
            layout_root(&column([all.clone()]), 200, 400, 0);
            (all.rect().h, body.rect().h, body.scroll_max())
        };
        assert_eq!(dialog(60), (110, 60, 0), "as tall as it needs");
        assert_eq!(dialog(300), (150, 100, 200), "the body takes what the rest leaves and scrolls");
    }

    #[test]
    fn a_sideways_scroller_lays_out_whole_lines_and_says_how_wide() {
        let at = signal(crate::ScrollX::default());
        let line = canvas(300, 20, |_| {});
        let short = column([canvas(10, 20, |_| {})]).background(1);
        let place = column([line.clone(), short.clone()]).width(100).padding(10).scrollable_x(at);
        let tree = column([place.clone()]);
        layout_root(&tree, 400, 400, 0);
        assert_eq!((line.rect().x, line.rect().w), (10, 300));
        assert_eq!(short.rect().w, 300, "every line is as wide as the widest");
        assert_eq!(place.rect().w, 100);
        crate::win::run_tasks();
        assert_eq!(at.get(), crate::ScrollX { at: 0, view: 80, content: 300 });
        at.set(crate::ScrollX { at: 1000, ..at.get() });
        assert!(place.update_properties().1);
        for el in [&place, &tree] {
            let Element::Container(c) = el else { unreachable!() };
            c.forget_layout();
        }
        layout_root(&tree, 400, 400, 0);
        assert_eq!(line.rect().x, 10 - 220, "no farther than the end");
        crate::win::run_tasks();
        assert_eq!(at.get().at, 220);

        let long = crate::label("a line that would be far wider than it is asked to be").min_width(120);
        layout_root(&column([long.clone()]).width(100).scrollable_x(signal(Default::default())), 100, 100, 0);
        assert_eq!(long.rect().w, 120, "a min_width says how wide");
    }

    #[test]
    fn a_border_box_takes_room_whichever_way_it_is_written() {
        let height = |el: Element| {
            layout_root(&column([el.clone()]), 200, 200, 0);
            let Element::Container(c) = &el else { unreachable!() };
            let inner = c.children.borrow()[0].rect();
            (el.rect().h, inner.x, inner.w)
        };
        let content = || column([column([]).height(20)]);
        assert_eq!(height(content().padding(5).border(2, 0)), (30, 5, 190));
        assert_eq!(height(content().padding(5).border_box(2, 0)), (34, 7, 186));
        assert_eq!(height(content().border_box(2, 0).padding(5)), (34, 7, 186));
        assert_eq!(height(content().border_box(2, 0).border_box(1, 0)), (22, 1, 198));
    }

    fn sidebar(rows: i32) -> (Element, Element, Element, Element) {
        let items: Vec<Element> = (0..rows).map(|_| canvas(40, 20, |_| {})).collect();
        let shelf = canvas(40, 10, |_| {});
        let list = column(items.into_iter().chain([column([]).flex(1), shelf.clone()])).flex(1);
        let scroller = column([list.clone()]).flex(1).padding_y(5).scrollable(signal(0));
        let root = column([canvas(40, 30, |_| {}), scroller.clone(), canvas(40, 30, |_| {})]).height(200);
        (root, scroller, list, shelf)
    }

    #[test]
    fn flex_item_in_scroll_container_keeps_content_height_and_overflows() {
        let (root, scroller, list, shelf) = sidebar(10);
        layout_root(&root, 100, 200, 0);
        assert_eq!(scroller.rect().h, 140);
        assert_eq!(list.rect().h, 210);
        assert_eq!(scroller.scroll_max(), 210 + 10 - 140);
        assert_eq!(shelf.rect().y, scroller.rect().y + 5 + 200);
        let (root, scroller, list, shelf) = sidebar(2);
        layout_root(&root, 100, 200, 0);
        assert_eq!((list.rect().h, scroller.scroll_max()), (130, 0));
        assert_eq!(shelf.rect().y + shelf.rect().h, scroller.rect().y + 135);
    }

    #[test]
    fn scroll_containers_and_plain_columns_keep_flex_items_shrinkable() {
        let inner = column([canvas(40, 300, |_| {})]).flex(1).scrollable(signal(0));
        let outer = column([inner.clone()]).flex(1).scrollable(signal(0));
        let root = column([outer.clone()]).height(100);
        layout_root(&root, 100, 100, 0);
        assert_eq!((outer.scroll_max(), inner.rect().h, inner.scroll_max()), (0, 100, 200));
        let squashed = column([canvas(40, 300, |_| {})]).flex(1);
        layout_root(&column([squashed.clone()]).height(100), 100, 100, 0);
        assert_eq!(squashed.rect().h, 100);
    }

    #[test]
    fn min_size_freezes_flex_items_and_the_rest_reshare() {
        let a = canvas(0, 0, |_| {}).flex(1).min_width(80);
        let b = canvas(0, 0, |_| {}).flex(1);
        let c = canvas(0, 0, |_| {}).flex(2);
        layout_root(&row([a.clone(), b.clone(), c.clone()]).width(200), 200, 50, 0);
        assert_eq!((a.rect().w, b.rect().w, c.rect().w), (80, 40, 80));
        assert_eq!(c.rect().x + c.rect().w, 200);
        let top = column([]).flex(1).min_height(70);
        let rest = column([]).flex(1);
        layout_root(&column([top.clone(), rest.clone()]).height(100), 100, 100, 0);
        assert_eq!((top.rect().h, rest.rect().h, rest.rect().y), (70, 30, 70));
        let fixed = canvas(10, 10, |_| {}).width(30).height(5).min_width(50).min_height(20);
        layout_root(&column([fixed.clone()]), 100, 100, 0);
        assert_eq!((fixed.rect().w, fixed.rect().h), (50, 20));
        let floored = column([canvas(10, 10, |_| {})]).min_height(40).min_width(60);
        let tree = row([floored.clone()]);
        layout_root(&column([tree.clone()]), 100, 100, 0);
        assert_eq!((floored.rect().w, floored.rect().h, tree.rect().h), (60, 40, 40));
    }

    #[test]
    fn per_side_padding_offsets_content_and_sizes_the_box() {
        let leaf = canvas(40, 20, |_| {});
        let tree = column([leaf.clone()]).padding_left(3).padding_right(7).padding_top(11).padding_bottom(2);
        let box_ = row([tree.clone()]);
        layout_root(&box_, 300, 300, 0);
        assert_eq!((leaf.rect().x, leaf.rect().y, leaf.rect().w), (3, 11, 40));
        assert_eq!((tree.rect().w, tree.rect().h), (50, 33));
        let cell = canvas(40, 20, |_| {}).flex(1);
        let line = row([cell.clone()]).width(100).padding_x(4).padding_right(16);
        layout_root(&line, 100, 50, 0);
        assert_eq!((cell.rect().x, cell.rect().w), (4, 80));
        let both = column([canvas(10, 10, |_| {})]).padding(5).padding_top(1);
        layout_root(&row([both.clone()]), 100, 100, 0);
        assert_eq!((both.rect().w, both.rect().h), (20, 16));
    }

    #[test]
    fn letter_spacing_adds_after_every_char_in_width_and_wrapping() {
        let plain = crate::label("abcd").font_size(10);
        let spaced = crate::label("abcd").font_size(10).letter_spacing(1.5);
        let tight = crate::label("abcd").font_size(10).letter_spacing(-0.5);
        assert_eq!((natural_w(&plain), natural_w(&spaced), natural_w(&tight)), (20, 26, 18));
        let wrapped = crate::label("ab cd").font_size(10).letter_spacing(2.0).white_space(crate::WhiteSpace::Normal).width(30);
        layout_root(&column([wrapped.clone()]), 30, 100, 0);
        let fits = crate::label("ab cd").font_size(10).white_space(crate::WhiteSpace::Normal).width(30);
        layout_root(&column([fits.clone()]), 30, 100, 0);
        assert!(wrapped.rect().h > fits.rect().h);
    }

    #[test]
    fn fractional_line_height_stacks_lines_at_the_exact_pitch() {
        let para = |lh: f32| crate::label("aa bb cc").font_size(10).white_space(crate::WhiteSpace::Normal).width(20).line_height_px(lh);
        let three = para(22.75);
        layout_root(&column([three.clone()]), 100, 200, 0);
        assert_eq!(three.rect().h, 68);
        let Element::Leaf(leaf) = &three else { unreachable!() };
        let node = leaf.state.as_any().downcast_ref::<crate::element::TextNode>().unwrap();
        let ys: Vec<i32> = node.sel_lines(&leaf.box_).iter().map(|l| l.y).collect();
        assert_eq!(ys, [0, 22, 45]);
        let one = crate::label("aa").font_size(10).line_height_px(22.75);
        layout_root(&column([one.clone()]), 100, 200, 0);
        assert_eq!(one.rect().h, 23);
        let whole = crate::label("aa bb cc").font_size(10).white_space(crate::WhiteSpace::Normal).width(20).line_height(20);
        layout_root(&column([whole.clone()]), 100, 200, 0);
        assert_eq!(whole.rect().h, 60);
    }

    #[test]
    fn placing_a_measured_container_reuses_its_layout_unless_a_child_divides_the_height() {
        let rects = |el: &Element| {
            let mut out = Vec::new();
            fn walk(el: &Element, out: &mut Vec<Rect>) {
                out.push(el.rect());
                if let Element::Container(c) = el {
                    for child in c.children.borrow().iter() { walk(child, out); }
                }
            }
            walk(el, &mut out);
            out.iter().map(|r| (r.x, r.y, r.w, r.h)).collect::<Vec<_>>()
        };
        let build = || {
            let leaf = |h: i32| crate::column([]).height(h);
            let plain = crate::column([leaf(10), crate::row([leaf(7), leaf(9)]), leaf(4)]).padding(3);
            let flexed = crate::column([leaf(10), crate::column([leaf(5)]).flex(1), crate::column([leaf(15)]).flex(1)]);
            let stretched = crate::row([leaf(20), crate::column([leaf(2)]).stretch()]);
            crate::column([crate::column([plain, stretched]), flexed]).padding(2)
        };
        let kept = build();
        for (w, h) in [(120, 300), (120, 90), (80, 300), (120, 300)] {
            layout_root(&kept, w, h, 0);
            let fresh = build();
            layout_root(&fresh, w, h, 0);
            assert_eq!(rects(&kept), rects(&fresh), "at {w}x{h}");
        }
    }

    #[test]
    fn an_ellipsis_at_the_start_or_before_a_tail_keeps_the_other_end() {
        use crate::element::Ellipsis;
        let measure = |s: &str| s.chars().count() as i32 * 10;
        let cut = |value: &str, width: i32, place: Ellipsis| truncate_at(value, width, place, measure).0.into_owned();
        assert_eq!(cut("src/config.json", 150, Ellipsis::Start), "src/config.json");
        assert_eq!(cut("src/config.json", 100, Ellipsis::Start), "…nfig.json");
        assert_eq!(cut("src/éé", 30, Ellipsis::Start), "…éé");
        assert_eq!(cut("feature/long-name", 100, Ellipsis::Before(4)), "featu…name");
        assert_eq!(cut("feature/long-name", 20, Ellipsis::Before(4)), "…name", "the tail stays whole and the box cuts it");
        assert_eq!(cut("abcdef", 40, Ellipsis::Before(0)), "abc…");
        assert_eq!(cut("abcdef", 40, Ellipsis::Before(9)), "abc…");
        assert_eq!(cut("abcdef", 40, Ellipsis::End), "abc…");
        assert_eq!(truncate_at("feature/long-name", 100, Ellipsis::Before(4), measure).1, 100);
        assert_eq!(clamped_line("one two ", 100, measure).0, "one two…");
        assert_eq!(clamped_line("one two", 70, measure).0, "one tw…");
    }

    #[test]
    fn truncate_ellipsis_fits_within_width_and_preserves_utf8() {
        let measure = |s: &str| s.chars().count() as i32 * 10;
        assert_eq!(truncate_ellipsis("hello", 50, measure), ("hello".into(), 50));
        assert!(matches!(truncate_ellipsis("hello", 50, measure).0, std::borrow::Cow::Borrowed(_)));
        assert_eq!(truncate_ellipsis("abcdef", 35, measure), ("ab…".into(), 30));
        assert_eq!(truncate_ellipsis("abcdef", 10, measure), ("…".into(), 10));
        assert_eq!(truncate_ellipsis("abcdef", 5, measure), ("".into(), 0));
        assert_eq!(truncate_ellipsis("éééé", 25, measure), ("é…".into(), 20));
    }

    struct Recording;

    impl Recording {
        fn start() -> Self {
            crate::render::record::start_for_test([400, 600]);
            Recording
        }
    }

    impl Drop for Recording {
        fn drop(&mut self) {
            crate::render::record::stop();
            crate::win::measure_table_off(false);
        }
    }

    #[test]
    fn code_lines_lay_out_the_same_with_the_measure_table_and_ask_the_engine_far_less() {
        use crate::{rich, Span};
        let _recording = Recording::start();
        let line = |i: usize| {
            rich(vec![
                Span::new("    "),
                Span::new("let").weight(600),
                Span::new(format!(" x{} = ", i % 7)),
                Span::new("parse").mono(),
                Span::new(format!("(input, {});", i % 3)),
            ])
            .font_size(13)
        };
        let build = || {
            let lines: Vec<Element> = (0..60).map(line).collect();
            let wide: Vec<Element> = (0..4).map(|i| line(i * 5)).collect();
            let tree = column([column(lines.clone()).width(130).gap(2), row(wide.clone()).gap(4)]);
            (tree, lines.into_iter().chain(wide).collect::<Vec<_>>())
        };
        let laid = |off: bool| {
            crate::win::measure_table_off(off);
            let (tree, texts) = build();
            let before = crate::win::engine_calls();
            layout_root(&tree, 400, 600, 0);
            let calls = crate::win::engine_calls() - before;
            let rects: Vec<(i32, i32, i32, i32)> = texts.iter().map(|t| { let r = t.rect(); (r.x, r.y, r.w, r.h) }).collect();
            (rects, calls)
        };
        let (reference, asked) = laid(true);
        let (tabled, tabled_asked) = laid(false);
        assert_eq!(tabled, reference);
        assert!(tabled_asked * 5 < asked, "{tabled_asked} engine calls with the table, {asked} without");
        assert_eq!((crate::win::passes(), crate::win::measured_len()), (0, 0));
    }

    struct Failing;

    impl crate::leaf::Leaf for Failing {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn natural_width(&self, _box_: &crate::style::BoxStyle) -> i32 {
            crate::win::measure_text("boom", 13, 400);
            panic!("a leaf that fails in the layout")
        }

        fn layout_height(&self, _box_: &crate::style::BoxStyle, _width: i32, _offered_h: Option<i32>) -> i32 {
            0
        }

        fn paint(&self, _box_: &crate::style::BoxStyle, _fg: u32) {}
    }

    #[test]
    fn a_layout_that_panics_ends_its_measuring_scope() {
        let _recording = Recording::start();
        let unwound = std::panic::catch_unwind(|| {
            layout_root(&column([crate::label("boom").font_size(13), crate::leaf::leaf(Failing)]), 200, 100, 0);
        });
        assert!(unwound.is_err());
        assert_eq!((crate::win::passes(), crate::win::measured_len()), (0, 0));
        let before = crate::win::engine_calls();
        crate::win::measure_text("boom", 13, 400);
        assert_eq!(crate::win::engine_calls() - before, 1, "outside a pass the engine is asked");
    }

    #[test]
    fn grid_equal_columns_and_gaps() {
        use crate::{grid, Track};
        let a = column([]).height(40);
        let b = column([]).height(60);
        let c = column([]).height(40);
        let d = column([]).height(30);
        let root = grid([a.clone(), b.clone(), c.clone(), d.clone()])
            .grid_cols(3)
            .col_gap(10)
            .row_gap(8);
        // 320px = 3 * 100 + 2 * 10
        layout_root(&root, 320, 200, 0);
        assert_eq!(a.rect(), Rect { x: 0, y: 0, w: 100, h: 40 });
        assert_eq!(b.rect(), Rect { x: 110, y: 0, w: 100, h: 60 });
        assert_eq!(c.rect(), Rect { x: 220, y: 0, w: 100, h: 40 });
        // Second row starts below the tallest item in row 0 (60 + 8 = 68).
        assert_eq!(d.rect(), Rect { x: 0, y: 68, w: 100, h: 30 });

        // Mixed Px / Fr / Auto tracks.
        let p = column([]).height(20);
        let f = column([]).height(20);
        let auto_el = column([]).width(50).height(20);
        let mixed = grid([p.clone(), f.clone(), auto_el.clone()])
            .grid_cols([Track::Px(100), Track::Fr(1.0), Track::Auto])
            .gap(10);
        layout_root(&mixed, 320, 100, 0);
        // 320 - 20(gaps) - 100(px) - 50(auto) = 150(fr)
        assert_eq!(p.rect().w, 100);
        assert_eq!(f.rect(), Rect { x: 110, y: 0, w: 150, h: 20 });
        assert_eq!(auto_el.rect(), Rect { x: 270, y: 0, w: 50, h: 20 });
    }

    #[test]
    fn grid_spans_and_explicit_placement() {
        use crate::grid;
        let header = column([]).height(30).col_span(3);
        let sidebar = column([]).row_span(2);
        let main1 = column([]).height(40).col_span(2);
        let main2 = column([]).height(50);
        let main3 = column([]).height(50);
        let root = grid([header.clone(), sidebar.clone(), main1.clone(), main2.clone(), main3.clone()])
            .grid_cols(3)
            .gap(10);
        // 320px => 3 columns of 100px with 10px gap
        layout_root(&root, 320, 300, 0);
        assert_eq!(header.rect(), Rect { x: 0, y: 0, w: 320, h: 30 });
        assert_eq!(main1.rect(), Rect { x: 110, y: 40, w: 210, h: 40 });
        assert_eq!(main2.rect(), Rect { x: 110, y: 90, w: 100, h: 50 });
        assert_eq!(main3.rect(), Rect { x: 220, y: 90, w: 100, h: 50 });
        // Sidebar spans row 1 (40) + gap (10) + row 2 (50) = 100.
        assert_eq!(sidebar.rect(), Rect { x: 0, y: 40, w: 100, h: 100 });
    }

    #[test]
    fn grid_auto_fill_and_auto_fit() {
        use crate::grid;
        let items: Vec<_> = (0..2).map(|_| column([]).height(40)).collect();
        let filled = grid(items.clone()).grid_auto_fill(100).gap(10);
        // 320px fits 3 tracks of 100px + 2*10px gaps => each item is 100px wide.
        layout_root(&filled, 320, 100, 0);
        assert_eq!(items[0].rect().w, 100);
        assert_eq!(items[1].rect().w, 100);

        let items2: Vec<_> = (0..2).map(|_| column([]).height(40)).collect();
        let fitted = grid(items2.clone()).grid_auto_fit(100).gap(10);
        // AutoFit collapses the empty 3rd track so 2 items share 320 - 10 = 310 => 155px each.
        layout_root(&fitted, 320, 100, 0);
        assert_eq!(items2[0].rect().w, 155);
        assert_eq!(items2[1].rect().w, 155);
    }

    #[test]
    fn table_aligns_columns_and_handles_spans() {
        use crate::{table, tbody, td, th, thead, tr};
        let h1 = th(column([]).width(40).height(20)).padding(0);
        let h2 = th(column([]).width(60).height(20)).padding(0);
        let h3 = th(column([]).width(40).height(20)).padding(0);
        let c1 = td(column([]).width(100).height(20)).padding(0);
        let c2 = td(column([]).width(40).height(20)).padding(0);
        let c3 = td(column([]).width(40).height(20)).padding(0);
        let wide = td(column([]).width(120).height(24)).padding(0).col_span(2);
        let side = td(column([]).width(40).height(24)).padding(0);

        let r1 = tr([h1.clone(), h2.clone(), h3.clone()]);
        let r2 = tr([c1.clone(), c2.clone(), c3.clone()]);
        let r3 = tr([wide.clone(), side.clone()]);
        let tbl = table([thead([r1.clone()]), tbody([r2.clone(), r3.clone()])]);

        // Intrinsic col widths: col0=100, col1=60, col2=40 => sum=200.
        layout_root(&tbl, 200, 200, 0);
        assert_eq!(h1.rect().w, 100);
        assert_eq!(c1.rect().w, 100);
        assert_eq!(h2.rect(), Rect { x: 100, y: 0, w: 60, h: 20 });
        assert_eq!(c2.rect(), Rect { x: 100, y: 20, w: 60, h: 20 });
        assert_eq!(h3.rect(), Rect { x: 160, y: 0, w: 40, h: 20 });
        assert_eq!(wide.rect(), Rect { x: 0, y: 40, w: 160, h: 24 });
        assert_eq!(side.rect(), Rect { x: 160, y: 40, w: 40, h: 24 });
        assert_eq!(r1.rect(), Rect { x: 0, y: 0, w: 200, h: 20 });
        assert_eq!(r2.rect(), Rect { x: 0, y: 20, w: 200, h: 20 });
    }
}
