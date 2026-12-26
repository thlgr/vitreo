use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::damage;
use crate::element::{self, ContainerNode, Element, Rect};
#[cfg(test)]
use crate::idhash::IdMap;
use crate::layout;
use crate::leaf::UpdateCtx;
use crate::raster;
use crate::win;

use super::focus::{focused_leaf, settle_focus};
use super::layers::{release_render_caches, stir_kept, stir_touched_under_veil};
use super::paint::{repaint_damage, repaint_region};
use super::pointer::{end_hover, sample_hover};
use super::scroll::{
    add_scrollbar_change, anchors_moved, capture_known_scrolls, capture_scroll, end_landings,
    fade_strips, fades_of, fixed_damage, forget_inks, forget_plans, grow_box, hand_over,
    inks_changed, kept_anchors, landing_in, move_pixels, plan_from, planned, reaches,
    restore_scroll, scroll_backdrop_safe, scroll_offset, scrollbar, slid_band, KeptAnchors,
    ScrollAnchor, ScrollPlan, Scrollbar, SCROLLBAR_INSET, SCROLLBAR_WIDTH,
};
use super::{
    add_rect, add_rect_change, cast_rect, casts_in, child_range, edge_ink, forget_measures,
    id_of, ink_rect, intersects, link_subtree, mark_polled, mount, note_boundary, note_structure,
    request_update, restack, root_bg, start_over, take_fonts, union_rect, window_rect, Registry,
    AFRESH, ANCHOR_EPOCH, DIRTY, DRAG, EPOCH, FULL, HAS_BACKDROPS, KEPT_ANCHORS, LAZY,
    LAZY_PENDING, MOVE_DRAG, POINTER, SCROLLS, SCROLL_DRAG, STIR_AGAIN, STRUCTURE, WIDGET_DAMAGE,
};
#[cfg(test)]
use super::{link_children, LOOKS, NOTED};

/// Drains damage queued during the pass so it repaints in the current frame.
pub(super) fn take_late_damage(dmg: &mut damage::Damage) {
    let late = WIDGET_DAMAGE.with(|damage| std::mem::take(&mut damage.borrow_mut().rects));
    for r in late { dmg.add(r); }
}

#[cfg(test)]
#[derive(Clone, Copy)]
pub(super) struct LayoutState {
    rect: Rect,
    scrollbar: Option<Scrollbar>,
    leaf: bool,
    edge: i32,
    view: Rect,
    scroller: usize,
}

pub(super) enum Touch {
    Placed { el: Element, old: Rect, bar: Option<Scrollbar>, fades: [i32; 4] },
    Scrolled(Rc<ContainerNode>),
}

thread_local! {
    /// Active window rect while layout changes are being recorded in `TOUCHES`.
    static TOUCHING: Cell<Option<Rect>> = const { Cell::new(None) };
    pub(super) static TOUCHES: RefCell<Vec<Touch>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn touching() -> bool {
    TOUCHING.get().is_some()
}

/// Screen-space pixel scroll recorded during layout (pixels in `copied` shifted by `dy`).
pub(super) struct Slide {
    pub(super) scroller: usize,
    pub(super) copied: Rect,
    pub(super) dy: i32,
}

impl Slide {
    pub(super) fn carried(&self, r: Rect) -> Rect {
        Rect { y: r.y + self.dy, ..r }.intersect(self.copied)
    }
}

/// Slides of one frame; `repairs` are painted individually so merging them into `dmg` doesn't inflate damage to the whole container.
#[derive(Default)]
pub(super) struct Slides {
    pub(super) made: Vec<Slide>,
    pub(super) repairs: Vec<Rect>,
}

impl Slides {
    pub(super) fn carry(&self, r: Rect, dmg: &mut damage::Damage) {
        if self.made.is_empty() { return; }
        let mut places = vec![r];
        for slide in &self.made {
            for i in 0..places.len() {
                let moved = slide.carried(places[i]);
                if moved.w > 0 && moved.h > 0 { places.push(moved); }
            }
        }
        for place in &places[1..] { dmg.add(*place); }
    }
}

pub(super) fn painted_before(el: &Element) -> (Rect, i32) {
    let drift = el.box_style().map_or(0, |s| s.rect.drift());
    let r = union_rect(el);
    (Rect { y: r.y + drift, ..r }, drift)
}

pub(super) fn note_placed(el: &Element, old: Rect, drift: i32) {
    #[cfg(test)]
    NOTED.set(NOTED.get() + 1);
    el.link().touched.set(1);
    let down = |r: Rect| Rect { y: r.y + drift, ..r };
    let bar = match el {
        Element::Container(c) => scrollbar(c).map(|bar| Scrollbar { track: down(bar.track), thumb: down(bar.thumb) }),
        _ => None,
    };
    TOUCHES.with(|touches| touches.borrow_mut().push(Touch::Placed { el: el.clone(), old, bar, fades: fades_of(el) }));
}

pub(crate) fn laid(el: &Element) {
    if !touching() { return; }
    // Invalidate inks even if already touched by `moved()`, since its interior may change here.
    inks_changed(el);
    if el.link().touched.get() != 0 { return; }
    let (old, drift) = painted_before(el);
    note_placed(el, old, drift);
}

/// Records a move of `el` by `(dx, dy)`; returns `false` if offscreen both before and after so callers can skip descendants.
pub(crate) fn moved(el: &Element, dx: i32, dy: i32) -> bool {
    let Some(window) = TOUCHING.get() else { return false };
    if el.link().touched.get() != 0 { return true; }
    let (old, drift) = painted_before(el);
    let new = Rect { x: old.x + dx, y: old.y + dy, ..old };
    if !intersects(old, window) && !intersects(new, window) { return false; }
    note_placed(el, old, drift);
    true
}

pub(crate) fn scrolled(c: &Rc<ContainerNode>, shift: &crate::style::ScrollShift) {
    if !touching() || shift.before.get().is_some() { return; }
    shift.before.set(Some(shift.y.get()));
    TOUCHES.with(|touches| touches.borrow_mut().push(Touch::Scrolled(c.clone())));
}

pub(super) fn holders_clip(el: &Element, root: &Element, slides: &[Slide]) -> Option<(Rect, i32)> {
    let mut view = window_rect();
    if el.same(root) { return Some((view, 0)); }
    let mut carry = 0;
    let mut parent = el.link().parent();
    while let Some(node) = parent {
        match &node {
            Element::Show(n) if !n.value.get() => return None,
            Element::Container(holder) => {
                if !holder.shown.get() { return None; }
                if holder.clips() { view = view.intersect(holder.rect.get()); }
                if carry == 0 { carry = slid(holder, slides); }
            }
            _ => {}
        }
        if node.same(root) { return Some((view, carry)); }
        parent = node.link().parent();
    }
    None
}

pub(super) fn slid(c: &Rc<ContainerNode>, slides: &[Slide]) -> i32 {
    slides.iter().find(|slide| slide.scroller == Rc::as_ptr(c) as usize).map_or(0, |slide| slide.dy)
}

pub(super) struct Clips<'a> {
    root: &'a Element,
    slides: &'a [Slide],
    kept: [(usize, Option<(Rect, i32)>); 8],
    next: usize,
}

