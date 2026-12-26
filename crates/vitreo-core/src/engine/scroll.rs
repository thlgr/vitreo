use std::cell::Cell;
use std::rc::{Rc, Weak};
use crate::clock::Instant;

use crate::damage;
use crate::element::{self, ContainerNode, Element, Rect};
use crate::idhash::IdSet;
use crate::layout;
use crate::raster;
use crate::win;

use super::focus::{depth_under, shown_under};
use super::layers::stir_kept_link;
use super::paint::{
    any_painted_over, defer_damage, filter_damage, paint_borders, paint_clip, paint_region,
    repaint_region, uncovered_regions,
};
use super::pointer::{is_hovered, sample_hover, HoverEntry};
use super::update::{carried_ranges, settle_lazy_rows, Touch};
use super::{
    add_rect, add_rect_change, cast_rect, casts_in, child_range, ends_at_root, hover_paints,
    id_of, inks_in, intersects, invalidate_link, mix, root_bg, shows_in, stacked, stacked_run,
    under, union_rect, Registry, ANCHOR_EPOCH, BLURRED, BLURRED_LEAVES, HAS_BACKDROPS,
    HAS_FIXED_BACKGROUNDS, HOVER, HOVER_IDS, INKS, INKS_SWEEP_AT, KEPT_ANCHORS, LANDING, LAZY,
    OWED, PLANS, POINTER, SCROLLERS, SCROLLS, SCROLL_DRAG, UNCOPYABLE,
};
#[cfg(test)]
use super::{ALONE_DRAWN, HANDED, INK_WALKS, MADE_PLANS, MOVED, REUSED_ANCHORS};

pub(super) const SCROLLBAR_WIDTH: i32 = 7;
pub(super) const SCROLLBAR_INSET: i32 = 3;
pub(super) const SCROLLBAR_MIN_THUMB: i32 = 24;

pub(super) struct ScrollAnimation {
    pub(super) node: Weak<ContainerNode>,
    pub(super) curve: crate::scroll::Curve,
    pub(super) started: Instant,
    pub(super) last: i32,
}

pub(crate) fn animating() -> bool {
    crate::motion::active() || crate::look::fading() || SCROLLS.with(|s| !s.borrow().is_empty())
}

pub(crate) fn animate(frame_time: Instant, step: std::time::Duration) {
    crate::motion::tick(frame_time, step);
    crate::look::tick(step);
    let mut animations = SCROLLS.with(|s| std::mem::take(&mut *s.borrow_mut()));
    animations.retain_mut(|a| {
        let Some(c) = a.node.upgrade() else { return false };
        if scroll_offset(&c) != a.last { return false; }
        let t = frame_time.saturating_duration_since(a.started).as_secs_f64();
        let (x, y) = POINTER.get().unwrap_or((-1, -1));
        #[cfg(feature = "profile")]
        let profile = (Instant::now(), crate::profile::snapshot(), crate::profile::scroll_snapshot());
        if scroll_to(&c, a.curve.value(t).round() as i32, x, y) {
            #[cfg(feature = "profile")]
            crate::profile::scroll_frame(profile.0, scroll_offset(&c), profile.1, profile.2);
        }
        a.last = scroll_offset(&c);
        !a.curve.done(t)
    });
    SCROLLS.with(|s| {
        let mut pending = s.borrow_mut();
        animations.append(&mut pending);
        *pending = animations;
    });
}

pub(super) fn cancel_scroll(c: &Rc<ContainerNode>) {
    SCROLLS.with(|s| s.borrow_mut().retain(|a| !a.node.ptr_eq(&Rc::downgrade(c))));
}

pub(super) fn carry_scroll(c: &Rc<ContainerNode>, from: i32, to: i32) {
    let node = Rc::downgrade(c);
    SCROLLS.with(|s| {
        s.borrow_mut().retain_mut(|a| {
            if !a.node.ptr_eq(&node) { return true; }
            if a.last != from { return false; }
            a.curve.shift(f64::from(to - from));
            a.last = to;
            true
        })
    });
}

#[derive(Clone, Copy)]
pub(super) struct Scrollbar {
    pub(super) track: Rect,
    pub(super) thumb: Rect,
}

pub(super) fn scroll_offset(c: &ContainerNode) -> i32 {
    let max = c.scroll_max.get();
    match c.scroll.get() {
        Some(sig) => {
            let raw = sig.get();
            if raw < 0 {
                max.saturating_add(raw).max(0)
            } else {
                raw.min(max)
            }
        }
        None => 0,
    }
}

/// Active `scroll_into_view` target held in place while surrounding lazy rows settle.
pub(super) struct Landing {
    scroller: Weak<ContainerNode>,
    target: Element,
    margin: i32,
    // The scroll the landing last asked for. Any other value was set by the app since.
    at: Cell<i32>,
}

pub(crate) fn land(scroller: &Rc<ContainerNode>, target: &Element, margin: i32, at: i32) {
    let landing = Landing { scroller: Rc::downgrade(scroller), target: target.clone(), margin, at: Cell::new(at) };
    LANDING.with(|slot| *slot.borrow_mut() = Some(landing));
    anchors_moved();
}

pub(super) fn end_landing(c: &Rc<ContainerNode>) {
    let ended = LANDING.with(|slot| {
        let mut slot = slot.borrow_mut();
        let ends = slot.as_ref().is_some_and(|landing| landing.scroller.ptr_eq(&Rc::downgrade(c)));
        if ends { *slot = None; }
        ends
    });
    if ended { anchors_moved(); }
}

pub(super) fn end_landings() {
    if LANDING.with(|slot| slot.borrow_mut().take()).is_some() { anchors_moved(); }
}

pub(super) fn landing_in(c: &Rc<ContainerNode>, raw: i32) -> Option<(Element, i32)> {
    let found = LANDING.with(|slot| {
        let slot = slot.borrow();
        let landing = slot.as_ref().filter(|landing| landing.scroller.ptr_eq(&Rc::downgrade(c)))?;
        Some((landing.target.clone(), landing.margin, landing.at.get()))
    });
    let (target, margin, at) = found?;
    if at != raw {
        end_landing(c);
        return None;
    }
    Some((target, margin))
}

pub(super) struct ScrollAnchor {
    pub(super) node: Weak<ContainerNode>,
    pub(super) raw: i32,
    pub(super) follow: bool,
    pub(super) children: Vec<(Element, i32)>,
}

pub(super) fn capture_scroll(el: &Element, out: &mut Vec<ScrollAnchor>) {
    match el {
        Element::Container(c) if c.shown.get() => {
            for child in c.children.borrow().iter() {
                capture_scroll(child, out);
            }
            out.extend(scroll_anchor(c));
        }
        Element::Reactive(n) => capture_scroll(&n.inner.borrow(), out),
        Element::Show(n) if n.value.get() => capture_scroll(&n.inner, out),
        _ => {}
    }
}

pub(super) fn scroll_anchor(c: &Rc<ContainerNode>) -> Option<ScrollAnchor> {
    let scroll = c.scroll.get()?;
    let landing = landing_in(c, scroll.get_untracked());
    // Skip anchoring when the app explicitly moved the scroll signal since last layout.
    let applied = c.scroll_shift.borrow().as_ref().map_or(0, |shift| -shift.y.get());
    if scroll_offset(c) != applied { return None; }
    let r = c.rect.get();
    let top = r.y + c.pad_top();
    let mut visible = Vec::new();
    let landed = landing.is_some();
    // Prioritize an active landing target over generic visible candidates.
    visible.extend(landing);
    anchor_candidates(c, r, top, 0, &mut visible);
    Some(ScrollAnchor {
        node: Rc::downgrade(c),
        raw: scroll.get_untracked(),
        follow: !landed
            && c
                .follow_bottom
                .get()
                .map(|distance| c.scroll_max.get() - scroll_offset(c) <= distance)
                .unwrap_or(false),
        children: visible,
    })
}

/// Collects visible anchor candidates; descends into columns starting above `top` so inner rows anchor when earlier rows resize.
pub(super) fn anchor_candidates(c: &ContainerNode, view: Rect, top: i32, depth: usize, out: &mut Vec<(Element, i32)>) {
    let children = c.children.borrow();
    for child in children[child_range(c, &children, view)].iter() {
        let cr = child.rect();
        if child.hidden() || child.abs().is_some() || cr.h <= 0 || cr.y + cr.h <= top || cr.y >= view.y + view.h {
            continue;
        }
        if cr.y < top && depth < 6 {
            if let Some(inner) = flow_column(child) {
                anchor_candidates(&inner, view, top, depth + 1, out);
            }
        }
        out.push((child.clone(), cr.y - view.y));
    }
}

