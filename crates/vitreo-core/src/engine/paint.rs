use std::hash::{Hash, Hasher};

use crate::damage;
use crate::element::{ContainerNode, Element, Rect};
use crate::raster;
use crate::win;

use super::layers::{
    forget_underlay, kept_layer_key, paint_row, paint_veiled, stir_kept, unwatch_layer,
};
use super::pointer::is_hovered;
use super::scroll::{corner_squares, fades, paint_scrollbar, scroll_paints, unfaded};
use super::{
    cast_rect, casts_in, child_range, height_of, id_of, inks_in, intersects, local_cast_rect, mix,
    resolved_style, resolved_style_with_focus, root_bg, shows_in, stacked_run, window_rect,
    Registry, BACKDROP_REACH, BLURRED, BLURRED_LEAVES, DEFAULT_FG, HAS_BACKDROPS, OWED,
};
#[cfg(test)]
use super::{local_union_rect, FROM_ROOT};

pub(super) fn any_painted_over(el: &Element, region: Rect, mut f: impl FnMut(&Element) -> bool) -> bool {
    let mut node = el.clone();
    while let Some(holder) = node.link().parent() {
        if let Element::Container(c) = &holder {
            let children = c.children.borrow();
            let shows = !c.clips() || c.rect.get().covers(region);
            if let Some(at) = children.iter().position(|child| child.same(&node)).filter(|_| shows) {
                let (plain, height) = (c.in_order(), height_of(&node));
                let from = if plain { at + 1 } else { 0 };
                let found = children.iter().enumerate().skip(from).any(|(i, child)| {
                    let later = plain || {
                        let other = height_of(child);
                        other > height || other == height && i > at
                    };
                    later && f(child)
                });
                if found { return true; }
            }
        }
        node = holder;
    }
    false
}

pub(super) fn opaque_later_covers(el: &Element, region: Rect, window: Rect) -> bool {
    any_painted_over(el, region, |later| opaque_descendant_covers(later, region, window, true))
}

pub(super) fn box_covers_interior(s: &crate::style::BoxStyle, r: Rect, style: &crate::element::Style, region: Rect, clip: Rect) -> Option<Rect> {
    let ring = style.ring.map_or(0, |(w, _)| w.max(0));
    let side = |b: crate::element::Border| b.map_or(0, |(w, _)| w.max(0)).max(ring);
    let (top, bottom, left, right) = (side(s.b_top.get()), side(s.b_bottom.get()), side(s.b_left.get()), side(s.b_right.get()));
    let inner = Rect {
        x: r.x + left,
        y: r.y + top,
        w: (r.w - left - right).max(0),
        h: (r.h - top - bottom).max(0),
    }.intersect(clip);
    if !inner.covers(region) { return None; }
    let radius = style.radius.max(0).min(r.w / 2).min(r.h / 2);
    if radius > 0 && corner_squares(r, radius + ring).iter().any(|&c| intersects(c, region)) {
        return None;
    }
    Some(inner)
}

pub(super) fn opaque_descendant_covers(el: &Element, region: Rect, clip: Rect, self_can_cover: bool) -> bool {
    if el.hidden() || !inks_in(el, region) { return false; }
    match el {
        Element::Show(n) => return opaque_descendant_covers(&n.inner, region, clip, self_can_cover),
        Element::Reactive(n) => return opaque_descendant_covers(&n.inner.borrow(), region, clip, self_can_cover),
        _ => {}
    }
    let s = el.box_style().unwrap();
    if s.opacity.get() < 1.0 || !s.transform.get().is_identity() { return false; }
    let style = resolved_style(s, is_hovered(el));
    let r = el.rect();
    let opaque = style.bg_alpha == 1.0 && (style.bg.is_some() || s.background_image.get().is_some());
    if self_can_cover && opaque && s.backdrop_blur.get() == 0 && box_covers_interior(s, r, &style, region, clip).is_some() {
        return true;
    }
    if let Element::Container(c) = el {
        let next_clip = if c.clips() {
            let Some(inner) = box_covers_interior(s, r, &style, region, clip) else { return false };
            inner.intersect(unfaded(c))
        } else { clip };
        if !next_clip.covers(region) { return false; }
        let children = c.children.borrow();
        let range = child_range(c, &children, region);
        return stacked_run(c, &children, range)
            .any(|child| opaque_descendant_covers(child, region, next_clip, true));
    }
    false
}