impl<'a> Clips<'a> {
    fn new(root: &'a Element, slides: &'a [Slide]) -> Self {
        Clips { root, slides, kept: [(0, None); 8], next: 0 }
    }

    fn of(&mut self, el: &Element) -> Option<(Rect, i32)> {
        let holder = el.link().parent_id();
        if holder == 0 { return holders_clip(el, self.root, self.slides); }
        if let Some(found) = self.kept.iter().find(|kept| kept.0 == holder) { return found.1; }
        let clip = holders_clip(el, self.root, self.slides);
        self.kept[self.next] = (holder, clip);
        self.next = (self.next + 1) % self.kept.len();
        clip
    }
}

pub(super) fn content_drift(c: &ContainerNode) -> i32 {
    match c.scroll_shift.borrow().as_ref() {
        Some(shift) => shift.drift(),
        None => c.rect.drift(),
    }
}

pub(super) fn noted(el: &Element) -> bool {
    match el {
        Element::Show(n) => noted(&n.inner),
        Element::Reactive(n) => noted(&n.inner.borrow()),
        _ => el.link().touched.get() != 0,
    }
}

/// Disjoint child ranges covering both current and pre-drift `clip` without duplicates.
pub(super) fn carried_ranges(c: &ContainerNode, kids: &[Element], clip: Rect, drift: i32) -> [std::ops::Range<usize>; 3] {
    let now = child_range(c, kids, clip);
    let was = child_range(c, kids, Rect { y: clip.y - drift, ..clip });
    [was.start..was.end.min(now.start).max(was.start), now.clone(), was.start.max(now.end).min(was.end)..was.end]
}

pub(super) fn moved_ink(el: &Element, clip: Rect, drift: i32, ink: &mut [Option<Rect>; 2]) {
    if el.hidden() { return; }
    if !casts_in(el, clip) && !casts_in(el, Rect { y: clip.y - drift, ..clip }) { return; }
    match el {
        Element::Show(n) => return moved_ink(&n.inner, clip, drift, ink),
        Element::Reactive(n) => return moved_ink(&n.inner.borrow(), clip, drift, ink),
        _ => {}
    }
    let now = if el.box_style().is_some_and(|s| !s.transform.get().is_identity()) { cast_rect(el) } else { union_rect(el) };
    for (place, ink) in [now, Rect { y: now.y + drift, ..now }].iter().zip(ink.iter_mut()) {
        let r = place.intersect(clip);
        if r.w > 0 && r.h > 0 { grow_box(ink, r); }
    }
    let Element::Container(c) = el else { return };
    if c.clips() || !c.transform.get().is_identity() { return; }
    let children = c.children.borrow();
    for range in carried_ranges(c, &children, clip, drift) {
        for child in &children[range] { moved_ink(child, clip, drift, ink); }
    }
}

pub(super) fn carried_ink(c: &ContainerNode, clip: Rect, drift: i32, dmg: &mut damage::Damage) {
    if clip.w <= 0 || clip.h <= 0 { return; }
    let children = c.children.borrow();
    for range in carried_ranges(c, &children, clip, drift) {
        for child in &children[range] {
            if noted(child) { continue; }
            let mut ink = [None; 2];
            moved_ink(child, clip, drift, &mut ink);
            for r in ink.into_iter().flatten() { add_rect(dmg, r.inflate(1).intersect(clip)); }
        }
    }
}

pub(super) fn replaced(c: &Rc<ContainerNode>, touches: &[Touch]) -> bool {
    let mut node = Some(Element::Container(c.clone()));
    while let Some(el) = node {
        if el.link().touched.get() != 0 {
            let moved = |touch: &Touch| matches!(touch, Touch::Placed { el: placed, old, .. } if placed.same(&el) && *old != union_rect(placed));
            if touches.iter().any(moved) { return true; }
        }
        node = el.link().parent();
    }
    false
}

/// Area in `r` of leaves that stayed in place on screen and will have to be redrawn after a pixel slide.
pub(super) fn held_area(touches: &[Touch], r: Rect) -> i64 {
    touches.iter().map(|touch| match touch {
        Touch::Placed { el: el @ Element::Leaf(_), old, .. } if *old == union_rect(el) => old.intersect(r).area(),
        _ => 0,
    }).sum()
}

pub(super) fn carried_area(c: &ContainerNode, clip: Rect) -> i64 {
    if clip.w <= 0 || clip.h <= 0 { return 0; }
    let children = c.children.borrow();
    children[child_range(c, &children, clip)].iter().map(|child| kept_area(child, clip)).sum()
}