pub(super) fn flow_column(el: &Element) -> Option<Rc<ContainerNode>> {
    el.with_container(|c| (c.vertical && c.scroll.get().is_none()).then(|| c.clone())).flatten()
}

pub(super) fn still_under(c: &Rc<ContainerNode>, el: &Element) -> bool {
    if el.hidden() { return false; }
    if c.children.borrow().iter().any(|next| id_of(next) == id_of(el)) { return true; }
    shown_under(el.link(), &Element::Container(c.clone()))
}

pub(super) fn capture_known_scrolls(root: &Element) -> Vec<ScrollAnchor> {
    let mut found: Vec<(usize, ScrollAnchor)> = Vec::new();
    for c in SCROLLERS.with(Registry::live) {
        if !c.shown.get() { continue; }
        let depth = if std::ptr::eq(&c.box_.link, root.link()) { Some(0) } else { depth_under(&c.box_.link, root) };
        let Some(depth) = depth else { continue };
        if let Some(anchor) = scroll_anchor(&c) { found.push((depth, anchor)); }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found.into_iter().map(|(_, anchor)| anchor).collect()
}

/// Cached scroll anchors from a no-relayout pass, valid while `ANCHOR_EPOCH` and scroller signals match.
pub(super) struct KeptAnchors {
    pub(super) epoch: u64,
    pub(super) raws: Vec<(Weak<ContainerNode>, i32)>,
    pub(super) anchors: Vec<ScrollAnchor>,
}

pub(crate) fn anchors_moved() {
    ANCHOR_EPOCH.set(ANCHOR_EPOCH.get().wrapping_add(1));
}

pub(super) fn kept_anchors(root: &Element) -> KeptAnchors {
    let epoch = ANCHOR_EPOCH.get();
    if let Some(kept) = KEPT_ANCHORS.take() {
        if kept.epoch == epoch
            && SCROLLERS.with(|r| r.matches(&kept.raws, |c, &raw| c.scroll.get().map_or(0, |s| s.get_untracked()) == raw))
        {
            #[cfg(test)]
            REUSED_ANCHORS.with(|n| n.set(n.get() + 1));
            return kept;
        }
    }
    let raws: Vec<(Weak<ContainerNode>, i32)> = SCROLLERS
        .with(Registry::live)
        .iter()
        .map(|c| (Rc::downgrade(c), c.scroll.get().map_or(0, |s| s.get_untracked())))
        .collect();
    KeptAnchors { epoch, raws, anchors: capture_known_scrolls(root) }
}

pub(super) fn restore_scroll(root: &Element, anchors: Vec<ScrollAnchor>, dmg: &mut damage::Damage) {
    for anchor in anchors {
        let Some(c) = anchor.node.upgrade() else {
            continue;
        };
        let Some(scroll) = c.scroll.get() else {
            continue;
        };
        if scroll.get_untracked() != anchor.raw {
            continue;
        }
        let current = scroll_offset(&c);
        let target = if anchor.follow {
            c.scroll_max.get()
        } else if let Some((child, old_y)) = anchor.children.into_iter().find(|(child, _)| still_under(&c, child)) {
            current
                .saturating_add(child.rect().y - c.rect.get().y - old_y)
                .clamp(0, c.scroll_max.get())
        } else {
            continue;
        };
        if target == current || !reaches(root, &c, c.rect.get()) {
            continue;
        }
        let bar = scrollbar(&c);
        scroll.set(target);
        layout::set_scroll(&c, target);
        if let Some(key) = c.layout_key.get() {
            c.layout_key.set(Some(element::LayoutKey { scroll: target, ..key }));
        }
        // Cancel glide on follow-bottom jump; shift active glide when anchoring compensates for height changes above.
        if anchor.follow { cancel_scroll(&c); } else { carry_scroll(&c, current, target); }
        LANDING.with(|slot| {
            if let Some(landing) = slot.borrow().as_ref().filter(|landing| landing.scroller.ptr_eq(&anchor.node)) {
                landing.at.set(target);
            }
        });
        // Content movement is tracked by `engine::scrolled`; only the scrollbar thumb needs damage here.
        add_scrollbar_change(dmg, bar, scrollbar(&c));
    }
}

pub(super) fn scrollbar(c: &ContainerNode) -> Option<Scrollbar> {
    let max = c.scroll_max.get();
    if c.scroll.get().is_none() || max <= 0 || !c.scrollbar_shown.get() {
        return None;
    }
    let r = c.rect.get();
    let track = Rect {
        x: r.x + r.w - SCROLLBAR_INSET - SCROLLBAR_WIDTH,
        y: r.y + SCROLLBAR_INSET,
        w: SCROLLBAR_WIDTH,
        h: r.h - 2 * SCROLLBAR_INSET,
    };
    if track.w <= 0 || track.h <= 0 {
        return None;
    }
    let view = r.h.max(1) as i64;
    let content = view + max as i64;
    let thumb_h = ((track.h as i64 * view / content).max(SCROLLBAR_MIN_THUMB as i64))
        .min(track.h as i64) as i32;
    let travel = track.h - thumb_h;
    let y = track.y
        + if travel == 0 {
            0
        } else {
            (travel as i64 * scroll_offset(c) as i64 / max as i64) as i32
        };
    Some(Scrollbar {
        track,
        thumb: Rect { x: track.x, y, w: track.w, h: thumb_h },
    })
}

pub(super) fn add_scrollbar_change(dmg: &mut damage::Damage, old: Option<Scrollbar>, new: Option<Scrollbar>) {
    match (old, new) {
        (Some(a), Some(b)) => {
            add_rect_change(dmg, a.track, b.track, 0);
            add_rect_change(dmg, a.thumb, b.thumb, a.thumb.w);
        }
        (Some(a), None) => {
            add_rect(dmg, a.track);
            add_rect(dmg, a.thumb);
        }
        (None, Some(b)) => {
            add_rect(dmg, b.track);
            add_rect(dmg, b.thumb);
        }
        (None, None) => {}
    }
}

pub(super) fn paint_scrollbar(c: &ContainerNode, bg: u32) {
    let Some(bar) = scrollbar(c) else { return };
    let dark = crate::look::is_dark(bg);
    let active = SCROLL_DRAG.with(|d| {
        d.borrow()
            .as_ref()
            .map(|(node, _)| std::ptr::eq(Rc::as_ptr(node), c))
            .unwrap_or(false)
    });
    let thumb_color = if dark {
        mix(0xFFFFFF, bg, if active { 0.45 } else { 0.36 })
    } else {
        mix(0x000000, bg, if active { 0.25 } else { 0.15 })
    };
    raster::fill_rounded(bar.thumb, thumb_color, SCROLLBAR_WIDTH / 2);
}

pub(super) fn scroll_to(c: &Rc<ContainerNode>, value: i32, x: i32, y: i32) -> bool {
    if LAZY.with(Registry::is_empty) { return scroll_now(c, value, x, y); }
    let Some(sig) = c.scroll.get() else { return false };
    let (old, new) = (scroll_offset(c), value.clamp(0, c.scroll_max.get()));
    if new == old { return false; }
    end_landing(c);
    if (new - old).abs() >= c.rect.get().h {
        // Full-viewport jumps land on unbuilt lazy rows and reuse no pixels; defer to the next pass.
        sig.set(new);
        if let Some(f) = c.on_scroll.borrow().as_ref() { f(new); }
        invalidate_link(&c.box_.link);
        return true;
    }
    let moved = scroll_now(c, value, x, y);
    if moved {
        if let Some(root) = win::root() { settle_lazy_rows(&root, true); }
    }
    moved
}

/// Moves the scroll and repairs the picture in place, without a pass.
pub(super) fn scroll_now(c: &Rc<ContainerNode>, value: i32, x: i32, y: i32) -> bool {
    stir_kept_link(&c.box_.link);
    let Some(sig) = c.scroll.get() else { return false };
    let max = c.scroll_max.get();
    let old = scroll_offset(c);
    let new = value.clamp(0, max);
    if new == old {
        return false;
    }
    let Some(root) = win::root() else { return false };
    let _timed = crate::stats::work::time(crate::stats::work::T_SCROLL);
    let (w, h) = win::size();
    let r = c.rect.get().intersect(Rect { x: 0, y: 0, w, h });
    let dy = old - new;
    #[cfg(feature = "profile")]
    let routing = Instant::now();
    let (layer, plane) = if win::pixels_move() { planned(&root, c, r) } else { (None, None) };
    let legacy = layer == Some(true);
    let plan = if legacy { None } else { plane.and_then(|plane| plan_from(plane, r, dy)) };
    let surface = legacy || plan.is_some();
    #[cfg(feature = "profile")]
    crate::profile::scroll_count(9, routing.elapsed().as_nanos() as u64);
    let mut reuse = dy.abs() < r.h && surface;
    #[cfg(feature = "profile")]
    {
        crate::profile::scroll_count(2, u64::from(!surface));
        crate::profile::scroll_count(4, u64::from(dy.abs() >= r.h));
    }
    let old_hover = HOVER.with(|h| h.borrow().clone());
    let old_ids = HOVER_IDS.with(|h| h.borrow().clone());
    let old_bar = scrollbar(c);
    let corners_before: Vec<bool> = match &plan {
        Some(ScrollPlan::Flat { corners, .. }) => corners.iter().map(|&cr| children_paint_in(c, cr)).collect(),
        _ => Vec::new(),
    };
    if let Some(key) = c.layout_key.get() {
        c.layout_key.set(Some(element::LayoutKey { scroll: new, ..key }));
    }
    sig.set(new);
    if let Some(f) = c.on_scroll.borrow().as_ref() {
        f(new);
    }
    forget_plans_but(c);
    layout::set_scroll(c, new);
    sample_hover(&root, x, y, false);
    if reuse && HAS_BACKDROPS.get() {
        let drawn_again: &[Rect] = match &plan { Some(ScrollPlan::Flat { fixed, .. }) => fixed, _ => &[] };
        let safe = scroll_backdrop_safe(&root, r, c, drawn_again);
        #[cfg(feature = "profile")]
        crate::profile::scroll_count(3, u64::from(!safe));
        reuse &= safe;
    }
    #[cfg(feature = "profile")]
    crate::profile::scroll_count(if reuse { 0 } else { 1 }, 1);
    let step = if reuse { crate::stats::work::SCROLLS_MOVED } else { crate::stats::work::SCROLLS_REDRAWN };
    crate::stats::work::add(step, 1);
    if reuse {
        if let Some(plan) = plan {
            match plan {
                ScrollPlan::Flat { copy, inner, corners, ancestors, fixed } => {
                    let band = moved_band(c, r, copy, dy, &[], true);
                    scroll_repair_flat(ScrollRepair {
                        root: &root,
                        c,
                        r,
                        band,
                        copy,
                        inner,
                        corners: &corners,
                        ancestors: &ancestors,
                        fixed: &fixed,
                        corners_before: &corners_before,
                        old_bar,
                        dy,
                        old_hover: &old_hover,
                        old_ids: &old_ids,
                    });
                }
                ScrollPlan::Gradient { copy, fixed } => {
                    scroll_repair(&root, c, r, copy, &fixed, dy, &old_hover, &old_ids);
                }
            }
            return true;
        }
        let content = r;
        move_pixels(content, dy);
        let mut dmg = damage::Damage::new();
        dmg.add(Rect { y: if dy > 0 { r.y } else { r.y + r.h + dy }, h: dy.abs(), ..content });
        for_each_hover_change(&old_hover, &old_ids, |entry, left| {
            let rect = if left { Rect { y: entry.rect.y + dy, ..entry.rect } } else { entry.rect }.intersect(content);
            if rect.w > 0 && rect.h > 0 { dmg.add(rect); }
        });
        let bar = scrollbar(c);
        if let Some(bar) = bar {
            repair_scrollbar_ends(&mut dmg, bar, content);
        }
        for rect in dmg.rects { repaint_scroll(c, rect); }
        if let Some(bar) = bar {
            paint_scrollbar_middle(c, bar, content, false);
        }
    } else {
        scroll_drew(r);
        repaint_region(r);
        return true;
    }
    win::blit(r);
    true
}

pub(super) fn for_each_hover_change(
    old_hover: &[HoverEntry],
    old_ids: &IdSet<usize>,
    mut f: impl FnMut(&HoverEntry, bool),
) {
    HOVER_IDS.with(|ids| {
        let ids = ids.borrow();
        for entry in old_hover {
            if !ids.contains(&entry.id) && hover_paints(&entry.el) { f(entry, true); }
        }
    });
    HOVER.with(|entries| {
        for entry in entries.borrow().iter() {
            if !old_ids.contains(&entry.id) && hover_paints(&entry.el) { f(entry, false); }
        }
    });
}

pub(super) fn repair_scrollbar_ends(dmg: &mut damage::Damage, bar: Scrollbar, bounds: Rect) {
    let ends = (SCROLLBAR_INSET + SCROLLBAR_WIDTH).min(bounds.h);
    let bar_x = Rect { x: bar.track.x, w: bar.track.w, ..bounds }.intersect(bounds);
    if bar_x.w > 0 {
        dmg.add(Rect { y: bounds.y, h: ends, ..bar_x });
        dmg.add(Rect { y: bounds.y + bounds.h - ends, h: ends, ..bar_x });
    }
}

pub(super) fn paint_scrollbar_middle(c: &ContainerNode, bar: Scrollbar, bounds: Rect, log_alone: bool) {
    let ends = (SCROLLBAR_INSET + SCROLLBAR_WIDTH).min(bounds.h);
    let middle = Rect {
        x: bar.track.x,
        y: bounds.y + ends,
        w: bar.track.w,
        h: (bounds.h - 2 * ends).max(0),
    }.intersect(bounds);
    if middle.w <= 0 || middle.h <= 0 { return; }
    #[cfg(test)]
    if log_alone { ALONE_DRAWN.with(|drawn| drawn.borrow_mut().push(middle)); }
    #[cfg(not(test))]
    let _ = log_alone;
    win::push_clip(middle);
    scroll_drew(middle);
    paint_scrollbar(c, c.bg.get().unwrap_or(c.parent_bg.get()));
    win::pop_clip();
}

pub(super) fn scroll_drew(r: Rect) {
    crate::stats::work::add(crate::stats::work::SCROLL_PX, r.w.max(0) as u64 * r.h.max(0) as u64);
}

pub(super) fn repaint_scroll(c: &Rc<ContainerNode>, r: Rect) {
    #[cfg(test)]
    ALONE_DRAWN.with(|drawn| drawn.borrow_mut().push(r));
    stir_kept_link(&c.box_.link);
    #[cfg(feature = "profile")]
    crate::profile::scroll_count(8, (r.w.max(0) as u64) * (r.h.max(0) as u64));
    scroll_drew(r);
    win::push_clip(r);
    raster::fill(r, c.bg.get().unwrap_or(c.parent_bg.get()));
    paint_clip(&Element::Container(c.clone()), c.parent_bg.get(), c.paint_fg.get(), true, Some(r));
    win::pop_clip();
}

pub(super) struct ScrollRepair<'a> {
    pub(super) root: &'a Element,
    pub(super) c: &'a Rc<ContainerNode>,
    pub(super) r: Rect,
    pub(super) band: Rect,
    pub(super) copy: Rect,
    pub(super) inner: Rect,
    pub(super) corners: &'a [Rect],
    pub(super) ancestors: &'a [Rc<ContainerNode>],
    pub(super) fixed: &'a [Rect],
    pub(super) corners_before: &'a [bool],
    pub(super) old_bar: Option<Scrollbar>,
    pub(super) dy: i32,
    pub(super) old_hover: &'a [HoverEntry],
    pub(super) old_ids: &'a IdSet<usize>,
}