pub(super) fn find_opaque_cover(
    el: &Element,
    region: Rect,
    clip: Rect,
    parent_bg: u32,
    inherited_fg: u32,
    parent_hovered: bool,
    allow_self: bool,
) -> Option<(Element, u32, u32, bool)> {
    if el.hidden() || !inks_in(el, region) { return None; }
    match el {
        Element::Show(n) => return find_opaque_cover(&n.inner, region, clip, parent_bg, inherited_fg, parent_hovered, allow_self),
        Element::Reactive(n) => return find_opaque_cover(&n.inner.borrow(), region, clip, parent_bg, inherited_fg, parent_hovered, allow_self),
        _ => {}
    }
    let Element::Container(c) = el else { return None };
    if c.hover_only.get() && !parent_hovered { return None; }
    if c.opacity.get() < 1.0 || !c.transform.get().is_identity() { return None; }
    let hovered = is_hovered(el);
    let style = resolved_style(&c.box_, hovered);
    let bg = style.bg.unwrap_or(parent_bg);
    let draw_bg = if style.bg.is_some() { mix(bg, parent_bg, style.bg_alpha) } else { parent_bg };
    let fg = style.fg.unwrap_or(inherited_fg);
    // Borders and rounded clips apply over children, so `region` must stay inside the interior.
    let inner = box_covers_interior(&c.box_, c.rect.get(), &style, region, clip)?;
    let opaque = allow_self && style.bg_alpha == 1.0 && style.bg.is_some()
        && c.background_image.get().is_none() && c.background_linear.borrow().is_none() && c.backdrop_blur.get() == 0;
    let self_cover = opaque.then(|| (el.clone(), parent_bg, inherited_fg, parent_hovered));

    let next_clip = if c.clips() { inner.intersect(unfaded(c)) } else { clip };
    let children = c.children.borrow();
    let range = child_range(c, &children, region);
    // From the top down: what is under a child that paints in `region` is not looked into.
    for child in stacked_run(c, &children, range).rev() {
        let found = find_opaque_cover(child, region, next_clip, draw_bg, fg, hovered, true);
        if found.is_some() { return found; }
        if scroll_paints(child, region) { break; }
    }
    self_cover
}

pub(super) fn grow_under_blurs(root: &Element, damage: &mut Rect, reach: i32, window: Rect) {
    let blurred: Vec<Element> = BLURRED.with(Registry::live).into_iter().map(Element::Container)
        .chain(BLURRED_LEAVES.with(Registry::live).into_iter().map(Element::Leaf))
        .collect();
    loop {
        if damage.covers(window) { return; }
        let before = *damage;
        for el in &blurred {
            let blur = el.box_style().map_or(0, |s| s.backdrop_blur.get());
            if blur <= 0 { continue; }
            let r = el.rect().inflate(raster::blur_support(blur)).intersect(window);
            if !intersects(r, *damage) || !shows_in(el, root, damage.inflate(reach)) { continue; }
            if opaque_descendant_covers(el, *damage, window, false) || opaque_later_covers(el, *damage, window) { continue; }
            *damage = damage.union(r);
        }
        if before == *damage { return; }
    }
}

/// The walk over the tree that `grow_under_blurs` replaced, kept to test it against.
#[cfg(test)]
pub(super) fn grow_under_blurs_walk(el: &Element, damage: &mut Rect, reach: i32, window: Rect) {
    if el.hidden() || damage.covers(window) { return; }
    let culls = el.box_style().is_some_and(|s| s.transform.get().is_identity());
    if culls && !intersects(local_union_rect(el).inflate(reach), *damage) { return; }
    if let Some(style) = el.box_style().filter(|s| s.backdrop_blur.get() > 0) {
        let blur = style.backdrop_blur.get();
        let r = el.rect().inflate(raster::blur_support(blur)).intersect(window);
        if intersects(r, *damage) && !opaque_descendant_covers(el, *damage, window, false)
            && !opaque_later_covers(el, *damage, window) {
            *damage = damage.union(r);
        }
    }
    match el {
        Element::Container(c) => {
            let children = c.children.borrow();
            let range = if culls { child_range(c, &children, damage.inflate(reach)) } else { 0..children.len() };
            for child in &children[range] { grow_under_blurs_walk(child, damage, reach, window); }
        }
        Element::Show(n) => grow_under_blurs_walk(&n.inner, damage, reach, window),
        Element::Reactive(n) => grow_under_blurs_walk(&n.inner.borrow(), damage, reach, window),
        _ => {}
    }
}