pub(super) fn kept_area(el: &Element, clip: Rect) -> i64 {
    if el.hidden() { return 0; }
    match el {
        Element::Show(n) => return kept_area(&n.inner, clip),
        Element::Reactive(n) => return kept_area(&n.inner.borrow(), clip),
        _ => {}
    }
    let seen = union_rect(el).intersect(clip);
    if seen.w <= 0 || seen.h <= 0 { return 0; }
    if el.link().touched.get() == 0 { return seen.area(); }
    let Element::Container(c) = el else { return 0 };
    carried_area(c, if c.clips() { clip.intersect(c.rect.get()) } else { clip })
}

pub(super) fn slide(root: &Element, c: &Rc<ContainerNode>, touches: &[Touch], dmg: &mut damage::Damage, slides: &mut Slides) {
    let Some(dy) = c.scroll_shift.borrow().as_ref().and_then(|shift| Some(shift.y.get() - shift.before.get()?)) else { return };
    // Under a scroll this layout made as well, `c` is not where its picture is either.
    if dy == 0 || c.rect.drift() != 0 || !win::pixels_move() { return; }
    let r = c.rect.get().intersect(window_rect());
    if r.w <= 0 || dy.abs() >= r.h { return; }
    // Require saved area to exceed twice the redraw cost.
    let saved = carried_area(c, r) - 2 * held_area(touches, r);
    if saved <= 2 * (Rect { h: dy.abs(), ..r }).area() || replaced(c, touches) { return; }
    let (layer, plane) = planned(root, c, r);
    let (copy, fixed, flat) = if layer == Some(true) {
        (r, Vec::new(), false)
    } else {
        match plane.and_then(|plane| plan_from(plane, r, dy)) {
            Some(ScrollPlan::Flat { copy, fixed, .. }) => (copy, fixed, true),
            Some(ScrollPlan::Gradient { copy, fixed }) => (copy, fixed, false),
            None => return,
        }
    };
    // Drawing glass again, with all it blurs, costs more than a slide saves.
    if HAS_BACKDROPS.get() && !scroll_backdrop_safe(root, r, c, &[]) { return; }
    let band = if flat { slid_band(c, r, copy, dy, touches) } else { r };
    let narrow = band != r;
    let copy = copy.intersect(band);
    let copied = Rect { y: copy.y + dy.max(0), h: copy.h - dy.abs(), ..copy };
    let mut repairs = Vec::new();
    raster::subtract_rect(band, copied, &mut repairs);
    // Inflate 1px into the moved region for edge pixels.
    for strip in &mut repairs { *strip = strip.inflate(1).intersect(band); }
    let fixed: Vec<Rect> = if narrow { fixed.into_iter().filter(|kept| intersects(*kept, copy)).collect() } else { fixed };
    repairs.extend(fixed_damage(&fixed, copy, dy).rects);
    // Whole-width slides shift the scrollbar too; narrow bands leave it in place.
    if c.scrollbar_shown.get() && !narrow {
        let whole = c.rect.get();
        repairs.push(Rect { x: whole.x + whole.w - SCROLLBAR_INSET - SCROLLBAR_WIDTH - 1, w: SCROLLBAR_WIDTH + 2, ..r }.intersect(r));
    }
    if saved <= 2 * repairs.iter().map(Rect::area).sum::<i64>() { return; }
    let slide = Slide { scroller: Rc::as_ptr(c) as usize, copied, dy };
    // What was waiting to be drawn again went along with the picture.
    let moved = |rects: &[Rect]| rects.iter().map(|r| slide.carried(*r)).filter(|r| r.w > 0 && r.h > 0).collect::<Vec<_>>();
    for r in moved(&dmg.rects) { dmg.add(r); }
    let waiting = moved(&slides.repairs);
    slides.repairs.extend(waiting);
    move_pixels(copy, dy);
    hand_over(&[copied]);
    crate::stats::work::add(crate::stats::work::SLIDES, 1);
    slides.repairs.extend(repairs);
    slides.made.push(slide);
}

pub(super) fn resolve_touches(root: &Element, dmg: &mut damage::Damage, bars: &[Rect], mut slides: Option<&mut Slides>) {
    let mut touches = TOUCHES.with(|touches| std::mem::take(&mut *touches.borrow_mut()));
    crate::stats::work::add(crate::stats::work::TOUCHED, touches.len() as u64);
    let window = window_rect();
    let first = slides.as_ref().map_or(0, |slides| slides.made.len());
    if let Some(slides) = slides.as_deref_mut() {
        for touch in &touches {
            if let Touch::Scrolled(c) = touch { slide(root, c, &touches, dmg, slides); }
        }
    }
    // Only slice slides from this layout pass; earlier passes' slides are already reflected in rects.
    let (made, repairs): (&[Slide], &[Rect]) = slides.as_deref().map_or((&[], &[]), |slides| (&slides.made[first..], &slides.repairs));
    // Skip damage already covered by slide repairs so merging doesn't inflate `dmg`.
    let note = |dmg: &mut damage::Damage, r: Rect, carried: bool| {
        if repairs.iter().any(|repair| repair.intersect(r) == r) { return; }
        add_rect(dmg, r);
        if !carried {
            for slide in made { add_rect(dmg, slide.carried(r)); }
        }
    };
    for &bar in bars { note(dmg, bar, false); }
    let mut clips = Clips::new(root, made);
    let mut found = damage::Damage::new();
    for touch in &touches {
        match touch {
            Touch::Placed { el, old, bar, fades } => {
                let held = clips.of(el);
                let carry = held.map_or(0, |held| held.1);
                let down = |r: Rect| Rect { y: r.y + carry, ..r };
                let old = down(*old);
                let bar = bar.map(|bar| Scrollbar { track: down(bar.track), thumb: down(bar.thumb) });
                let new = union_rect(el);
                let new_bar = match el { Element::Container(c) => scrollbar(c), _ => None };
                if matches!(el, Element::Leaf(_)) && old.w != new.w && old.w > 0 && old.h > 0 {
                    // Leaf content (wrapping, ellipsis, alignment) depends on width, so repaint it whole.
                    found.add(old.inflate(1));
                    found.add(new.inflate(1));
                } else {
                    add_rect_change(&mut found, old, new, edge_ink(el));
                }
                add_scrollbar_change(&mut found, bar, new_bar);
                // Changed fade extents alter edge alpha even where content didn't move.
                if *fades != fades_of(el) {
                    if let Element::Container(c) = el { for strip in fade_strips(c) { add_rect(&mut found, strip); } }
                }
                if !found.rects.is_empty() {
                    // Clipping by the new holder clip is sound because any resized clipper notes its own damage.
                    let clip = held.map_or(window, |held| held.0);
                    for r in found.rects.drain(..) { note(dmg, r.intersect(clip), carry != 0); }
                }
                let Element::Container(c) = el else { continue };
                let drift = content_drift(c) + carry + slid(c, made);
                if drift == 0 { continue; }
                let Some((clip, _)) = held else { continue };
                carried_ink(c, if c.clips() { clip.intersect(c.rect.get()) } else { clip }, drift, dmg);
            }
            Touch::Scrolled(c) => {
                // One the layout wrote has said what its scroll carried, as any holder does.
                if c.box_.link.touched.get() != 0 { continue; }
                let carry = clips.of(&Element::Container(c.clone())).map_or(0, |held| held.1);
                let drift = content_drift(c) + carry + slid(c, made);
                if drift == 0 { continue; }
                if let Some(view) = shown_part(c, root) { carried_ink(c, view, drift, dmg); }
            }
        }
    }
    stir_touched_under_veil(&touches);
    // Clear touch flags only after the loop; `carried_ink` reads them to skip already-placed children.
    for touch in &touches {
        match touch {
            Touch::Placed { el, .. } => el.link().touched.set(0),
            Touch::Scrolled(c) => {
                if let Some(shift) = c.scroll_shift.borrow().as_ref() { shift.before.set(None); }
            }
        }
    }
    touches.clear();
    TOUCHES.with(|kept| {
        let mut kept = kept.borrow_mut();
        if kept.is_empty() { *kept = touches; }
    });
}