pub(super) fn scroll_repair_flat(rep: ScrollRepair<'_>) {
    let ScrollRepair {
        root,
        c,
        r,
        band,
        copy,
        inner,
        corners,
        ancestors,
        fixed,
        corners_before,
        old_bar,
        dy,
        old_hover,
        old_ids,
    } = rep;
    let copy = copy.intersect(band);
    let inner = inner.intersect(band);
    move_pixels(copy, dy);
    let copied = Rect { y: copy.y + dy.max(0), h: copy.h - dy.abs(), ..copy };
    let mut dmg = damage::Damage::new();
    dmg.add(Rect { y: if dy > 0 { copy.y } else { copy.y + copy.h + dy }, h: dy.abs(), ..copy });

    // Non-corner strips inside ancestor borders (e.g. the flat band next to a rounded corner).
    let mut edge_strips = Vec::new();
    raster::subtract_rect(inner, copy, &mut edge_strips);
    for &corner in corners {
        let mut next = Vec::new();
        for strip in edge_strips { raster::subtract_rect(strip, corner, &mut next); }
        edge_strips = next;
    }
    for strip in edge_strips { dmg.add(strip); }

    let mut corner_hover = vec![false; corners.len()];
    for_each_hover_change(old_hover, old_ids, |entry, left| {
        if left {
            let shifted = Rect { y: entry.rect.y + dy, ..entry.rect };
            let rect = shifted.intersect(copied);
            if rect.w > 0 && rect.h > 0 { dmg.add(rect); }
            for (dirty, &corner) in corner_hover.iter_mut().zip(corners) {
                if intersects(entry.rect, corner) || intersects(shifted, corner) { *dirty = true; }
            }
        } else {
            for (dirty, &corner) in corner_hover.iter_mut().zip(corners) {
                if intersects(entry.rect, corner) { *dirty = true; }
            }
            for p in uncovered_regions(entry.rect.intersect(inner), corners.iter().copied()) {
                if p.w > 0 && p.h > 0 { dmg.add(p); }
            }
        }
    });

    let new_bar = scrollbar(c);
    if let Some(bar) = new_bar {
        repair_scrollbar_ends(&mut dmg, bar, copy);
    }
    // Exclude ancestor corners that merged damage rects may overlap; dirty corners repaint whole below.
    for rect in dmg.rects {
        for piece in uncovered_regions(rect, corners.iter().copied()) {
            if piece.w > 0 && piece.h > 0 { repaint_scroll(c, piece); }
        }
    }
    if let Some(bar) = new_bar {
        paint_scrollbar_middle(c, bar, copy, true);
    }
    let bg = root_bg(root);
    let has_backdrops = HAS_BACKDROPS.get();
    let thumb_hits = |bar: Option<Scrollbar>, corner: Rect| bar.is_some_and(|b| intersects(b.thumb, corner));
    let mut drawn = Vec::new();
    for (i, &corner) in corners.iter().enumerate() {
        let dirty = corners_before.get(i).copied().unwrap_or(true)
            || corner_hover[i]
            || children_paint_in(c, corner)
            || thumb_hits(old_bar, corner)
            || thumb_hits(new_bar, corner);
        if dirty {
            scroll_drew(corner);
            if has_backdrops {
                repaint_scroll_corner(c, ancestors, corner);
            } else {
                paint_region(root, bg, corner);
            }
            drawn.push(corner);
        }
    }
    // Outside a narrow band, repaint hover and scrollbar changes from the root.
    let mut beside = damage::Damage::new();
    if band != r {
        let mut pieces = Vec::new();
        for_each_hover_change(old_hover, old_ids, |entry, _| {
            raster::subtract_rect(entry.rect.intersect(r), band, &mut pieces);
        });
        for piece in pieces {
            if piece.w > 0 && piece.h > 0 { beside.add(piece); }
        }
        add_scrollbar_change(&mut beside, old_bar, new_bar);
    }
    // Batch one hand-over for all drawn regions and repaint fixed overlays intersected by the move or corners.
    let mut shown = damage::Damage::new();
    shown.add(band);
    for &corner in &drawn { shown.add(corner); }
    let kept: Vec<Rect> = fixed.iter().copied()
        .filter(|&kept| intersects(kept, band) || drawn.iter().any(|&corner| intersects(kept, corner)))
        .collect();
    let again = fixed_damage(&kept, copy, dy);
    for &rect in again.rects.iter().chain(&beside.rects) {
        scroll_drew(rect);
        let rect = filter_damage(root, rect);
        paint_region(root, bg, rect);
        shown.add(rect);
    }
    hand_over(&shown.rects);
}