pub(super) fn filter_damage(root: &Element, mut damage: Rect) -> Rect {
    let window = window_rect();
    if HAS_BACKDROPS.get() {
        grow_under_blurs(root, &mut damage, BACKDROP_REACH.get(), window);
    }
    damage.intersect(window)
}

pub(crate) fn repaint_rect(r: Rect) {
    stir_kept();
    repaint_region(r);
}

pub(super) fn repaint_region(r: Rect) {
    let Some(root) = win::root() else { return };
    let bg = root_bg(&root);
    let mut dmg = damage::Damage::new();
    dmg.add(r);
    repaint_damage(&root, bg, &dmg);
}

pub(super) fn opaque_covers(el: &Element, parent_hovered: bool, clip: Rect, safe_clip: Rect, blocked: &mut bool, covered: bool, out: &mut Vec<Rect>) {
    if el.hidden() || !inks_in(el, clip) { return; }
    match el {
        Element::Show(n) => return opaque_covers(&n.inner, parent_hovered, clip, safe_clip, blocked, covered, out),
        Element::Reactive(n) => return opaque_covers(&n.inner.borrow(), parent_hovered, clip, safe_clip, blocked, covered, out),
        _ => {}
    }
    let s = el.box_style().unwrap();
    if s.hover_only.get() && !parent_hovered { return; }
    if s.opacity.get() < 1.0 || !s.transform.get().is_identity() {
        if s.opacity.get() > 0.0 { *blocked = true; }
        return;
    }
    if s.backdrop_blur.get() > 0 { *blocked = true; }
    let hovered = is_hovered(el);
    let style = resolved_style(s, hovered);
    let opaque = style.bg_alpha == 1.0 && (style.bg.is_some() || s.background_image.get().is_some());
    let r = el.rect();
    if opaque && !covered && !*blocked {
        let radius = style.radius.max(0).min(r.w / 2).min(r.h / 2);
        let safe = r.inflate(-radius).intersect(safe_clip);
        if safe.w > 0 && safe.h > 0 { out.push(safe); }
    }
    if let Element::Container(c) = el {
        let clipped = c.clips();
        let safe_clip = if clipped {
            r.inflate(-style.radius.max(0).min(r.w / 2).min(r.h / 2)).intersect(safe_clip).intersect(unfaded(c))
        } else { safe_clip };
        let clip = if clipped { clip.intersect(r) } else { clip };
        let children = c.children.borrow();
        let range = child_range(c, &children, clip);
        for child in stacked_run(c, &children, range) {
            opaque_covers(child, hovered, clip, safe_clip, blocked, covered || opaque, out);
        }
    }
}

pub(super) fn uncovered_regions(r: Rect, covers: impl Iterator<Item = Rect>) -> Vec<Rect> {
    let mut regions = vec![r];
    for cover in covers {
        let mut next = Vec::new();
        for region in regions { raster::subtract_rect(region, cover, &mut next); }
        regions = next;
        if regions.is_empty() { break; }
    }
    regions
}

pub(super) fn paint_covered_root(root: &Element, bg: u32, region: Rect) -> bool {
    if root.hidden() { return false; }
    let Element::Container(c) = root else { return false };
    if c.hover_only.get() || c.clips() || c.radius.get() != 0
        || !c.shadows.borrow().is_empty() || c.backdrop_blur.get() != 0 || c.background_image.get().is_some()
        || c.background_linear.borrow().is_some()
        || c.bg.get().is_none() || c.bg_alpha.get() != 1.0 || c.opacity.get() != 1.0 || c.paint_layer.get()
        || !c.transform.get().is_identity()
        || !c.hover.borrow().is_empty() || c.has_ring() || c.has_side_borders() {
        return false;
    }
    let children = c.children.borrow();
    let range = child_range(c, &children, region);
    let ordered: Vec<_> = stacked_run(c, &children, range).collect();
    let mut covers = Vec::new();
    let mut blocked = false;
    let hovered = is_hovered(root);
    for (index, child) in ordered.iter().enumerate() {
        let mut found = Vec::new();
        opaque_covers(child, hovered, region, region, &mut blocked, false, &mut found);
        covers.extend(found.into_iter().map(|r| (index, r)));
    }
    if covers.is_empty() { return false; }
    for r in uncovered_regions(region, covers.iter().map(|(_, r)| *r)) { raster::fill(r, bg); }
    let fg = c.fg.get().unwrap_or(DEFAULT_FG);
    c.paint_fg.set(fg);
    for (index, child) in ordered.into_iter().enumerate() {
        for r in uncovered_regions(region, covers.iter().filter(|(i, _)| *i > index).map(|(_, r)| *r)) {
            win::push_clip(r);
            paint_clip(child, bg, fg, hovered, Some(r));
            win::pop_clip();
        }
    }
    true
}