pub(super) fn layout_noting(root: &Element, w: i32, h: i32, bg: u32, anchors: Vec<ScrollAnchor>, dmg: &mut damage::Damage, slides: Option<&mut Slides>) {
    TOUCHING.set(Some(window_rect()));
    {
        #[cfg(feature = "profile")]
        let _profile = crate::profile::Span::new(2);
        let _timed = crate::stats::work::time(crate::stats::work::T_LAYOUT);
        layout::layout_root(root, w, h, bg);
    }
    let mut bars = damage::Damage::new();
    restore_scroll(root, anchors, &mut bars);
    TOUCHING.set(None);
    let _timed = crate::stats::work::time(crate::stats::work::T_COLLECT);
    crate::memtag("damage", || resolve_touches(root, dmg, &bars.rects, slides));
}

pub(super) fn repaint_asked(root: &Element, dmg: &mut damage::Damage, visibility: &[VisibilityChange], repaint: &[Element]) {
    let mut clips = Clips::new(root, &[]);
    for change in visibility {
        if !change.is_visible { continue; }
        if let Some((clip, _)) = clips.of(&change.el) { add_rect(dmg, ink_rect(&change.el).inflate(1).intersect(clip)); }
    }
    for el in repaint {
        let Some((clip, _)) = clips.of(el) else { continue };
        let r = match el {
            Element::Reactive(_) | Element::Show(_) => ink_rect(el),
            _ => cast_rect(el),
        };
        add_rect(dmg, r.inflate(1).intersect(clip));
    }
}

#[cfg(test)]
pub(super) fn layout_diff(
    before: &IdMap<usize, LayoutState>,
    after: &IdMap<usize, LayoutState>,
    visibility: &[VisibilityChange],
    repaint: &[Element],
    slides: &[Slide],
) -> Vec<Rect> {
    let moved = |old: &LayoutState| {
        let mut state = *old;
        if slides.is_empty() { return (state, false); }
        let mut holders = Vec::new();
        let mut holder = old.scroller;
        while holder != 0 {
            holders.push(holder);
            holder = before.get(&holder).map_or(0, |state| state.scroller);
        }
        let mut taken = false;
        for slide in slides.iter().filter(|slide| holders.contains(&slide.scroller)) {
            let down = |r: Rect| Rect { y: r.y + slide.dy, ..r };
            state.rect = down(state.rect);
            state.scrollbar = state.scrollbar.map(|bar| Scrollbar { track: down(bar.track), thumb: down(bar.thumb) });
            state.view = down(state.view).intersect(slide.copied);
            taken = true;
        }
        (state, taken)
    };
    let mut out = Vec::new();
    let mut found = damage::Damage::new();
    for (id, old) in before {
        let (old, taken) = &moved(old);
        let Some(new) = after.get(id) else {
            out.push(old.rect.intersect(old.view));
            continue;
        };
        if old.leaf && old.rect.w != new.rect.w {
            out.push(old.rect.inflate(1).intersect(old.view));
            out.push(new.rect.inflate(1).intersect(new.view));
            continue;
        }
        add_rect_change(&mut found, old.rect, new.rect, old.edge.max(new.edge));
        add_scrollbar_change(&mut found, old.scrollbar, new.scrollbar);
        for r in found.rects.drain(..) {
            out.push(r.intersect(old.view));
            out.push(r.intersect(new.view));
        }
        if *taken { raster::subtract_rect(new.rect.intersect(new.view), old.view, &mut out); }
    }
    for slide in slides {
        if let Some(bar) = before.get(&slide.scroller).and_then(|state| state.scrollbar) { out.push(slide.carried(bar.track)); }
    }
    for (id, new) in after {
        if !before.contains_key(id) {
            out.push(new.rect.inflate(1).intersect(new.view));
            add_scrollbar_change(&mut found, None, new.scrollbar);
            for r in found.rects.drain(..) { out.push(r.intersect(new.view)); }
        }
    }
    let ids = visibility.iter().map(|change| (id_of(&change.el), change.was_visible, change.is_visible));
    for (id, was, is) in ids.chain(repaint.iter().map(|el| (id_of(el), true, true))) {
        if let Some((old, _)) = before.get(&id).filter(|_| was).map(moved) { out.push(old.rect.inflate(1).intersect(old.view)); }
        if let Some(new) = after.get(&id).filter(|_| is) { out.push(new.rect.inflate(1).intersect(new.view)); }
    }
    out
}

