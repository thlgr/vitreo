use std::hash::{Hash, Hasher};
use std::rc::{Rc, Weak};

use crate::element::{self, ContainerNode, Element, Rect};
use crate::raster;
use crate::win;

use super::paint::{paint_borders_with, paint_box_with, paint_clip, paint_uncached};
use super::pointer::is_hovered;
use super::scroll::{fades, scroll_offset};
use super::update::Touch;
use super::{
    cast_rect, casts_in, child_range, ends_at_root, id_of, resolved_style,
    resolved_style_with_focus, stacked, stacked_run, union_rect, window_rect,
    HAS_FIXED_BACKGROUNDS, KEPT_VEIL, LAYER_WATCH, SCROLL_DRAG, STIR_AGAIN, TAPES, TAPES_SWEEP_AT,
    TAPE_BYTES, TAPE_EPOCH, UNDERLAY, UNDERLAY_COVER, UNDERLAY_STIRRED,
};
#[cfg(test)]
use super::{REPLAYED_ROWS, TAPES_OFF, TAPE_CHECK_FAILS, TAPE_CHECK_ON};

pub(crate) struct Watch {
    node: Weak<ContainerNode>,
    frame: u64,
    key: (u64, bool),
    stirred: bool,
}

pub(crate) struct Underlay {
    pub(super) cover: usize,
    pub(super) below: Vec<Element>,
    pub(super) frame: u64,
    pub(super) revision: u64,
}