pub(super) fn repaint_damage(root: &Element, bg: u32, dmg: &damage::Damage) {
    if dmg.rects.is_empty() { return; }
    crate::memtag("paint", || paint_damage(root, bg, dmg));
}

pub(super) fn paint_damage(root: &Element, bg: u32, dmg: &damage::Damage) {
    let mut expanded = {
        #[cfg(feature = "profile")]
        let _profile = crate::profile::Span::new(3);
        let mut expanded = damage::Damage::new();
        for r in &dmg.rects { expanded.add(filter_damage(root, *r)); }
        expanded
    };
    // Defer large repaints to coalesce across multiple passes before present; paint small rects immediately.
    if win::external_active() {
        let large = window_rect().area() / 4;
        expanded.rects.retain(|&r| {
            let owed = r.area() >= large || OWED.get().is_some_and(|owed| owed.covers(r));
            if owed { defer_damage(r); }
            !owed
        });
    }
    paint_rects(root, bg, &expanded.rects);
}

pub(super) fn paint_rects(root: &Element, bg: u32, rects: &[Rect]) {
    for &r in rects { paint_region(root, bg, r); }
    win::blit_regions(rects);
}

pub(crate) fn defer_damage(r: Rect) {
    if r.w <= 0 || r.h <= 0 { return; }
    let all = OWED.get().map_or(r, |owed| owed.union(r));
    OWED.set(Some(all));
    win::blit_regions(&[all]);
}

pub(crate) fn flush_deferred_damage() {
    let Some(owed) = OWED.take() else { return };
    let Some(root) = win::root() else { return };
    let _timed = crate::stats::work::time(crate::stats::work::T_PAINT);
    let r = filter_damage(&root, owed);
    crate::memtag("paint", || paint_rects(&root, root_bg(&root), &[r]));
}

pub(crate) fn repaint_all() {
    stir_kept();
    let (w, h) = win::size();
    repaint_region(Rect { x: 0, y: 0, w, h });
}

pub(crate) fn repaint_rects(rects: &[Rect]) {
    stir_kept();
    let Some(root) = win::root() else { return };
    let mut dmg = damage::Damage::new();
    for rect in rects { dmg.add(*rect); }
    repaint_damage(&root, root_bg(&root), &dmg);
}

pub(super) fn paint_region(root: &Element, bg: u32, r: Rect) {
    #[cfg(feature = "profile")]
    crate::profile::scroll_count(8, r.w.max(0) as u64 * r.h.max(0) as u64);
    #[cfg(test)]
    FROM_ROOT.with(|drawn| drawn.borrow_mut().push(r));
    win::push_clip(r);
    {
        #[cfg(feature = "profile")]
        let _profile = crate::profile::Span::new(4);
        let viewport = window_rect();
        let whole = r == viewport;
        let mut veiled = None;
        if let Some((cover, cover_bg, cover_fg, cover_hovered)) =
            find_opaque_cover(root, r, viewport, bg, DEFAULT_FG, false, false)
        {
            if whole { veiled = paint_veiled(&cover, cover_bg, cover_fg, r); }
            if veiled != Some(true) { paint_clip(&cover, cover_bg, cover_fg, cover_hovered, Some(r)); }
        } else if !paint_covered_root(root, bg, r) {
            raster::fill(r, bg);
            paint_clip(root, bg, DEFAULT_FG, false, Some(r));
        }
        if whole && veiled.is_none() { forget_underlay(); }
    }
    win::pop_clip();
}

pub(super) fn paint(el: &Element, parent_bg: u32, inherited_fg: u32, parent_hovered: bool) {
    paint_clip(el, parent_bg, inherited_fg, parent_hovered, None);
}