#[cfg(test)]
pub(super) fn unrepainted(expected: &[Rect], repainted: &[Rect]) -> Vec<Rect> {
    let window = window_rect();
    let covers = |d: &Rect, r: &Rect| d.x <= r.x && d.y <= r.y && d.x + d.w >= r.x + r.w && d.y + d.h >= r.y + r.h;
    expected
        .iter()
        .map(|r| r.intersect(window))
        .filter(|r| r.w > 0 && r.h > 0 && !repainted.iter().any(|d| covers(d, r)))
        .collect()
}

#[derive(Clone)]
pub(super) struct VisibilityChange {
    pub(super) el: Element,
    #[cfg(test)]
    pub(super) was_visible: bool,
    pub(super) is_visible: bool,
}

pub(super) fn shown_part(c: &Rc<ContainerNode>, root: &Element) -> Option<Rect> {
    if !c.shown.get() { return None; }
    let (view, _) = holders_clip(&Element::Container(c.clone()), root, &[])?;
    Some(if c.clips() { view.intersect(c.rect.get()) } else { view })
}

pub(super) fn focus_holders(root: &Element) -> Vec<usize> {
    let mut chain = Vec::new();
    let Some(leaf) = element::focus_key().and_then(|key| focused_leaf(root, &key)) else { return chain };
    let mut parent = leaf.box_.link.parent();
    while let Some(node) = parent {
        chain.push(id_of(&node));
        parent = node.link().parent();
    }
    chain
}

pub(super) struct Settled {
    pub(super) changed: bool,
    pub(super) ahead: bool,
}

pub(super) fn held_at(list: &Rc<ContainerNode>, view: Rect) -> i32 {
    let mut node = Some(Element::Container(list.clone()));
    while let Some(el) = node {
        if let Element::Container(c) = &el {
            if let Some(scroll) = c.scroll.get() {
                if let Some((target, _)) = landing_in(c, scroll.get_untracked()) { return target.rect().y; }
                let at_end = c.follow_bottom.get().is_some_and(|distance| c.scroll_max.get() - scroll_offset(c) <= distance);
                return if at_end { view.y + view.h } else { view.y };
            }
        }
        node = el.link().parent();
    }
    view.y
}

pub(super) fn away(r: Rect, top: i32, bottom: i32) -> i32 {
    if r.y >= bottom { r.y - bottom } else if r.y + r.h <= top { top - r.y - r.h } else { 0 }
}

/// Wakes visible lazy rows (and optionally one offscreen batch) and sleeps far rows; caps each round by typical built height so bad estimates don't over-build.
pub(super) fn settle_lazy_rows(root: &Element, beyond: bool) -> Settled {
    let lists = LAZY.with(Registry::live);
    if lists.is_empty() {
        end_landings();
        return Settled { changed: false, ahead: false };
    }
    let rerun = |row: &Element| {
        if let Element::Reactive(n) = row { n.listener.notify(); }
    };
    // A row that is put away takes its elements with it: not under a selection or a drag.
    let may_sleep = !crate::select::active()
        && DRAG.with(|d| d.borrow().is_none())
        && MOVE_DRAG.with(|d| d.borrow().is_none())
        && SCROLL_DRAG.with(|d| d.borrow().is_none());
    let mut focus: Option<Vec<usize>> = None;
    let mut settled = Settled { changed: false, ahead: false };
    let mut shown_asleep = false;
    for list in lists {
        let Some(c) = list.container.upgrade() else { continue };
        let Some(view) = shown_part(&c, root) else { continue };
        if view.w <= 0 || view.h <= 0 { continue; }
        let kids = c.children.borrow();
        let rows = list.rows.borrow();
        if rows.len() != kids.len() { continue; }
        // Hysteresis: wake 1 viewport ahead, keep 3 viewports alive to avoid thrashing.
        let reach = view.h.max(400);
        let within = |reach: i32| child_range(&c, &kids, Rect { y: view.y - reach, h: view.h + 2 * reach, ..view });
        let asleep = |range: std::ops::Range<usize>| range.filter(|i| !rows[*i].awake.get()).collect::<Vec<_>>();
        let near = within(reach);
        let bottom = view.y + view.h;
        let mut wake = asleep(within(0));
        let (from, mut room) = if wake.is_empty() {
            if beyond { wake = asleep(near.clone()); }
            ((view.y, bottom), (view.h / 2).max(200))
        } else {
            shown_asleep = true;
            let held = held_at(&c, view);
            let covered = wake.iter().map(|i| {
                let r = kids[*i].rect();
                ((r.y + r.h).min(bottom) - r.y.max(view.y)).max(0)
            });
            ((held, held), covered.sum::<i32>().max(1))
        };
        if !wake.is_empty() {
            wake.sort_by_key(|i| away(kids[*i].rect(), from.0, from.1));
            let built = near.clone().filter(|i| rows[*i].awake.get()).map(|i| layout::room_taken(&kids[i])).filter(|h| *h > 0);
            let (sum, count) = built.fold((0i64, 0i64), |(sum, count), h| (sum + i64::from(h), count + 1));
            let typical = if count > 0 { (sum / count) as i32 } else { view.h / 4 };
            for i in wake {
                rows[i].awake.set(true);
                list.awake.set(list.awake.get() + 1);
                rerun(&kids[i]);
                settled.changed = true;
                let estimate = rows[i].height.get();
                if estimate == 0 { continue; }
                room -= estimate.max(typical);
                if room <= 0 { break; }
            }
        }
        settled.ahead |= near.clone().any(|i| !rows[i].awake.get());
        if !may_sleep { continue; }
        let keep = within(reach * 3);
        if list.awake.get() <= keep.clone().filter(|i| rows[*i].awake.get()).count() { continue; }
        for i in (0..keep.start).chain(keep.end..kids.len()) {
            if !rows[i].awake.get() { continue; }
            if focus.get_or_insert_with(|| focus_holders(root)).contains(&id_of(&kids[i])) { continue; }
            rows[i].height.set(layout::room_taken(&kids[i]));
            rows[i].awake.set(false);
            list.awake.set(list.awake.get() - 1);
            rerun(&kids[i]);
            settled.changed = true;
        }
    }
    // Every row on screen has its real height: a jump has nothing left to wait for.
    if !shown_asleep { end_landings(); }
    settled
}