pub(super) fn repaint_scroll_corner(c: &Rc<ContainerNode>, ancestors: &[Rc<ContainerNode>], corner: Rect) {
    #[cfg(feature = "profile")]
    crate::profile::scroll_count(8, (corner.w.max(0) as u64) * (corner.h.max(0) as u64));
    fn wrap(ancestors: &[Rc<ContainerNode>], c: &Rc<ContainerNode>, corner: Rect) {
        if let Some((first, rest)) = ancestors.split_first() {
            let radius = first.radius.get().max(0);
            if first.overflow_hidden.get() && radius > 0 {
                raster::rounded_clip(first.rect.get(), radius, || wrap(rest, c, corner));
            } else {
                wrap(rest, c, corner);
            }
            paint_borders(
                &Element::Container(first.clone()),
                is_hovered(&Element::Container(first.clone())),
            );
        } else {
            raster::fill(corner, c.bg.get().unwrap_or(c.parent_bg.get()));
            paint_clip(&Element::Container(c.clone()), c.parent_bg.get(), c.paint_fg.get(), true, Some(corner));
        }
    }
    #[cfg(test)]
    ALONE_DRAWN.with(|drawn| drawn.borrow_mut().push(corner));
    win::push_clip(corner);
    wrap(ancestors, c, corner);
    win::pop_clip();
}

pub(super) fn scroll_repair(root: &Element, c: &Rc<ContainerNode>, r: Rect, copy: Rect, fixed: &[Rect], dy: i32,
    old_hover: &[HoverEntry], old_ids: &IdSet<usize>) {
    let bg = root_bg(root);
    move_pixels(copy, dy);
    let copied = Rect { y: copy.y + dy.max(0), h: copy.h - dy.abs(), ..copy };
    let mut damage = Vec::new();
    raster::subtract_rect(r, copied, &mut damage);
    damage.extend(fixed_damage(fixed, copy, dy).rects);
    for_each_hover_change(old_hover, old_ids, |entry, left| {
        let rect = if left {
            Rect { y: entry.rect.y + dy, ..entry.rect }.intersect(copied)
        } else {
            entry.rect.intersect(r)
        };
        if rect.w > 0 && rect.h > 0 { damage.push(rect); }
    });
    if let Some(bar) = scrollbar(c) {
        damage.push(Rect { x: bar.track.x, w: bar.track.w, ..r });
    }
    for rect in damage {
        scroll_drew(rect);
        paint_region(root, bg, rect);
    }
    win::blit(r);
}

pub(super) fn scroll_layer(el: &Element, target: &Rc<ContainerNode>, r: Rect) -> Option<bool> {
    scroll_layer_walk(el, target, r, true)
}