// The first layer is on top: painted last. As in CSS an inset one starts inside the border.
pub(super) fn paint_shadows(style: &crate::style::BoxStyle, radius: i32, inset: bool) {
    let shadows = style.shadows.borrow();
    if !shadows.iter().any(|shadow| shadow.inset == inset) { return; }
    let (mut r, mut radius) = (style.rect.get(), radius);
    if inset {
        let all = style.ring.get().map_or(0, |(w, _)| w);
        let side = |side: &crate::style::ColdCell<crate::element::Border>| all.max(side.get().map_or(0, |(w, _)| w));
        let (left, top) = (side(&style.b_left), side(&style.b_top));
        r = Rect { x: r.x + left, y: r.y + top, w: r.w - left - side(&style.b_right), h: r.h - top - side(&style.b_bottom) };
        radius = (radius - all).max(0);
        if r.w <= 0 || r.h <= 0 { return; }
    }
    for shadow in shadows.iter().rev().filter(|shadow| shadow.inset == inset) {
        raster::box_shadow(r, radius, *shadow);
    }
}

pub(super) fn paint_fixed_gradient(r: Rect, gradient: crate::RadialGradient, alpha: f32, radius: i32) {
    let (w, h) = win::size();
    raster::fill_radial(r, Rect { x: 0, y: 0, w, h }, gradient, alpha, radius);
}

pub(super) fn paint_box_with(
    el: &Element,
    s: &crate::style::BoxStyle,
    st: &crate::element::Style,
    parent_bg: u32,
    inherited_fg: u32,
    blur: bool,
) -> (u32, u32) {
    let r = s.rect.get();
    s.parent_bg.set(parent_bg);
    let bg = st.bg.unwrap_or(parent_bg);
    let draw = mix(bg, parent_bg, st.bg_alpha);
    if blur && s.backdrop_blur.get() > 0 {
        raster::backdrop_blur(r, s.backdrop_blur.get(), st.radius);
    }
    paint_shadows(s, st.radius, false);
    if let Some(gradient) = s.background_image.get() {
        if s.background_attachment.get() != crate::style::BackgroundAttachment::Fixed {
            raster::fill_radial(r, r, gradient, st.bg_alpha, st.radius);
        } else {
            paint_fixed_gradient(r, gradient, st.bg_alpha, st.radius);
        }
    } else if st.bg.is_some() && st.bg_alpha > 0.0 {
        if st.bg_alpha < 1.0 {
            raster::fill_rounded_alpha(r, bg, st.bg_alpha, st.radius);
        } else {
            raster::fill_rounded(r, draw, st.radius);
        }
    }
    if let Some(gradient) = s.background_linear.borrow().as_deref() {
        raster::fill_linear(r, gradient, 1.0, st.radius);
    }
    paint_shadows(s, st.radius, true);
    let fg = st.fg.unwrap_or(inherited_fg);
    if let Element::Container(c) = el {
        c.paint_fg.set(fg);
    }
    (if st.bg.is_some() { draw } else { parent_bg }, fg)
}

pub(super) fn paint_borders(el: &Element, hovered: bool) {
    let s = el.box_style().unwrap();
    paint_borders_with(s, &resolved_style_with_focus(el, s, hovered));
}

pub(super) fn paint_borders_with(s: &crate::style::BoxStyle, st: &crate::element::Style) {
    #[cfg(feature = "profile")]
    let _profile = crate::profile::Span::new(12);
    let r = s.rect.get();
    let style = s.border_style.get();
    if let Some((width, color)) = st.ring {
        if style == crate::style::BorderStyle::Solid {
            raster::stroke_rounded(r, color, st.radius, width);
        } else {
            raster::stroke_broken(r, color, st.radius, width, style == crate::style::BorderStyle::Dotted);
        }
    }
    if !s.has_side_borders() {
        return;
    }
    for (border, side) in [
        (s.b_top.get(), 0),
        (s.b_right.get(), 1),
        (s.b_bottom.get(), 2),
        (s.b_left.get(), 3),
    ] {
        if let Some((width, color)) = border {
            let strip = match side {
                0 => Rect { h: width, ..r },
                1 => Rect { x: r.x + r.w - width, w: width, ..r },
                2 => Rect { y: r.y + r.h - width, h: width, ..r },
                _ => Rect { w: width, ..r },
            };
            match style {
                crate::style::BorderStyle::Solid => raster::fill(strip, color),
                broken => raster::fill_broken(strip, color, width, broken == crate::style::BorderStyle::Dotted),
            }
        }
    }
}