pub(super) fn build_lazy_rows(
    root: &Element,
    bg: u32,
    dmg: &mut damage::Damage,
    visibility: &mut Vec<VisibilityChange>,
    repaint_after_layout: &mut Vec<Element>,
    mut slides: Option<&mut Slides>,
) {
    let (w, h) = win::size();
    for round in 0.. {
        let settled = settle_lazy_rows(root, round == 0);
        if !settled.changed {
            if settled.ahead {
                LAZY_PENDING.set(true);
                request_update();
            } else if round > 0 && !root.link().dirty.get() && !FULL.get() {
                // Waking rows asked for a frame; nothing is left for it to do.
                DIRTY.set(false);
            }
            return;
        }
        if round == 32 {
            LAZY_PENDING.set(true);
            request_update();
            return;
        }
        let anchors = capture_known_scrolls(root);
        update_node(root, dmg, &mut false, visibility, repaint_after_layout, false);
        layout_noting(root, w, h, bg, anchors, dmg, slides.as_deref_mut());
    }
}

#[cfg(test)]
pub(super) fn collect_layout_state(el: &Element, view: Rect, scroller: usize, out: &mut IdMap<usize, LayoutState>, include_hidden: &[usize]) {
    if el.box_style().is_some_and(|s| !s.shown.get()) { return; }
    if matches!(el, Element::Show(n) if !n.value.get()) && !include_hidden.contains(&id_of(el)) { return; }
    if !casts_in(el, view) { return; }
    let rect = union_rect(el);
    let bar = match el { Element::Container(c) => scrollbar(c), _ => None };
    out.insert(id_of(el), LayoutState { rect, scrollbar: bar, leaf: matches!(el, Element::Leaf(_)), edge: edge_ink(el), view, scroller });
    match el {
        Element::Container(c) => {
            let view = if c.clips() { view.intersect(c.rect.get()) } else { view };
            let scroller = if c.scroll.get().is_some() { id_of(el) } else { scroller };
            let children = c.children.borrow();
            let range = child_range(c, &children, view);
            for child in &children[range] { collect_layout_state(child, view, scroller, out, include_hidden); }
        }
        Element::Show(n) => collect_layout_state(&n.inner, view, scroller, out, include_hidden),
        Element::Reactive(n) => collect_layout_state(&n.inner.borrow(), view, scroller, out, include_hidden),
        _ => {}
    }
}

pub fn update_frame() {
    #[cfg(feature = "profile")]
    let _profile = crate::profile::Span::new(0);
    if take_fonts() { start_over(); }
    // The size in px of the layout changes with the text scale too.
    win::note_viewport();
    crate::watch::settle();
    win::tell_focus();
    crate::popup::follow_tooltip();
    let mut dmg = WIDGET_DAMAGE.with(|damage| damage.replace(damage::Damage::new()));
    if win::take_refresh() {
        let _ = win::rebuild_root();
        mount();
        return;
    }
    if !DIRTY.replace(false) {
        if let Some(root) = win::root() {
            settle_focus(&root, false);
            if !dmg.rects.is_empty() { repaint_damage(&root, root_bg(&root), &dmg); }
        }
        return;
    }
    let Some(root) = win::root() else { return };
    #[cfg(feature = "profile")]
    let _frame = crate::profile::frame_started();
    crate::stats::work::add(crate::stats::work::FRAMES, 1);
    // Full-tree pass cannot trust the scroller registry, so walk the tree and don't cache anchors.
    let walked = FULL.get();
    let anchors = if walked {
        let mut anchors = Vec::new();
        capture_scroll(&root, &mut anchors);
        KeptAnchors { epoch: ANCHOR_EPOCH.get(), raws: Vec::new(), anchors }
    } else {
        kept_anchors(&root)
    };
    let mut relayout = AFRESH.replace(false);
    if relayout {
        forget_measures(&root);
        let (w, h) = win::size();
        dmg.add(Rect { x: 0, y: 0, w, h });
    }
    let mut visibility = Vec::new();
    let mut repaint_after_layout = Vec::new();
    {
        #[cfg(feature = "profile")]
        let _profile = crate::profile::Span::new(1);
        let _timed = crate::stats::work::time(crate::stats::work::T_UPDATE);
        if !FULL.get() { mark_polled(); }
        let full = FULL.replace(false);
        // A pass over the whole tree changes what it finds without telling anyone.
        if full {
            forget_plans();
            forget_inks();
        }
        if full || STIR_AGAIN.replace(false) { stir_kept(); }
        crate::memtag("update", || update_node(&root, &mut dmg, &mut relayout, &mut visibility, &mut repaint_after_layout, full));
    }
    if crate::popup::flush() {
        relayout = true;
        note_structure();
    }
    relayout |= LAZY_PENDING.replace(false);
    if relayout {
        // Only shown/order changes or rebuilt subtrees can put a modal over the focus.
        let structural = STRUCTURE.replace(false) || !visibility.is_empty();
        crate::stats::work::add(crate::stats::work::RELAYOUTS, 1);
        let (w, h) = win::size();
        let bg = root_bg(&root);
        let mut slides = Slides::default();
        layout_noting(&root, w, h, bg, anchors.anchors, &mut dmg, Some(&mut slides));
        let settle = crate::stats::work::time(crate::stats::work::T_SETTLE);
        build_lazy_rows(&root, bg, &mut dmg, &mut visibility, &mut repaint_after_layout, Some(&mut slides));
        drop(settle);
        let collect = crate::stats::work::time(crate::stats::work::T_COLLECT);
        SCROLLS.with(|s| {
            s.borrow_mut().retain(|a| {
                a.node
                    .upgrade()
                    .map(|c| reaches(&root, &c, c.rect.get()))
                    .unwrap_or(false)
            })
        });
        repaint_asked(&root, &mut dmg, &visibility, &repaint_after_layout);
        drop(collect);
        settle_focus(&root, structural);
        // Late/hover damage may refer to pre-slide or post-slide positions, so dirty both.
        let hover = crate::stats::work::time(crate::stats::work::T_HOVER);
        let mut late = damage::Damage::new();
        if let Some((x, y)) = POINTER.with(|p| p.get()) {
            for r in sample_hover(&root, x, y, false) { late.add(r); }
        } else {
            end_hover();
        }
        drop(hover);
        take_late_damage(&mut late);
        for r in late.rects {
            slides.carry(r, &mut dmg);
            dmg.add(r);
        }
        crate::stats::work::add(crate::stats::work::RECTS, (dmg.rects.len() + slides.repairs.len()) as u64);
        let _timed = crate::stats::work::time(crate::stats::work::T_PAINT);
        repaint_damage(&root, bg, &dmg);
        for r in slides.repairs { repaint_region(r); }
        return;
    }
    if !walked { KEPT_ANCHORS.set(Some(anchors)); }
    // A modal that lets go of the keyboard while it fades out changes no layout.
    settle_focus(&root, STRUCTURE.replace(false) || !visibility.is_empty());
    take_late_damage(&mut dmg);
    if !dmg.rects.is_empty() {
        if let Some((x, y)) = POINTER.get() {
            for r in sample_hover(&root, x, y, false) { dmg.add(r); }
        }
    }
    crate::stats::work::add(crate::stats::work::RECTS, dmg.rects.len() as u64);
    let _timed = crate::stats::work::time(crate::stats::work::T_PAINT);
    repaint_damage(&root, root_bg(&root), &dmg);
}