pub(super) fn reaches(root: &Element, c: &Rc<ContainerNode>, r: Rect) -> bool {
    let mut node = Element::Container(c.clone());
    loop {
        if node.hidden() || !inks_in(&node, r) {
            return false;
        }
        if node.same(root) {
            return true;
        }
        let Some(holder) = node.link().parent() else { return false };
        node = holder;
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum ScrollBackground {
    Flat,
    Gradient(Rect, crate::RadialGradient),
    Unknown,
}

#[derive(Clone)]
pub(super) struct ScrollPlane {
    pub(super) background: ScrollBackground,
    pub(super) covered: bool,
    pub(super) copy: Rect,
    pub(super) inner: Rect,
    pub(super) corners: Vec<Rect>,
    pub(super) ancestors: Vec<Rc<ContainerNode>>,
    /// Rects that stay stationary during scrolling (overlays and exposed underlays).
    pub(super) fixed: Vec<Rect>,
}

pub(super) enum ScrollPlan {
    Flat { copy: Rect, inner: Rect, corners: Vec<Rect>, ancestors: Vec<Rc<ContainerNode>>, fixed: Vec<Rect> },
    Gradient { copy: Rect, fixed: Vec<Rect> },
}

pub(super) const FIXED_LIMIT: usize = 8;

/// How far what `c` holds fades in from its edges now: top, right, bottom, left.
pub(super) fn fades(c: &ContainerNode) -> [i32; 4] {
    let fade = c.edge_fade.borrow();
    let Some(fade) = fade.as_ref() else { return [0; 4] };
    let (mut top, mut bottom) = (fade.top, fade.bottom);
    if fade.scrolled {
        let at = scroll_offset(c);
        let part = |px: i32, past: i32| if fade.whole && past > 0 { px } else { px.min(past) };
        (top, bottom) = (part(top, at), part(bottom, c.scroll_max.get() - at));
    }
    let r = c.rect.get();
    [top.clamp(0, r.h.max(0)), fade.right.clamp(0, r.w.max(0)), bottom.clamp(0, r.h.max(0)), fade.left.clamp(0, r.w.max(0))]
}

pub(super) fn fades_of(el: &Element) -> [i32; 4] {
    match el { Element::Container(c) => fades(c), _ => [0; 4] }
}

/// Edge-fade strips whose alpha depends on scroll position and cannot be pixel-copied.
pub(super) fn fade_strips(c: &ContainerNode) -> Vec<Rect> {
    let fade = c.edge_fade.borrow();
    let Some(fade) = fade.as_ref() else { return Vec::new() };
    let r = c.rect.get();
    [
        Rect { h: fade.top, ..r },
        Rect { y: r.y + r.h - fade.bottom, h: fade.bottom, ..r },
        Rect { w: fade.left, ..r },
        Rect { x: r.x + r.w - fade.right, w: fade.right, ..r },
    ].into_iter().filter(|strip| strip.w > 0 && strip.h > 0).map(|strip| strip.intersect(r)).collect()
}

pub(super) fn unfaded(c: &ContainerNode) -> Rect {
    let [top, right, bottom, left] = fades(c);
    let r = c.rect.get();
    Rect { x: r.x + left, y: r.y + top, w: (r.w - left - right).max(0), h: (r.h - top - bottom).max(0) }
}

pub(super) fn paints_itself(c: &ContainerNode) -> bool {
    !c.hover.borrow().is_empty()
        || (c.bg_alpha.get() > 0.0 && (c.bg.get().is_some() || c.background_image.get().is_some()))
        || c.background_linear.borrow().is_some()
        || c.backdrop_blur.get() > 0 || !c.shadows.borrow().is_empty() || c.has_ring()
        || c.has_side_borders()
}

pub(super) fn grow_box(found: &mut Option<Rect>, r: Rect) {
    *found = Some(found.map_or(r, |all| all.union(r)));
}

pub(super) fn painted_box(el: &Element, clip: Rect, found: &mut Option<Rect>) {
    if el.hidden() { return; }
    if !casts_in(el, clip) { return; }
    match el {
        Element::Show(n) => return painted_box(&n.inner, clip, found),
        Element::Reactive(n) => return painted_box(&n.inner.borrow(), clip, found),
        _ => {}
    }
    let mut grow = |r: Rect| {
        let r = r.intersect(clip);
        if r.w > 0 && r.h > 0 { grow_box(found, r); }
    };
    let Element::Container(c) = el else { return grow(union_rect(el)) };
    let whole = !c.transform.get().is_identity();
    let paints = whole || c.scroll.get().is_some() || paints_itself(c);
    if paints { grow(if whole { cast_rect(el) } else { union_rect(el) }); }
    let clips = c.clips();
    if whole || (paints && clips) { return; }
    let clip = if clips { clip.intersect(c.rect.get()) } else { clip };
    if clip.w <= 0 || clip.h <= 0 { return; }
    let children = c.children.borrow();
    for child in &children[child_range(c, &children, clip)] { painted_box(child, clip, found); }
}

pub(super) fn fixed_damage(fixed: &[Rect], copy: Rect, dy: i32) -> damage::Damage {
    let mut dmg = damage::Damage::new();
    for &kept in fixed {
        dmg.add(kept);
        let taken = kept.intersect(copy);
        let taken = Rect { y: taken.y + dy, ..taken }.intersect(copy);
        if taken.w > 0 && taken.h > 0 { dmg.add(taken); }
    }
    dmg
}

/// True when all of `el`'s painted pixels (including descendants) are guaranteed to lie inside `cast_rect(el)`.
pub(super) fn paints_within(el: &Element) -> bool {
    match el {
        Element::Show(n) => paints_within(&n.inner),
        Element::Reactive(n) => paints_within(&n.inner.borrow()),
        Element::Leaf(_) => true,
        Element::Container(c) => {
            c.clips() || !c.transform.get().is_identity() || c.children.borrow().is_empty()
        }
    }
}

/// Horizontal/vertical bounds of what `c` paints in `r`. When `step` is false (layout slide), returns `None` if a child's cached ink span was invalidated.
pub(super) fn content_span(c: &ContainerNode, r: Rect, dy: i32, old: &[Rect], step: bool) -> Option<Rect> {
    let mut span = None;
    let children = c.children.borrow();
    for range in carried_ranges(c, &children, r, -dy) {
        for child in &children[range] {
            if child.hidden() { continue; }
            let now = cast_rect(child);
            if !intersects(now, r) && !intersects(Rect { y: now.y - dy, ..now }, r) { continue; }
            if paints_within(child) {
                grow_box(&mut span, now);
                continue;
            }
            let ink = if step { ink_span(child, true) } else { child.with_container(kept_at).flatten()? };
            let (x0, x1) = ink.unwrap_or((now.x, now.x + now.w));
            grow_box(&mut span, Rect { x: x0, w: x1 - x0, ..now });
        }
    }
    for &was in old {
        if intersects(was, r) { grow_box(&mut span, was); }
    }
    span
}

pub(super) fn moved_band(c: &ContainerNode, r: Rect, copy: Rect, dy: i32, old: &[Rect], step: bool) -> Rect {
    let Some(span) = content_span(c, r, dy, old, step) else { return r };
    let band = Rect { x: span.x - 1, w: span.w + 2, ..r }.intersect(r);
    let moved = band.intersect(copy);
    if moved.w <= 0 || moved.h <= 0 || moved.w as i64 * 8 >= copy.w as i64 * 7 { return r; }
    let bar = scrollbar(c).map(|bar| bar.track.inflate(1));
    if bar.is_some_and(|bar| bar.x < band.x + band.w && band.x < bar.x + bar.w) { return r; }
    band
}

/// Narrow moved band for a layout slide; falls back to `r` if a touched child lacks bounded paint (its pre-layout ink span is gone).
pub(super) fn slid_band(c: &Rc<ContainerNode>, r: Rect, copy: Rect, dy: i32, touches: &[Touch]) -> Rect {
    let mut old = Vec::new();
    for touch in touches {
        let Touch::Placed { el, old: was, .. } = touch else { continue };
        if !held_by(el, c) { continue; }
        if !paints_within(el) { return r; }
        old.push(*was);
    }
    moved_band(c, r, copy, dy, &old, false)
}

/// Cached horizontal paint span of a container relative to its own `x` so shifts preserve it.
pub(super) struct KeptInk {
    node: Weak<ContainerNode>,
    span: Option<(i32, i32)>,
}

/// True for unclipped non-empty containers whose horizontal ink span is cached for `inks_climb`.
pub(super) fn spreads(c: &ContainerNode) -> bool {
    !c.clips() && !c.children.borrow().is_empty()
}

pub(super) fn ink_span(el: &Element, kept: bool) -> Option<(i32, i32)> {
    if el.hidden() { return None; }
    match el {
        Element::Show(n) => ink_span(&n.inner, kept),
        Element::Reactive(n) => ink_span(&n.inner.borrow(), kept),
        Element::Container(c) if spreads(c) => if kept { kept_ink(c) } else { walk_ink(c, false) },
        _ => own_ink(el),
    }
}

/// Own horizontal paint span; transformed boxes inflate by 1px for float rounding under shifts.
pub(super) fn own_ink(el: &Element) -> Option<(i32, i32)> {
    let turned = el.box_style().is_some_and(|s| !s.transform.get().is_identity());
    let r = if turned { cast_rect(el) } else { union_rect(el) };
    if r.w <= 0 || r.h <= 0 { return None; }
    let r = if turned { r.inflate(1) } else { r };
    Some((r.x, r.x + r.w))
}

pub(super) fn walk_ink(c: &Rc<ContainerNode>, kept: bool) -> Option<(i32, i32)> {
    let mut span = own_ink(&Element::Container(c.clone()));
    for child in c.children.borrow().iter() {
        let Some((x0, x1)) = ink_span(child, kept) else { continue };
        span = Some(span.map_or((x0, x1), |(a, b)| (a.min(x0), b.max(x1))));
    }
    span
}

pub(super) fn kept_at(c: &Rc<ContainerNode>) -> Option<Option<(i32, i32)>> {
    let (id, left) = (Rc::as_ptr(c) as usize, c.rect.get().x);
    INKS.with(|inks| inks.borrow().get(&id).map(|kept| kept.span.map(|(x0, x1)| (x0 + left, x1 + left))))
}

pub(super) fn kept_ink(c: &Rc<ContainerNode>) -> Option<(i32, i32)> {
    if let Some(span) = kept_at(c) { return span; }
    #[cfg(test)]
    INK_WALKS.with(|walks| walks.borrow_mut().push(Rc::as_ptr(c) as usize));
    let span = walk_ink(c, true);
    let left = c.rect.get().x;
    INKS.with(|inks| {
        let mut inks = inks.borrow_mut();
        if inks.len() >= INKS_SWEEP_AT.get().max(64) {
            inks.retain(|_, kept| kept.node.strong_count() > 0);
            INKS_SWEEP_AT.set((inks.len() * 2).max(64));
        }
        inks.insert(Rc::as_ptr(c) as usize, KeptInk { node: Rc::downgrade(c), span: span.map(|(x0, x1)| (x0 - left, x1 - left)) });
    });
    span
}

pub(super) fn inks_changed(el: &Element) {
    if INKS.with(|inks| inks.borrow().is_empty()) { return; }
    if let Some(id) = el.with_container(|c| Rc::as_ptr(c) as usize) {
        INKS.with(|inks| { inks.borrow_mut().remove(&id); });
    }
    inks_climb(el.link());
}

/// Invalidates ancestor ink spans up to the first clipper or uncached ancestor (sound because `kept_ink` caches every spreading descendant).
pub(super) fn inks_climb(link: &element::Link) {
    if INKS.with(|inks| inks.borrow().is_empty()) { return; }
    let mut top: Option<Element> = None;
    let mut parent = link.parent();
    while let Some(node) = parent {
        if let Element::Container(holder) = &node {
            if holder.clips() { return; }
            let id = Rc::as_ptr(holder) as usize;
            if INKS.with(|inks| inks.borrow_mut().remove(&id)).is_none() { return; }
        }
        parent = node.link().parent();
        top = Some(node);
    }
    if !ends_at_root(top.as_ref(), link, true) { forget_inks(); }
}

pub(super) fn forget_inks() {
    INKS.with(|inks| inks.borrow_mut().clear());
}

pub(super) fn held_by(el: &Element, c: &Rc<ContainerNode>) -> bool {
    let mut parent = el.link().parent();
    while let Some(node) = parent {
        if let Element::Container(holder) = &node { return Rc::ptr_eq(holder, c); }
        parent = node.link().parent();
    }
    false
}

pub(super) fn move_pixels(r: Rect, dy: i32) {
    crate::stats::work::add(crate::stats::work::SCROLL_COPY_PX, r.w.max(0) as u64 * r.h.max(0) as u64);
    #[cfg(test)]
    MOVED.with(|moved| moved.borrow_mut().push((r, dy)));
    if let Some(owed) = OWED.get().filter(|owed| intersects(*owed, r)) {
        // Some of what would move is not drawn yet: all of it is, where it ends up.
        if !owed.covers(r) { defer_damage(r); }
        return;
    }
    win::scroll_pixels(r, dy);
}

pub(super) fn hand_over(rects: &[Rect]) {
    #[cfg(test)]
    HANDED.with(|handed| handed.borrow_mut().push(rects.to_vec()));
    if crate::window::current().is_some() {
        win::blit_regions(rects);
    }
}

pub(super) fn element_paints_in(el: &Element, r: Rect) -> bool {
    if el.hidden() || !casts_in(el, r) { return false; }
    match el {
        Element::Show(n) => element_paints_in(&n.inner, r),
        Element::Reactive(n) => element_paints_in(&n.inner.borrow(), r),
        Element::Container(c) => {
            let self_paints = paints_itself(c);
            if self_paints && intersects(c.rect.get(), r) { return true; }
            let clip = if c.clips() { r.intersect(c.rect.get()) } else { r };
            if clip.w <= 0 || clip.h <= 0 { return false; }
            let children = c.children.borrow();
            children[child_range(c, &children, clip)].iter().any(|child| element_paints_in(child, clip))
        }
        _ => true,
    }
}

pub(super) fn children_paint_in(c: &ContainerNode, r: Rect) -> bool {
    let children = c.children.borrow();
    children[child_range(c, &children, r)].iter().any(|child| element_paints_in(child, r))
}

pub(super) fn scroll_paints(el: &Element, r: Rect) -> bool {
    if el.hidden() || !casts_in(el, r) { return false; }
    match el {
        Element::Show(n) => scroll_paints(&n.inner, r),
        Element::Reactive(n) => scroll_paints(&n.inner.borrow(), r),
        Element::Container(c) => !c.children.borrow().is_empty() || paints_itself(c),
        _ => true,
    }
}

pub(super) fn corner_squares(b: Rect, v: i32) -> [Rect; 4] {
    [
        Rect { x: b.x, y: b.y, w: v, h: v },
        Rect { x: b.x + b.w - v, y: b.y, w: v, h: v },
        Rect { x: b.x, y: b.y + b.h - v, w: v, h: v },
        Rect { x: b.x + b.w - v, y: b.y + b.h - v, w: v, h: v },
    ]
}

pub(super) fn apply_ancestor_keepout(c: &ContainerNode, r: Rect, plane: &mut ScrollPlane) {
    let b = c.rect.get();
    let ring = c.ring.get().map_or(0, |(w, _)| w.max(0));
    let inner_box = Rect {
        x: b.x + ring,
        y: b.y + ring,
        w: (b.w - 2 * ring).max(0),
        h: (b.h - 2 * ring).max(0),
    };
    plane.inner = plane.inner.intersect(inner_box);
    plane.copy = plane.copy.intersect(inner_box);
    let radius = c.radius.get().max(0).min(b.w / 2).min(b.h / 2);
    if radius == 0 { return; }
    let v = radius + ring;
    let mut top_hit = false;
    let mut bottom_hit = false;
    for (i, corner) in corner_squares(b, v).into_iter().enumerate() {
        let hit = corner.intersect(r);
        if hit.w > 0 && hit.h > 0 {
            plane.corners.push(hit);
            if i < 2 { top_hit = true; } else { bottom_hit = true; }
        }
    }
    let y0 = if top_hit { plane.copy.y.max(b.y + v) } else { plane.copy.y };
    let y1 = if bottom_hit { (plane.copy.y + plane.copy.h).min(b.y + b.h - v) } else { plane.copy.y + plane.copy.h };
    plane.copy = Rect { y: y0, h: (y1 - y0).max(0), ..plane.copy };
}

pub(super) fn faded_in(c: &ContainerNode, r: Rect) -> Vec<Rect> {
    let mut strips = fade_strips(c);
    for strip in &mut strips { *strip = strip.intersect(r); }
    strips.retain(|strip| strip.w > 0 && strip.h > 0);
    strips
}

pub(super) fn scroll_plane(el: &Element, target: &Rc<ContainerNode>, r: Rect, background: ScrollBackground) -> Option<ScrollPlane> {
    if el.hidden() || !inks_in(el, r) { return None; }
    match el {
        Element::Show(n) => return scroll_plane(&n.inner, target, r, background),
        Element::Reactive(n) => return scroll_plane(&n.inner.borrow(), target, r, background),
        _ => {}
    }
    let Element::Container(c) = el else { return None };
    if c.opacity.get() != 1.0 || !c.transform.get().is_identity() || !c.hover.borrow().is_empty()
        || c.has_side_borders() {
        return None;
    }
    let opaque = c.bg_alpha.get() == 1.0 && (c.bg.get().is_some() || c.background_image.get().is_some());
    let mut background = if c.backdrop_blur.get() > 0 { ScrollBackground::Unknown } else { background };
    if c.bg_alpha.get() > 0.0 {
        if let Some(gradient) = c.background_image.get() {
            background = if c.bg_alpha.get() == 1.0 {
                let area = if c.background_attachment.get() == crate::BackgroundAttachment::Fixed {
                    let (w, h) = win::size(); Rect { x: 0, y: 0, w, h }
                } else { c.rect.get() };
                ScrollBackground::Gradient(area, gradient)
            } else { ScrollBackground::Unknown };
        } else if opaque { background = ScrollBackground::Flat; }
    }
    if Rc::ptr_eq(c, target) {
        if c.radius.get() != 0 || c.has_ring() { return None; }
        let stays = (HAS_FIXED_BACKGROUNDS.get() || holds_uncopyable(c)) && !scroll_content_moves(el, r, true);
        if c.bg_alpha.get() != 1.0 || c.background_image.get().is_some() || c.background_linear.borrow().is_some() || stays { return None; }
        return Some(ScrollPlane {
            background, covered: opaque, copy: r, inner: r, corners: Vec::new(), ancestors: Vec::new(), fixed: faded_in(c, r),
        });
    }
    let children = c.children.borrow();
    let ordered: Vec<_> = stacked(c, &children).collect();
    for (index, child) in ordered.iter().enumerate() {
        if let Some(mut plane) = scroll_plane(child, target, r, background) {
            if c.clips() && !c.rect.get().covers(r) { return None; }
            // Siblings painted after overlay `target`; earlier siblings show through unless `plane.covered`.
            for (i, other) in ordered.iter().enumerate() {
                if i == index || (i < index && plane.covered) { continue; }
                let mut painted = None;
                painted_box(other, r, &mut painted);
                if let Some(painted) = painted { plane.fixed.push(painted); }
            }
            plane.fixed.extend(faded_in(c, r));
            if plane.fixed.len() > FIXED_LIMIT { return None; }
            plane.covered |= opaque;
            if c.radius.get() != 0 || c.has_ring() {
                apply_ancestor_keepout(c, r, &mut plane);
                plane.ancestors.push(c.clone());
            }
            return Some(plane);
        }
    }
    None
}

#[cfg(test)]
pub(super) fn scroll_plan(root: &Element, target: &Rc<ContainerNode>, r: Rect, dy: i32) -> Option<ScrollPlan> {
    if dy.abs() >= r.h { return None; }
    plan_from(plane_of(root, target, r)?, r, dy)
}

pub(super) fn plane_of(root: &Element, target: &Rc<ContainerNode>, r: Rect) -> Option<ScrollPlane> {
    let mut plane = scroll_plane(root, target, r, ScrollBackground::Flat)?;
    plane.ancestors.reverse();
    Some(plane)
}

pub(super) fn plan_from(plane: ScrollPlane, r: Rect, dy: i32) -> Option<ScrollPlan> {
    if dy.abs() >= r.h { return None; }
    let again: i64 = plane.fixed.iter().map(|kept| (Rect { h: kept.h + dy.abs(), ..*kept }).area()).sum();
    if again * 2 > r.area() { return None; }
    match plane.background {
        ScrollBackground::Flat => {
            if plane.copy.w <= 0 || plane.copy.h <= 0 || dy.abs() >= plane.copy.h { return None; }
            Some(ScrollPlan::Flat {
                copy: plane.copy,
                inner: plane.inner,
                corners: plane.corners,
                ancestors: plane.ancestors,
                fixed: plane.fixed,
            })
        }
        ScrollBackground::Gradient(area, gradient) => {
            let copy = raster::flat_gradient_columns(r, area, gradient)?.intersect(plane.copy);
            if copy.w <= 0 || copy.h <= 0 || dy.abs() >= copy.h { return None; }
            Some(ScrollPlan::Gradient { copy, fixed: plane.fixed })
        }
        ScrollBackground::Unknown => None,
    }
}

/// Cached `scroll_layer`/`plane_of` result for a scroller at rect `r`, invalidated on external changes, other scrolls, or non-contained layouts.
pub(super) struct KeptPlan {
    node: Weak<ContainerNode>,
    r: Rect,
    layer: Option<bool>,
    plane: Option<ScrollPlane>,
}

pub(super) type Planned = (Option<bool>, Option<ScrollPlane>);

pub(super) fn planned(root: &Element, c: &Rc<ContainerNode>, r: Rect) -> Planned {
    let made = || {
        let layer = scroll_layer(root, c, r);
        (layer, if layer == Some(true) { None } else { plane_of(root, c, r) })
    };
    if HAS_FIXED_BACKGROUNDS.get() || holds_uncopyable(c) {
        return made();
    }
    let id = Rc::as_ptr(c) as usize;
    let kept = PLANS.with(|plans| {
        let plans = plans.borrow();
        let kept = plans.get(&id).filter(|kept| kept.node.upgrade().is_some_and(|k| Rc::ptr_eq(&k, c)) && kept.r == r)?;
        Some((kept.layer, kept.plane.clone()))
    });
    if let Some(kept) = kept {
        crate::stats::work::add(crate::stats::work::PLANS_KEPT, 1);
        return kept;
    }
    crate::stats::work::add(crate::stats::work::PLANS_MADE, 1);
    #[cfg(test)]
    MADE_PLANS.with(|n| n.set(n.get() + 1));
    let fresh = made();
    let replaced = PLANS.with(|plans| plans.borrow_mut().insert(id, KeptPlan { node: Rc::downgrade(c), r, layer: fresh.0, plane: fresh.1.clone() }));
    drop(replaced);
    fresh
}

/// Retains matching plans, dropping evicted ones after releasing the borrow (dropping nodes can run widget destructors).
pub(super) fn keep_plans(keep: impl Fn(usize, &KeptPlan) -> bool) {
    let gone: Vec<KeptPlan> = PLANS.with(|plans| {
        let mut plans = plans.borrow_mut();
        if plans.is_empty() { return Vec::new(); }
        let ids: Vec<usize> = plans.iter().filter(|(id, kept)| !keep(**id, kept)).map(|(id, _)| *id).collect();
        ids.into_iter().filter_map(|id| plans.remove(&id)).collect()
    });
    drop(gone);
}

pub(super) fn plans_touched(link: &element::Link) {
    keep_plans(|id, kept| kept.node.strong_count() > 0 && under(link, id));
}

pub(crate) fn plans_laid(b: &Rc<ContainerNode>) {
    let at = Rc::as_ptr(b) as usize;
    keep_plans(|id, kept| kept.node.strong_count() > 0 && (id == at || under(&b.box_.link, id)));
}

pub(crate) fn forget_plans() {
    keep_plans(|_, _| false);
}

pub(super) fn forget_plans_but(c: &Rc<ContainerNode>) {
    let at = Rc::as_ptr(c) as usize;
    keep_plans(|id, _| id == at);
}

#[cfg(test)]
pub(super) fn same_planned(a: &Planned, b: &Planned) -> bool {
    a.0 == b.0
        && match (&a.1, &b.1) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                a.background == b.background && a.covered == b.covered && a.copy == b.copy
                    && a.inner == b.inner && a.corners == b.corners && a.fixed == b.fixed
                    && a.ancestors.len() == b.ancestors.len()
                    && a.ancestors.iter().zip(&b.ancestors).all(|(x, y)| Rc::ptr_eq(x, y))
            }
            _ => false,
        }
}