pub(super) fn paint_clip(
    el: &Element,
    parent_bg: u32,
    inherited_fg: u32,
    parent_hovered: bool,
    clip: Option<Rect>,
) {
    // What a wrapper holds is culled below, once for both.
    if let Element::Show(n) = el {
        if n.value.get() { paint_clip(&n.inner, parent_bg, inherited_fg, parent_hovered, clip); }
        return;
    }
    if el.hidden() {
        return;
    }
    if let Some(c) = clip {
        if !casts_in(el, c) {
            return;
        }
    }
    match el {
        Element::Reactive(n) => {
            if n.row.get() && paint_row(n, parent_bg, inherited_fg, parent_hovered) {
                return;
            }
            return paint_clip(
                &n.inner.borrow(),
                parent_bg,
                inherited_fg,
                parent_hovered,
                clip,
            )
        }
        _ => {}
    }
    let style = el.box_style().unwrap();
    if style.hover_only.get() && !parent_hovered {
        return;
    }
    let opacity = style.opacity.get().clamp(0.0, 1.0);
    if opacity <= 0.0 { return; }
    let transform = style.transform.get();
    if !transform.is_identity() {
        paint_transformed(el, transform, opacity, parent_bg, inherited_fg);
        return;
    }
    // Release retained layer textures once opacity settles back to 1.0.
    if style.paint_layer.get() && opacity >= 1.0 {
        unwatch_layer(el);
        crate::render::record::with(|record| record.release_layer(id_of(el) as u64));
    }
    if win::backend_retained_layers() && style.paint_layer.get() && opacity < 1.0 {
        if let Some((revision, _)) = kept_layer_key(el, inherited_fg, false) {
            let rect = el.rect();
            let (w, h) = win::size();
            let bounds = win::current_clip(cast_rect(el)).intersect(Rect { x: 0, y: 0, w, h });
            if bounds.w > 0 && bounds.h > 0 {
                let mut hash = crate::idhash::ContentHasher::default();
                (revision, parent_bg, bounds.x - rect.x, bounds.y - rect.y, bounds.w, bounds.h).hash(&mut hash);
                if raster::render_group(Some((id_of(el) as u64, hash.finish())), bounds, opacity, || {
                    paint_uncached(el, parent_bg, inherited_fg, is_hovered(el), Some(bounds));
                }) {
                    return;
                }
            }
        }
    }
    if opacity < 1.0 {
        raster::opacity_group(cast_rect(el), opacity, || {
            paint_uncached(el, parent_bg, inherited_fg, is_hovered(el), clip);
        });
    } else {
        paint_uncached(el, parent_bg, inherited_fg, is_hovered(el), clip);
    }
}

pub(super) fn paint_transformed(el: &Element, transform: crate::Transform, opacity: f32, parent_bg: u32, inherited_fg: u32) {
    // Cannot clip to damage rect before transform; rasterize the full untransformed source bounds.
    let (w, h) = win::size();
    let source = local_cast_rect(el).intersect(Rect { x: 0, y: 0, w, h });
    if source.w <= 0 || source.h <= 0 { return; }
    let dst = transform.map(el.rect(), source);
    let hovered = is_hovered(el);
    let draw = || paint_uncached(el, parent_bg, inherited_fg, hovered, Some(source));
    let blur = el.box_style().unwrap().backdrop_blur.get();
    if win::backend_retained_layers() && el.box_style().unwrap().paint_layer.get() {
        if let Some((revision, _)) = kept_layer_key(el, inherited_fg, blur > 0) {
            let rect = el.rect();
            let mut hash = crate::idhash::ContentHasher::default();
            (revision, parent_bg, source.x - rect.x, source.y - rect.y, source.w, source.h).hash(&mut hash);
            let key = Some((id_of(el) as u64, hash.finish()));
            if blur == 0 {
                if raster::transformed_group(key, source, dst, opacity, &draw) { return; }
            } else {
                // Re-sample backdrop blur live each frame while reusing the cached foreground layer.
                let kept = || paint_uncached_with(el, parent_bg, inherited_fg, hovered, Some(source), false);
                raster::transformed_group(None, source, dst, opacity, || {
                    raster::backdrop_blur(rect, blur, resolved_style(el.box_style().unwrap(), hovered).radius);
                    if !raster::render_group(key, source, 1.0, kept) { kept(); }
                });
                return;
            }
        }
    }
    raster::transformed_group(None, source, dst, opacity, &draw);
}