pub(super) fn hash_appearance(el: &Element, hash: &mut impl Hasher, opacity: bool, fixed_underlay: bool) -> bool {
    let s = el.box_style().unwrap();
    if opacity {
        let t = s.transform.get();
        (s.opacity.get().to_bits(), t.x.to_bits(), t.y.to_bits(), t.scale.to_bits(), t.origin.0.to_bits(), t.origin.1.to_bits()).hash(hash);
    }
    id_of(el).hash(hash);
    let r = el.rect();
    (r.w, r.h).hash(hash);
    let hovered = is_hovered(el);
    s.hover_only.get().hash(hash);
    let style = resolved_style(s, hovered);
    (style.bg, style.bg_alpha.to_bits(), style.fg, style.radius, style.ring).hash(hash);
    if let Some(g) = s.background_linear.borrow().as_deref() {
        (g.angle.to_bits(), g.repeating, g.tile).hash(hash);
        for stop in g.stops() { (stop.color, stop.alpha.to_bits(), stop.at.to_bits(), stop.px).hash(hash); }
    }
    if let Some(g) = s.background_image.get() {
        (g.inner, g.outer, g.start.to_bits(), g.end.to_bits(), s.background_attachment.get()).hash(hash);
        if s.background_attachment.get() == crate::style::BackgroundAttachment::Fixed {
            win::size().hash(hash);
            if !fixed_underlay { (r.x, r.y).hash(hash); }
        }
    }
    (s.b_top.get(), s.b_right.get(), s.b_bottom.get(), s.b_left.get(), s.border_style.get()).hash(hash);
    (s.pad_left(), s.pad_top(), s.pad_right.get(), s.pad_bottom.get(), s.backdrop_blur.get(), s.z_index.get()).hash(hash);
    for shadow in s.shadows.borrow().iter() {
        (shadow.color, shadow.alpha.to_bits(), shadow.blur, shadow.x, shadow.y, shadow.spread, shadow.inset).hash(hash);
    }
    match el {
        Element::Container(c) => {
            (c.overflow_hidden.get(), c.scroll.get().is_some(), c.scrollbar_shown.get()).hash(hash);
            if let Some(fade) = c.edge_fade.borrow().as_ref() { (fades(c), fade.curve.as_ptr() as usize).hash(hash); }
        }
        Element::Leaf(leaf) => leaf.state.focus_ring().hash(hash),
        _ => {}
    }
    match el {
        Element::Container(c) if c.scroll.get().is_some() => {
            let active = SCROLL_DRAG.with(|drag| drag.borrow().as_ref()
                .is_some_and(|(node, _)| Rc::ptr_eq(node, c)));
            (scroll_offset(c), c.scroll_max.get(), active).hash(hash);
            true
        }
        Element::Leaf(leaf) => leaf.state.fingerprint(hash),
        _ => true,
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Blurs {
    No,
    /// The root's own: whoever keeps the layer draws that blur itself.
    OfRoot,
    /// Any: the picture is opaque and starts from nothing under it.
    Any,
}

/// Hashes `el`'s painted content within `origin`; returns `false` if uncacheable (disallowed blur or overflow).
pub(super) fn layer_fingerprint(el: &Element, origin: Rect, clip: Rect, parent_hovered: bool, hash: &mut impl Hasher, root_id: usize, blurs: Blurs) -> bool {
    if el.hidden() { return true; }
    match el {
        Element::Show(n) => return layer_fingerprint(&n.inner, origin, clip, parent_hovered, hash, root_id, blurs),
        Element::Reactive(n) => return layer_fingerprint(&n.inner.borrow(), origin, clip, parent_hovered, hash, root_id, blurs),
        _ => {}
    }
    let style = el.box_style().unwrap();
    if style.hover_only.get() && !parent_hovered { return true; }
    let r = el.rect();
    let root = id_of(el) == root_id;
    if !root && !casts_in(el, clip) { return true; }
    let turned = !style.transform.get().is_identity();
    let bounds = if root { r } else if turned { cast_rect(el) } else { union_rect(el) }.intersect(clip);
    if root && (bounds.w <= 0 || bounds.h <= 0) { return true; }
    if style.backdrop_blur.get() > 0 && !(blurs == Blurs::Any || root && blurs == Blurs::OfRoot) { return false; }
    if bounds.w > 0 && bounds.h > 0 && !origin.contains_rect(bounds) { return false; }
    (r.x - origin.x, r.y - origin.y).hash(hash);
    if !hash_appearance(el, hash, !root, root) { return false; }
    if let Element::Container(c) = el {
        let clip = if c.clips() { clip.intersect(r) } else { clip };
        let children = c.children.borrow();
        let range = child_range(c, &children, clip);
        let hovered = is_hovered(el);
        for child in stacked_run(c, &children, range) {
            if !layer_fingerprint(child, origin, clip, hovered, hash, root_id, blurs) { return false; }
        }
    }
    true
}

#[cfg(test)]
pub(super) fn layer_key(el: &Element, inherited_fg: u32) -> Option<(u64, bool)> {
    layer_key_with(el, inherited_fg, false)
}

pub(super) fn kept_layer_key(el: &Element, inherited_fg: u32, blur_apart: bool) -> Option<(u64, bool)> {
    let Element::Container(c) = el else { return None };
    let id = id_of(el);
    let frame = {
        let mut hash = crate::idhash::ContentHasher::default();
        (inherited_fg, blur_apart).hash(&mut hash);
        hash_appearance(el, &mut hash, false, true);
        for child in c.children.borrow().iter() { id_of(child).hash(&mut hash); }
        hash.finish()
    };
    let known = LAYER_WATCH.with(|watch| watch.borrow().get(&id)
        .filter(|kept| kept.frame == frame && !kept.stirred && kept.node.upgrade().is_some_and(|node| Rc::ptr_eq(&node, c)))
        .map(|kept| kept.key));
    if let Some(key) = known { return Some(key); }
    let key = layer_key_with(el, inherited_fg, blur_apart);
    LAYER_WATCH.with(|watch| {
        let mut watch = watch.borrow_mut();
        match key {
            Some(key) => {
                // Marked work under it that no pass has run yet keeps it stirred (see `paint_veiled`).
                let stirred = c.box_.link.dirty.get();
                watch.insert(id, Watch { node: Rc::downgrade(c), frame, key, stirred });
            }
            None => { watch.remove(&id); }
        }
    });
    key
}

pub(super) fn unwatch_layer(el: &Element) {
    LAYER_WATCH.with(|watch| {
        let mut watch = watch.borrow_mut();
        if !watch.is_empty() { watch.remove(&id_of(el)); }
    });
}

pub(super) fn layer_key_with(el: &Element, inherited_fg: u32, blur_apart: bool) -> Option<(u64, bool)> {
    #[cfg(feature = "profile")]
    if !crate::profile::layers_enabled() { return None; }
    if !matches!(el, Element::Container(_)) { return None; }
    let s = el.box_style().unwrap();
    let r = el.rect();
    if !s.paint_layer.get() || r.w <= 0 || r.h <= 0 || !(65536..=16 * 1024 * 1024).contains(&r.area()) { return None; }
    let style = resolved_style(s, is_hovered(el));
    let mut hash = crate::idhash::ContentHasher::default();
    inherited_fg.hash(&mut hash);
    let clip = Rect { x: i32::MIN / 4, y: i32::MIN / 4, w: i32::MAX / 2, h: i32::MAX / 2 };
    let blurs = if blur_apart { Blurs::OfRoot } else { Blurs::No };
    layer_fingerprint(el, r, clip, true, &mut hash, id_of(el), blurs).then(|| (hash.finish(), style.bg.is_some() && style.bg_alpha == 1.0))
}

pub(super) fn release_render_caches(el: &Element) {
    match el {
        Element::Show(n) => return release_render_caches(&n.inner),
        Element::Reactive(n) => return release_render_caches(&n.inner.borrow()),
        _ => {}
    }
    let style = el.box_style().unwrap();
    if style.paint_layer.get() {
        unwatch_layer(el);
        crate::render::record::with(|record| record.release_layer(id_of(el) as u64));
    }
    if let Element::Container(c) = el {
        for child in c.children.borrow().iter() { release_render_caches(child); }
    }
}

pub(super) fn release_hidden_caches(el: &Element) {
    if el.hidden() { release_render_caches(el); return; }
    match el {
        Element::Show(n) => release_hidden_caches(&n.inner),
        Element::Reactive(n) => release_hidden_caches(&n.inner.borrow()),
        Element::Container(c) => for child in c.children.borrow().iter() { release_hidden_caches(child); },
        _ => {}
    }
}

pub(super) fn veils(el: &Element, window: Rect) -> bool {
    if el.hidden() { return false; }
    match el {
        Element::Show(n) => veils(&n.inner, window),
        Element::Reactive(n) => veils(&n.inner.borrow(), window),
        // Include tinted scrims without blur (e.g. fading-in modals) so they still trigger underlay caching.
        Element::Container(c) => {
            let r = c.rect.get();
            (c.backdrop_blur.get() > 0 || c.bg.get().is_some()) && !c.hover_only.get()
                && c.opacity.get() > 0.0 && c.transform.get().is_identity()
                && r.covers(window)
        }
        Element::Leaf(_) => false,
    }
}

pub(super) fn veil_at(ordered: &[&Element], window: Rect) -> Option<usize> {
    ordered.iter().position(|child| veils(child, window)).filter(|&at| at > 0)
}

pub(super) fn keeps_underlay(cover: &Element, window: Rect) -> bool {
    let Element::Container(c) = cover else { return false };
    !c.clips() && !c.paint_layer.get() && window.area() <= 16 * 1024 * 1024
}

pub(super) fn look_under(cover: &Element, below: &[&Element], window: Rect, parent_bg: u32, inherited_fg: u32) -> Option<u64> {
    let mut hash = crate::idhash::ContentHasher::default();
    (parent_bg, inherited_fg, window.w, window.h).hash(&mut hash);
    hash_appearance(cover, &mut hash, false, false);
    let hovered = is_hovered(cover);
    for child in below {
        if !layer_fingerprint(child, window, window, hovered, &mut hash, 0, Blurs::Any) { return None; }
    }
    Some(hash.finish())
}

#[cfg(test)]
pub(super) fn underlay(cover: &Element, ordered: &[&Element], window: Rect, parent_bg: u32, inherited_fg: u32) -> Option<(usize, u64)> {
    if !keeps_underlay(cover, window) { return None; }
    let at = veil_at(ordered, window)?;
    Some((at, look_under(cover, &ordered[..at], window, parent_bg, inherited_fg)?))
}

pub(super) fn underlay_key(cover: usize) -> u64 {
    // Elements key their own layers by address; the complement keeps this one apart.
    !(cover as u64)
}

pub(crate) fn stir_kept() {
    TAPE_EPOCH.set(TAPE_EPOCH.get().wrapping_add(1));
    if UNDERLAY_COVER.get() != 0 { UNDERLAY_STIRRED.set(true); }
    LAYER_WATCH.with(|watch| for kept in watch.borrow_mut().values_mut() { kept.stirred = true; });
}

pub(crate) fn stir_kept_twice() {
    stir_kept();
    STIR_AGAIN.set(true);
}

pub(crate) fn stir_kept_at(el: &Element) {
    stir_kept_link(el.link());
}

pub(super) fn stir_kept_link(link: &element::Link) {
    rows_stirred(link);
    let cover = UNDERLAY_COVER.get();
    let underlay = cover != 0 && !UNDERLAY_STIRRED.get();
    let layers = LAYER_WATCH.with(|watch| !watch.borrow().is_empty());
    if !underlay && !layers { return; }
    let mut from: Option<Element> = None;
    let mut parent = link.parent();
    let mut under = None;
    while let Some(node) = parent {
        let id = id_of(&node);
        if layers {
            LAYER_WATCH.with(|watch| if let Some(kept) = watch.borrow_mut().get_mut(&id) { kept.stirred = true; });
        }
        if underlay && id == cover && under.is_none() {
            let child = from.as_ref().map_or(link as *const _, |el| el.link() as *const _);
            under = Some(UNDERLAY.with(|u| u.borrow().as_ref()
                .is_some_and(|u| u.below.iter().any(|b| std::ptr::eq(b.link(), child)))));
            if !layers { break; }
        }
        parent = node.link().parent();
        from = Some(node);
    }
    if under.is_some() && !layers {
        if under == Some(true) { UNDERLAY_STIRRED.set(true); }
        return;
    }
    // A node whose holders are not all known could be anywhere.
    if !ends_at_root(from.as_ref(), link, false) { stir_kept(); return; }
    if under == Some(true) { UNDERLAY_STIRRED.set(true); }
}

pub(super) fn stir_touched_under_veil(touches: &[Touch]) {
    if UNDERLAY_COVER.get() == 0 && LAYER_WATCH.with(|watch| watch.borrow().is_empty()) { return; }
    for touch in touches {
        match touch {
            Touch::Placed { el, .. } => stir_kept_link(el.link()),
            Touch::Scrolled(c) => stir_kept_link(&c.box_.link),
        }
    }
}

/// Paints `cover` with a cached underlay beneath its veil; returns `Some(true)` if painted, `Some(false)` if deferred, `None` if ineligible.
pub(super) fn paint_veiled(cover: &Element, parent_bg: u32, inherited_fg: u32, window: Rect) -> Option<bool> {
    let Element::Container(c) = cover else { return None };
    if !win::backend_retained_layers() || !keeps_underlay(cover, window) { return None; }
    let children = c.children.borrow();
    let ordered: Vec<&Element> = stacked(c, &children).collect();
    let at = veil_at(&ordered, window)?;
    let (below, above) = ordered.split_at(at);
    let id = id_of(cover);
    let frame = {
        let mut hash = crate::idhash::ContentHasher::default();
        (parent_bg, inherited_fg, window.w, window.h, at).hash(&mut hash);
        hash_appearance(cover, &mut hash, false, false);
        for child in below { id_of(child).hash(&mut hash); }
        hash.finish()
    };
    let known = UNDERLAY.with(|u| u.borrow().as_ref().filter(|u| u.cover == id && u.frame == frame).map(|u| u.revision));
    let stirred = UNDERLAY_STIRRED.replace(false);
    let revision = match known {
        Some(revision) if !stirred => revision,
        _ => look_under(cover, below, window, parent_bg, inherited_fg)?,
    };
    let last = UNDERLAY.with(|u| u.replace(Some(Underlay {
        cover: id,
        below: below.iter().map(|el| (*el).clone()).collect(),
        frame,
        revision,
    })));
    UNDERLAY_COVER.set(id);
    // Keep stirred if an unrun dirty child under the veil will change on a later frame.
    if below.iter().any(|child| child.link().dirty.get()) { UNDERLAY_STIRRED.set(true); }
    if !keeps_at_once(last.as_ref(), id, frame, revision) {
        if let Some(last) = last {
            crate::render::record::with(|record| record.release_layer(underlay_key(last.cover)));
        }
        release_kept_veil();
        return Some(false);
    }
    if let Some(last) = last.filter(|last| last.cover != id) {
        crate::render::record::with(|record| record.release_layer(underlay_key(last.cover)));
    }
    crate::stats::work::add(crate::stats::work::PAINTED, 1);
    let hovered = is_hovered(cover);
    let st = resolved_style_with_focus(cover, &c.box_, hovered);
    let fill = || paint_box_with(cover, &c.box_, &st, parent_bg, inherited_fg, true);
    // The layer covers all the box would fill: only the colors it hands down are taken here.
    let (mut bg, mut fg) = (0, 0);
    win::with_raster_clip(Rect { x: 0, y: 0, w: 0, h: 0 }, || (bg, fg) = fill());
    let draw = || for child in below { paint_clip(child, bg, fg, hovered, Some(window)); };
    // Cleared to the cover's own opaque color, the layer shows text as the window does.
    if !raster::opaque_group((underlay_key(id), revision), window, bg, draw) {
        fill();
        draw();
    }
    let (veil, rest) = above.split_first().expect("the veil is above the underlay");
    if !paint_kept_veil(veil, revision, bg, fg, window) {
        paint_clip(veil, bg, fg, hovered, Some(window));
    }
    for child in rest { paint_clip(child, bg, fg, hovered, Some(window)); }
    paint_borders_with(&c.box_, &st);
    Some(true)
}

/// Cache immediately on veil open or same-frame content change; wait for two matching paints when frame/size changes (e.g. resize).
pub(super) fn keeps_at_once(last: Option<&Underlay>, cover: usize, frame: u64, revision: u64) -> bool {
    last.is_none_or(|last| last.cover != cover || last.frame == frame || last.revision == revision)
}

/// Caches a fading blurred scrim with no visible children as a layer so blur runs once across the fade.
pub(super) fn paint_kept_veil(veil: &Element, underlay: u64, parent_bg: u32, inherited_fg: u32, window: Rect) -> bool {
    let veil = match veil {
        Element::Show(n) => return paint_kept_veil(&n.inner, underlay, parent_bg, inherited_fg, window),
        Element::Reactive(n) => return paint_kept_veil(&n.inner.borrow(), underlay, parent_bg, inherited_fg, window),
        veil => veil,
    };
    let Some((revision, bounds, opacity)) = kept_veil_key(veil, underlay, parent_bg, inherited_fg, window) else {
        release_kept_veil();
        return false;
    };
    let id = id_of(veil);
    if KEPT_VEIL.get() != id { release_kept_veil(); }
    KEPT_VEIL.set(id);
    let hovered = is_hovered(veil);
    raster::render_group(Some((id as u64, revision)), bounds, opacity, || {
        paint_uncached(veil, parent_bg, inherited_fg, hovered, Some(bounds));
    })
}

pub(super) fn kept_veil_key(veil: &Element, underlay: u64, parent_bg: u32, inherited_fg: u32, window: Rect) -> Option<(u64, Rect, f32)> {
    let Element::Container(c) = veil else { return None };
    let opacity = c.opacity.get();
    let fades = c.backdrop_blur.get() > 0 && opacity > 0.0 && opacity < 1.0 && c.transform.get().is_identity()
        && c.children.borrow().iter().all(Element::hidden);
    let bounds = c.rect.get().intersect(window);
    if !fades || bounds.w <= 0 || bounds.h <= 0 { return None; }
    let mut hash = crate::idhash::ContentHasher::default();
    (underlay, parent_bg, inherited_fg, window.w, window.h, bounds.x, bounds.y).hash(&mut hash);
    hash_appearance(veil, &mut hash, false, false);
    Some((hash.finish(), bounds, opacity))
}

pub(super) fn release_kept_veil() {
    let id = KEPT_VEIL.replace(0);
    if id != 0 {
        crate::render::record::with(|record| record.release_layer(id as u64));
    }
}

pub(super) fn forget_underlay() {
    release_kept_veil();
    LAYER_WATCH.with(|watch| watch.borrow_mut().clear());
    UNDERLAY_COVER.set(0);
    UNDERLAY_STIRRED.set(false);
    if let Some(last) = UNDERLAY.with(|u| u.borrow_mut().take()) {
        crate::render::record::with(|record| record.release_layer(underlay_key(last.cover)));
    }
}

pub(super) struct RowTape {
    key: RowKey,
    node: Weak<element::ReactiveNode>,
    at: (i32, i32),
    tape: Option<crate::render::record::Tape>,
    seen: bool,
    keepable: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct RowKey {
    rev: u32,
    epoch: u64,
    inner: usize,
    size: (i32, i32),
    bg: u32,
    fg: u32,
    hovered: bool,
}

pub(super) const TAPE_BUDGET: usize = 8 << 20;

pub(super) const UNBOUNDED: Rect = Rect { x: -(1 << 29), y: -(1 << 29), w: 1 << 30, h: 1 << 30 };

pub(super) fn tapes_on() -> bool {
    #[cfg(test)]
    if TAPES_OFF.get() { return false; }
    // A fixed background is drawn where the window is, not where the row is.
    !HAS_FIXED_BACKGROUNDS.get()
}

pub(super) fn rows_stirred(link: &element::Link) {
    if TAPES.with(|tapes| tapes.borrow().is_empty()) { return; }
    let mut parent = link.parent();
    while let Some(node) = parent {
        if let Element::Reactive(n) = &node {
            if n.row.get() { n.paint_rev.set(n.paint_rev.get().wrapping_add(1)); }
        }
        parent = node.link().parent();
    }
}

pub(super) fn forget_tapes() {
    let gone = TAPES.with(|tapes| std::mem::take(&mut *tapes.borrow_mut()));
    TAPE_BYTES.set(0);
    drop(gone);
}

pub(super) fn keepable(el: &Element) -> bool {
    if el.hidden() { return true; }
    let plain = |s: &crate::style::BoxStyle| {
        s.opacity.get() >= 1.0 && s.transform.get().is_identity() && !s.paint_layer.get() && s.backdrop_blur.get() == 0
    };
    match el {
        Element::Show(n) => keepable(&n.inner),
        Element::Reactive(n) => keepable(&n.inner.borrow()),
        Element::Container(c) => {
            plain(&c.box_)
                && c.scroll.get().is_none()
                && c.edge_fade.borrow().is_none()
                && c.background_attachment.get() != crate::BackgroundAttachment::Fixed
                && c.children.borrow().iter().all(keepable)
        }
        Element::Leaf(leaf) => plain(&leaf.box_) && leaf.state.scroll_copy_safe() && leaf.state.focus_key().is_none(),
    }
}

pub(super) fn tape_of(inner: &Element, bg: u32, fg: u32, hovered: bool) -> Option<crate::render::record::Tape> {
    crate::render::record::with(|record| record.tape_begin())?;
    win::with_isolated_clip(UNBOUNDED, || paint_clip(inner, bg, fg, hovered, None));
    crate::render::record::with(|record| record.tape_end()).flatten()
}

/// Replays a cached display-list tape for row `n` (taped on its second identical paint so per-frame churn skips taping).
pub(super) fn paint_row(n: &Rc<element::ReactiveNode>, bg: u32, fg: u32, hovered: bool) -> bool {
    // Skip taping/replay while dirty: `paint_rev` already bumped, but this paint still shows pre-pass state.
    if !tapes_on() || n.link.dirty.get() { return false; }
    let Some(taping) = crate::render::record::with(|record| record.tapes().then(|| record.is_taping())).flatten() else { return false };
    let inner = n.inner.borrow().clone();
    let r = inner.rect();
    let key = RowKey { rev: n.paint_rev.get(), epoch: TAPE_EPOCH.get(), inner: id_of(&inner), size: (r.w, r.h), bg, fg, hovered };
    let id = Rc::as_ptr(n) as usize;
    enum Next { Replayed(i32, i32), Tape, Paint }
    let next = TAPES.with(|tapes| {
        let mut tapes = tapes.borrow_mut();
        if !tapes.contains_key(&id) && tapes.len() >= TAPES_SWEEP_AT.get().max(64) {
            tapes.retain(|_, kept| kept.node.strong_count() > 0);
            TAPE_BYTES.set(tapes.values().filter_map(|kept| kept.tape.as_ref()).map(|tape| tape.bytes()).sum());
            TAPES_SWEEP_AT.set((tapes.len() * 2).max(64));
        }
        let fresh = || RowTape { key, node: Rc::downgrade(n), at: (r.x, r.y), tape: None, seen: false, keepable: true };
        let kept = tapes.entry(id).or_insert_with(fresh);
        if kept.key != key {
            if let Some(old) = kept.tape.take() { TAPE_BYTES.set(TAPE_BYTES.get().saturating_sub(old.bytes())); }
            *kept = fresh();
        }
        if let Some(tape) = kept.tape.as_ref() {
            let (dx, dy) = (r.x - kept.at.0, r.y - kept.at.1);
            if crate::render::record::with(|record| record.replay(tape, dx, dy, false)) == Some(true) {
                return Next::Replayed(dx, dy);
            }
            // What it points to is gone (the atlas was emptied, an image let go of).
            if let Some(gone) = kept.tape.take() {
                TAPE_BYTES.set(TAPE_BYTES.get().saturating_sub(gone.bytes()));
            }
            return Next::Paint;
        }
        if taping || !kept.keepable { return Next::Paint; }
        if !kept.seen {
            kept.seen = true;
            return Next::Paint;
        }
        Next::Tape
    });
    match next {
        Next::Paint => false,
        Next::Replayed(dx, dy) => {
            crate::stats::work::add(crate::stats::work::ROWS_REPLAYED, 1);
            #[cfg(test)]
            {
                REPLAYED_ROWS.with(|n| n.set(n.get() + 1));
                if TAPE_CHECK_ON.get() && !taping { check_row(id, &inner, bg, fg, hovered, dx, dy, r); }
            }
            let _ = (dx, dy);
            true
        }
        Next::Tape => {
            let room = window_rect();
            let tape = if keepable(&inner) && r.w <= 2 * room.w && r.h <= 2 * room.h { tape_of(&inner, bg, fg, hovered) } else { None };
            let Some(tape) = tape else {
                TAPES.with(|tapes| if let Some(kept) = tapes.borrow_mut().get_mut(&id) { kept.keepable = false; });
                return false;
            };
            crate::render::record::with(|record| record.replay(&tape, 0, 0, true));
            crate::stats::work::add(crate::stats::work::ROWS_TAPED, 1);
            TAPE_BYTES.set(TAPE_BYTES.get() + tape.bytes());
            TAPES.with(|tapes| if let Some(kept) = tapes.borrow_mut().get_mut(&id) { kept.tape = Some(tape); kept.at = (r.x, r.y); });
            if TAPE_BYTES.get() > TAPE_BUDGET { forget_tapes(); }
            true
        }
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn check_row(id: usize, inner: &Element, bg: u32, fg: u32, hovered: bool, dx: i32, dy: i32, r: Rect) {
    // Out of the map while the row is taped again: its rows look themselves up in it.
    let Some(kept) = TAPES.with(|tapes| tapes.borrow_mut().get_mut(&id).and_then(|kept| kept.tape.take())) else { return };
    if let Some(again) = tape_of(inner, bg, fg, hovered) {
        if !kept.same_moved(&again, dx, dy, window_rect()) {
            #[cfg(test)]
            TAPE_CHECK_FAILS.with(|n| n.set(n.get() + 1));
            eprintln!("tape-check: row [{},{} {}x{}] moved {dx},{dy} draws other than its tape", r.x, r.y, r.w, r.h);
        }
    }
    TAPES.with(|tapes| if let Some(entry) = tapes.borrow_mut().get_mut(&id) { entry.tape = Some(kept); });
}