#[cfg(test)]
pub(super) fn describe_planned(planned: &Planned) -> String {
    let plane = planned.1.as_ref().map(|p| (p.background, p.covered, p.copy, p.inner, &p.corners, &p.fixed, p.ancestors.len()));
    format!("{:?} {:?}", planned.0, plane)
}

#[cfg(test)]
pub(super) fn scroll_region(root: &Element, target: &Rc<ContainerNode>, r: Rect, dy: i32) -> Option<Rect> {
    match scroll_plan(root, target, r, dy)? {
        ScrollPlan::Flat { copy, .. } | ScrollPlan::Gradient { copy, .. } => Some(copy),
    }
}

pub(super) fn scroll_layer_walk(el: &Element, target: &Rc<ContainerNode>, r: Rect, uniform_bg: bool) -> Option<bool> {
    if el.hidden() || !inks_in(el, r) { return None; }
    match el {
        Element::Show(n) => scroll_layer_walk(&n.inner, target, r, uniform_bg),
        Element::Reactive(n) => scroll_layer_walk(&n.inner.borrow(), target, r, uniform_bg),
        Element::Container(c) => {
            let plain = c.opacity.get() == 1.0 && c.transform.get().is_identity() && c.hover.borrow().is_empty()
                && c.radius.get() == 0 && !c.has_ring() && !c.has_side_borders()
                && c.edge_fade.borrow().is_none();
            let uniform_bg = c.background_image.get().is_none() && c.background_linear.borrow().is_none()
                && (uniform_bg || (c.bg.get().is_some() && c.bg_alpha.get() == 1.0));
            if Rc::ptr_eq(c, target) {
                return Some(plain && uniform_bg && c.bg_alpha.get() == 1.0
                    && c.background_image.get().is_none()
                    && (!HAS_FIXED_BACKGROUNDS.get() || scroll_content_moves(el, r, false)));
            }
            let kids = c.children.borrow();
            for child in kids.iter() {
                if let Some(safe) = scroll_layer_walk(child, target, r, uniform_bg) {
                    let overlaps = kids.iter().any(|other| id_of(other) != id_of(child)
                        && !other.hidden() && casts_in(other, r));
                    let clipped = c.clips() && !c.rect.get().covers(r);
                    return Some(safe && !overlaps && !clipped && plain);
                }
            }
            None
        }
        _ => None,
    }
}