/// Splits `c` into fading edge strips and an unfaded center so only the strips pay for offscreen groups.
pub(super) fn paint_faded(c: &ContainerNode, clip: Rect, draw: &dyn Fn(Rect)) {
    let Some(fade) = c.edge_fade.borrow().as_deref().copied() else { return draw(clip) };
    let [top, right, bottom, left] = fades(c);
    let r = c.rect.get();
    let runs = |from: i32, len: i32, near: i32, far: i32| {
        let (near_end, far_start) = (from + near, from + len - far);
        let runs = if near_end >= far_start {
            [(from, len, near > 0 || far > 0), (from, 0, false), (from, 0, false)]
        } else {
            [(from, near, true), (near_end, far_start - near_end, false), (far_start, far, true)]
        };
        runs.into_iter().filter(|run| run.1 > 0)
    };
    let alpha = |from: i32, len: i32, near: i32, far: i32| {
        move |at: i32| fade.alpha(at - from, near) * fade.alpha(from + len - 1 - at, far)
    };
    let part_of = |part: Rect, draw: &dyn Fn(Rect)| {
        let part = part.intersect(clip);
        if part.w <= 0 || part.h <= 0 { return; }
        win::with_raster_clip(part, || draw(part));
    };
    for (y, h, fading) in runs(r.y, r.h, top, bottom) {
        let columns = |row: Rect| {
            for (x, w, fading) in runs(r.x, r.w, left, right) {
                part_of(Rect { x, w, ..row }.intersect(row), &|part| {
                    if fading { raster::ramped_group(part, false, &alpha(r.x, r.w, left, right), || draw(part)); } else { draw(part) }
                });
            }
        };
        part_of(Rect { y, h, ..r }, &|row| {
            if fading { raster::ramped_group(row, true, &alpha(r.y, r.h, top, bottom), || columns(row)); } else { columns(row) }
        });
    }
}

pub(super) fn paint_uncached(el: &Element, parent_bg: u32, inherited_fg: u32, hovered: bool, clip: Option<Rect>) {
    paint_uncached_with(el, parent_bg, inherited_fg, hovered, clip, true);
}

pub(super) fn paint_uncached_with(el: &Element, parent_bg: u32, inherited_fg: u32, hovered: bool, clip: Option<Rect>, blur: bool) {
    crate::stats::work::add(crate::stats::work::PAINTED, 1);
    let style = el.box_style().unwrap();
    style.parent_bg.set(parent_bg);
    let st = resolved_style_with_focus(el, style, hovered);
    let (bg, fg) = paint_box_with(el, style, &st, parent_bg, inherited_fg, blur);
    let draw_content = || match el {
        Element::Container(c) => {
            let r = c.rect.get();
            let scroll_clip = c.clips();
            if scroll_clip {
                win::push_clip(r);
            }
            let child_clip = if scroll_clip {
                Some(clip.map(|v| v.intersect(r)).unwrap_or(r))
            } else {
                clip
            };
            let children = c.children.borrow();
            let draw_children = |clip: Option<Rect>| {
                let range = clip.map(|clip| child_range(c, &children, clip)).unwrap_or(0..children.len());
                for child in stacked_run(c, &children, range) {
                    paint_clip(child, bg, fg, hovered, clip);
                }
            };
            match child_clip.filter(|_| c.edge_fade.borrow().is_some()) {
                Some(clip) => paint_faded(c, clip, &|part| draw_children(Some(part))),
                None => draw_children(child_clip),
            }
            if scroll_clip {
                win::pop_clip();
            }
            paint_scrollbar(c, bg);
        }
        Element::Leaf(leaf) => {
            leaf.state.paint(&leaf.box_, crate::look::or(fg, crate::look::on(bg).ink));
            crate::find::paint_over(leaf);
        }
        _ => unreachable!(),
    };
    let finds = crate::find::enter(el);
    if matches!(el, Element::Container(c) if !c.overflow_hidden.get()) {
        draw_content();
    } else {
        raster::rounded_clip(el.rect(), st.radius, draw_content);
    }
    if finds { crate::find::leave(); }
    paint_borders_with(style, &st);
}