pub(super) fn position_delta(old: Option<crate::element::Abs>, new: Option<crate::element::Abs>, mask: u128) -> Option<(i32, i32)> {
    use crate::style::keys;
    let edges = keys::ABS_LEFT | keys::ABS_RIGHT | keys::ABS_TOP | keys::ABS_BOTTOM;
    if mask & !edges != 0 { return None; }
    let (old, new) = (old?, new?);
    let axis = |a: Option<i32>, b: Option<i32>, c: Option<i32>, d: Option<i32>| {
        if a.is_some() != c.is_some() || b.is_some() != d.is_some() { return None; }
        match (a, b, c, d) {
            (Some(a), None, Some(c), None) => Some(c-a),
            (None, Some(b), None, Some(d)) => Some(b-d),
            (None, None, None, None) => Some(0),
            _ => None,
        }
    };
    Some((axis(old.left, old.right, new.left, new.right)?, axis(old.top, old.bottom, new.top, new.bottom)?))
}

struct UpdatePass<'a> {
    dmg: &'a mut damage::Damage,
    relayout: &'a mut bool,
    visibility: &'a mut Vec<VisibilityChange>,
    repaint_after_layout: &'a mut Vec<Element>,
    full: bool,
}

pub(super) fn update_node(
    el: &Element,
    dmg: &mut damage::Damage,
    relayout: &mut bool,
    visibility: &mut Vec<VisibilityChange>,
    repaint_after_layout: &mut Vec<Element>,
    full: bool,
) -> bool {
    let mut pass = UpdatePass { dmg, relayout, visibility, repaint_after_layout, full };
    update_in(el, &mut pass, true)
}

#[cfg(test)]
pub(crate) fn update_for_test(root: &Element) {
    link_children(root);
    update_node(root, &mut damage::Damage::new(), &mut false, &mut Vec::new(), &mut Vec::new(), true);
}

/// What `update_frame` does with a change, without a window to paint.
#[cfg(test)]
pub(crate) fn frame_for_test(root: &Element, w: i32, h: i32) {
    crate::watch::settle();
    update_for_test(root);
    if crate::popup::flush() { update_for_test(root); }
    FULL.set(false);
    super::layout_tree(root, w, h);
    settle_focus(root, true);
}