pub(super) fn holds_uncopyable(c: &Rc<ContainerNode>) -> bool {
    let id = Rc::as_ptr(c) as usize;
    let mut held = false;
    UNCOPYABLE.with(|list| list.for_each_live(|leaf| held = held || under(&leaf.box_.link, id)));
    held
}

pub(super) fn scroll_content_moves(el: &Element, viewport: Rect, strict: bool) -> bool {
    if el.hidden() || !inks_in(el, viewport) { return true; }
    match el {
        Element::Show(n) => scroll_content_moves(&n.inner, viewport, strict),
        Element::Reactive(n) => scroll_content_moves(&n.inner.borrow(), viewport, strict),
        Element::Leaf(leaf) if strict && !leaf.state.scroll_copy_safe() => false,
        _ => {
            let style = el.box_style().unwrap();
            if style.background_image.get().is_some()
                && style.background_attachment.get() == crate::style::BackgroundAttachment::Fixed { return false; }
            if let Element::Container(c) = el {
                let children = c.children.borrow();
                return children[child_range(c, &children, viewport)].iter()
                    .all(|child| scroll_content_moves(child, viewport, strict));
            }
            true
        }
    }
}

pub(super) fn wheel_walk(el: &Element, x: i32, y: i32, parent_hovered: bool, wants: fn(&ContainerNode) -> bool, out: &mut Vec<Rc<ContainerNode>>) {
    match el {
        Element::Show(n) => {
            if n.value.get() {
                wheel_walk(&n.inner, x, y, parent_hovered, wants, out);
            }
        }
        Element::Reactive(n) => wheel_walk(&n.inner.borrow(), x, y, parent_hovered, wants, out),
        Element::Container(c) => {
            if !c.shown.get() || !c.pointer_events.get() || (c.hover_only.get() && !parent_hovered) {
                return;
            }
            let r = c.rect.get();
            let inside = r.contains(x, y);
            if c.overflow_hidden.get() && !inside { return; }
            let on_scrollbar = scrollbar(c)
                .map(|bar| bar.track.contains(x, y))
                .unwrap_or(false);
            if !inside || on_scrollbar {
                let children = c.children.borrow();
                let kids = &children[child_range(c, &children, Rect { x, y, w: 1, h: 1 })];
                if !on_scrollbar
                    && !kids.iter().rev().any(|k| !k.hidden() && k.rect().contains(x, y))
                {
                    return;
                }
            }
            if wants(c) {
                out.push(c.clone());
            }
            let hovered = is_hovered(el);
            let children = c.children.borrow();
            let run = child_range(c, &children, Rect { x, y, w: 1, h: 1 });
            if !on_scrollbar {
                for child in stacked_run(c, &children, run).rev() {
                    if !child.hidden() && child.with_box(|s| s.pointer_events.get()) && child.rect().contains(x, y) {
                        wheel_walk(child, x, y, hovered, wants, out);
                        break;
                    }
                }
            }
        }
        _ => {}
    }
}