/// Returns true if `el`'s parent must relayout; relayout boundaries (`bound`) absorb internal changes via `note_boundary`.
fn update_in(el: &Element, pass: &mut UpdatePass<'_>, bound: bool) -> bool {
    if let Element::Reactive(n) = el {
        if (pass.full || el.link().dirty.get()) && n.guard.replace(false) {
            let mut visit = || update_in(el, pass, bound);
            let went = crate::fault::attempt(&mut visit).or_else(|message| {
                crate::fault::fail(message);
                n.version.set(n.version.get() + 1);
                el.link().dirty.set(true);
                crate::fault::attempt(visit)
            });
            n.guard.set(true);
            return went.unwrap_or_else(|message| std::panic::resume_unwind(Box::new(message)));
        }
    }
    if !el.link().dirty.replace(false) && !pass.full { return false; }
    crate::stats::work::add(crate::stats::work::VISITS, 1);
    inks_changed(el);
    let old_abs = el.abs();
    // A transform moves paint outside the new bounds, so damage where it was too.
    let moved_from = el.box_style().filter(|s| s.transform_pending()).map(|_| cast_rect(el));
    let (property_paint, mut property_layout, layout_mask) = el.update_property_mask();
    if property_layout {
        if let Some((dx, dy)) = position_delta(old_abs, el.abs(), layout_mask) {
            if el.rect().w > 0 && el.rect().h > 0 {
                add_rect(pass.dmg, cast_rect(el).inflate(1));
                anchors_moved();
                // No layout tells the kept scroll plans that this box, or one in it, moved.
                forget_plans();
                layout::shift(el, dx, dy);
                property_layout = false;
            }
        }
    }
    if property_paint {
        if el.hidden() { release_render_caches(el); }
        if let Some(before) = moved_from { add_rect(pass.dmg, before.inflate(1)); }
        add_rect(pass.dmg, cast_rect(el).inflate(1));
        pass.repaint_after_layout.push(el.clone());
        if layout_mask & crate::style::keys::SHOWN != 0 {
            add_rect(pass.dmg, ink_rect(el).inflate(1));
            if !el.hidden() {
                pass.visibility.push(VisibilityChange {
                    el: el.clone(),
                    #[cfg(test)]
                    was_visible: false,
                    is_visible: true,
                });
            }
        }
    }
    if property_layout {
        *pass.relayout = true;
        if let Element::Container(c) = el { c.forget_layout(); }
    }
    let dirty = match el {
        Element::Reactive(n) => {
            if n.version.get() != n.rendered.get() {
                let before = (!n.keeps.get()).then(|| ink_rect(&n.inner.borrow()));
                let previous_id = id_of(&n.inner.borrow());
                crate::stats::work::add(crate::stats::work::RUNS, 1);
                let next = crate::signal::tracked(&n.listener, || (n.run.borrow_mut())());
                let restacked = n.keeps.get()
                    && previous_id == id_of(&next)
                    && matches!(&next, Element::Container(c) if c.layout_key.get().is_none() && c.changes_pending());
                let retained_layout = restacked
                    || previous_id == id_of(&next)
                        && matches!(&next, Element::Container(c) if c.layout_key.get().is_some());
                if previous_id != id_of(&next) {
                    n.inner.borrow().link().release(el);
                    let standing = |el: &Element| el.with_box(|s| (s.z_index.get(), s.abs.get().is_some(), s.flex.get() > 0, s.stretch.get()));
                    if standing(&n.inner.borrow()) != standing(&next) { restack(el); }
                }
                *n.inner.borrow_mut() = next;
                n.rendered.set(n.version.get());
                note_structure();
                // Reused container (`.each`/`.bind`) is already linked; mark it dirty so its new children are visited.
                if !link_subtree(&n.inner.borrow(), el) { n.inner.borrow().link().dirty.set(true); }
                if retained_layout {
                    if restacked { *pass.relayout = true; }
                    let inner = n.inner.borrow();
                    let changed = update_in(&inner, pass, bound);
                    if restacked && !changed && bound {
                        if let Element::Container(c) = &*inner { note_boundary(c); }
                        return false;
                    }
                    return changed || property_layout || restacked;
                }
                let old = before.unwrap_or_else(|| ink_rect(&n.inner.borrow()));
                update_in(&n.inner.borrow(), pass, bound);
                pass.repaint_after_layout.push(el.clone());
                add_rect(pass.dmg, old.inflate(1));
                *pass.relayout = true;
                true
            } else {
                link_subtree(&n.inner.borrow(), el);
                update_in(&n.inner.borrow(), pass, bound)
            }
        }
        Element::Show(n) => {
            let mut dirty = false;
            if n.version.get() != n.rendered.get() {
                n.rendered.set(n.version.get());
                crate::stats::work::add(crate::stats::work::SHOWS, 1);
                let v = crate::signal::tracked(&n.listener, || (n.run.borrow_mut())());
                if v != n.value.get() {
                    pass.visibility.push(VisibilityChange {
                        el: el.clone(),
                        #[cfg(test)]
                        was_visible: n.value.get(),
                        is_visible: v,
                    });
                    if !v { add_rect(pass.dmg, ink_rect(&n.inner).inflate(1)); }
                    EPOCH.set(EPOCH.get() + 1);
                    n.value.set(v);
                    if !v { release_render_caches(&n.inner); }
                    *pass.relayout = true;
                    dirty = true;
                }
            }
            link_subtree(&n.inner, el);
            if n.value.get() {
                dirty |= update_in(&n.inner, pass, bound);
            }
            dirty
        }
        Element::Container(c) => {
            let dirty = property_layout;
            let mut scrolled = false;
            if let (Some(sig), Some(key)) = (c.scroll.get(), c.layout_key.get()) {
                if sig.get_untracked() != key.scroll {
                    scrolled = true;
                    *pass.relayout = true;
                    add_rect(pass.dmg, union_rect(el).inflate(1));
                    pass.repaint_after_layout.push(el.clone());
                }
            }
            // Borrow `children` per-index so recursive updates can safely mutate it without cloning the Vec.
            let (from, to) = c.marked.get();
            let whole = pass.full || to == u32::MAX || !c.children_known();
            let mut index = if whole { 0 } else { from as usize };
            let mut changed = false;
            loop {
                if !whole && index >= c.marked.get().1 as usize { break; }
                let child = {
                    let children = c.children.borrow();
                    let Some(child) = children.get(index) else { break };
                    #[cfg(test)]
                    LOOKS.with(|looks| looks.set(looks.get() + 1));
                    child.link().slot.set(index as u32);
                    if !pass.full && !child.link().dirty.get() && child.link().held_by(el) {
                        index += 1;
                        continue;
                    }
                    child.clone()
                };
                let before = child.rect();
                link_subtree(&child, el);
                let held = layout::boundary(c, bound, &child);
                if update_in(&child, pass, held) {
                    c.child_changed(index);
                    changed = true;
                }
                let after = child.rect();
                if before.x != after.x || before.y != after.y { c.clear_child_index(); }
                index += 1;
            }
            if !el.link().dirty.get() { c.marked.set((0, 0)); }
            if dirty || scrolled {
                c.forget_layout();
            } else if changed {
                c.layout_key.set(None);
                c.natural_w.set(None);
                c.natural_h.set(None);
            }
            let keeps = bound && !dirty && (changed || scrolled);
            if keeps { note_boundary(c); }
            !keeps && (dirty || changed || scrolled)
        }
        Element::Leaf(leaf) => {
            let mut ctx = UpdateCtx {
                damage: pass.dmg,
                relayout: pass.relayout,
                repaint_after_layout: pass.repaint_after_layout,
                el,
            };
            let _timed = crate::stats::work::time(crate::stats::work::T_LEAF_UPDATE);
            leaf.state.update(&leaf.box_, el, &mut ctx)
        }
    };
    dirty || property_layout
}