/// A wheel that goes sideways: `delta` is positive to the right.
pub fn wheel_x(x: i32, y: i32, delta: i32) {
    let Some(root) = win::root() else { return };
    let mut chain: Vec<Rc<ContainerNode>> = Vec::new();
    wheel_walk(&root, x, y, false, |c| c.on_wheel_x.borrow().is_some() || c.scroll_x.get().is_some(), &mut chain);
    for c in chain.iter().rev() {
        let rect = c.rect.get();
        crate::popup::set_event_rect(rect);
        let px = win::wheel_pixels(delta, rect.h).round() as i32;
        if let Some(s) = c.scroll_x.get() {
            let was = s.get_untracked();
            let now = was.moved(px);
            if now != was {
                s.set(now);
                return;
            }
        }
        let used = c.on_wheel_x.borrow().as_ref().is_some_and(|f| f(px));
        if used {
            return;
        }
    }
}

pub fn wheel(x: i32, y: i32, delta: i32) {
    if win::shift_down() {
        wheel_x(x, y, -delta);
        return;
    }
    let Some(root) = win::root() else { return };
    let mut takers: Vec<Rc<ContainerNode>> = Vec::new();
    wheel_walk(&root, x, y, false, |c| c.on_wheel.borrow().is_some(), &mut takers);
    for c in takers.iter().rev() {
        POINTER.set(Some((x, y)));
        crate::popup::set_event_rect(c.rect.get());
        let px = -win::wheel_pixels(delta, c.rect.get().h).round() as i32;
        if c.on_wheel.borrow().as_ref().is_some_and(|f| f(px)) {
            return;
        }
    }
    let mut chain: Vec<Rc<ContainerNode>> = Vec::new();
    wheel_walk(&root, x, y, false, |c| c.scroll.get().is_some() || c.wheel_to.borrow().is_some(), &mut chain);
    for c in &mut chain {
        let target = match &*c.wheel_to.borrow() {
            Some(Element::Container(target)) => Some(target.clone()),
            _ => None,
        };
        if let Some(target) = target.filter(|t| t.scroll.get().is_some()) {
            *c = target;
        }
    }
    chain.retain(|c| c.scroll.get().is_some());
    if delta == 0 { return; }
    POINTER.set(Some((x, y)));
    for c in chain.iter().rev() {
        let px = win::wheel_pixels(delta, c.rect.get().h);
        if px == 0.0 { return; }
        let old = scroll_offset(c);
        let handled = SCROLLS.with(|s| {
            let mut animations = s.borrow_mut();
            animations.retain(|a| a.node.strong_count() > 0);
            let active = animations.iter_mut().find(|a| a.node.ptr_eq(&Rc::downgrade(c)));
            let base = active.as_ref().filter(|a| a.last == old).map(|a| a.curve.target).unwrap_or(old as f64);
            let target = (base - px).clamp(0.0, c.scroll_max.get() as f64);
            if target == base { return false; }
            if let Some(a) = active {
                if a.last == old {
                    a.curve.retarget(a.started.elapsed().as_secs_f64(), target);
                    return true;
                }
            }
            animations.retain(|a| !a.node.ptr_eq(&Rc::downgrade(c)));
            animations.push(ScrollAnimation {
                node: Rc::downgrade(c), curve: crate::scroll::Curve::new(old as f64, target),
                started: Instant::now(), last: old,
            });
            true
        });
        if handled {
            win::request_frame();
            return;
        }
    }
}

pub(super) fn scrolls_clear_of(el: &Element, target: &Rc<ContainerNode>, region: Rect) -> bool {
    // Ancestor chain of `target` with whether an opaque intermediate box hides what lies behind it.
    let mut holders: Vec<(usize, bool)> = Vec::new();
    let mut next = Some(Element::Container(target.clone()));
    let mut hides = false;
    while let Some(node) = next {
        if let Element::Container(c) = &node {
            hides |= !Rc::ptr_eq(c, target) && c.bg_alpha.get() == 1.0 && c.bg.get().is_some()
                && c.opacity.get() == 1.0 && c.rect.get().covers(region);
        }
        holders.push((id_of(&node), hides));
        next = node.link().parent();
    }
    let hidden_in = |el: &Element| holders.iter().find(|(id, _)| *id == id_of(el)).map(|(_, hides)| *hides);
    hidden_in(el).unwrap_or_else(|| any_painted_over(el, region, |later| hidden_in(later) == Some(true)))
}

/// True if no live backdrop blur samples `region` except overlays in `drawn_again` that repaint whole after the move.
pub(super) fn scroll_backdrop_safe(root: &Element, region: Rect, target: &Rc<ContainerNode>, drawn_again: &[Rect]) -> bool {
    let at = Rc::as_ptr(target) as usize;
    let again = |el: &Element| {
        let glass = el.rect().intersect(region);
        drawn_again.iter().any(|kept| kept.covers(glass)) && !under(el.link(), at)
    };
    let samples = |el: &Element| {
        el.box_style().unwrap().backdrop_blur.get() > 0 && intersects(el.rect(), region)
            && shows_in(el, root, region) && !again(el) && !scrolls_clear_of(el, target, region)
    };
    !BLURRED.with(Registry::live).into_iter().any(|c| samples(&Element::Container(c)))
        && !BLURRED_LEAVES.with(Registry::live).into_iter().any(|leaf| samples(&Element::Leaf(leaf)))
}