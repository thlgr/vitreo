use crate::element::Rect;
use crate::render::{self, Op};
use crate::style::{LinearGradient, RadialGradient};
use crate::win;

fn record_fill(rect: Rect, radius: i32, rgb: u32, alpha: f32) {
    record_op(
        rect,
        Op::Fill {
            rect: render_rect(rect),
            radius: radius.max(0) as f32,
            color: render_color(rgb, alpha),
        },
    );
}

fn record_op(bounds: Rect, op: Op) {
    render::record::with(|record| record.emit_op(bounds, op));
}

pub(crate) fn render_rect(rect: Rect) -> render::Rect {
    render::Rect {
        x: rect.x as f32,
        y: rect.y as f32,
        w: rect.w as f32,
        h: rect.h as f32,
    }
}

pub(crate) fn render_color(rgb: u32, alpha: f32) -> render::Color {
    let alpha = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    let channel = |n: u32| ((((rgb >> n) & 255) * alpha as u32 + 127) / 255) as u8;
    [channel(16), channel(8), channel(0), alpha]
}

pub fn fill(r: Rect, color: u32) {
    record_fill(r, 0, color, 1.0);
}

pub fn fill_rounded(r: Rect, color: u32, radius: i32) {
    record_fill(r, radius, color, 1.0);
}

pub fn fill_alpha(r: Rect, color: u32, alpha: f32) {
    record_fill(r, 0, color, alpha);
}

pub fn fill_rounded_alpha(r: Rect, color: u32, alpha: f32, radius: i32) {
    record_fill(r, radius, color, alpha);
}

/// Sub-rect of `r` inside the gradient's flat inner stop, safe to scroll vertically.
pub(crate) fn flat_gradient_columns(r: Rect, area: Rect, style: RadialGradient) -> Option<Rect> {
    if area.w <= 0
        || area.h <= 0
        || r.w <= 0
        || r.h <= 0
        || r.x < area.x
        || r.y < area.y
        || r.x + r.w > area.x + area.w
        || r.y + r.h > area.y + area.h
    {
        return None;
    }
    if style.inner == style.outer {
        return Some(r);
    }
    let stop = style.start.min(style.end);
    if !stop.is_finite() || stop <= 0.0 {
        return None;
    }
    let normalized_y = |y: f32| (2.0 * (y - area.y as f32) / area.h as f32 - 1.0).abs();
    let y = normalized_y(r.y as f32 + 0.5).max(normalized_y((r.y + r.h) as f32 - 0.5));
    let remaining = 2.0 * stop * stop - y * y;
    if remaining <= 0.0 {
        return None;
    }
    let half_width = area.w as f32 * remaining.sqrt() * 0.5;
    let center = area.x as f32 + area.w as f32 * 0.5;
    let left = ((center - half_width).ceil() as i32).max(r.x);
    let right = ((center + half_width).floor() as i32).min(r.x + r.w);
    (right - left >= (r.w / 4).max(1)).then_some(Rect {
        x: left,
        w: right - left,
        ..r
    })
}

pub fn fill_radial(r: Rect, area: Rect, style: RadialGradient, alpha: f32, radius: i32) {
    if alpha <= 0.0 || area.w <= 0 || area.h <= 0 {
        return;
    }
    let mut stops = [
        (style.start, render_color(style.inner, alpha)),
        (style.end, render_color(style.outer, alpha)),
    ];
    if style.start > style.end {
        stops.swap(0, 1);
    }
    win::with_raster_clip(area, || {
        render::record::with(|record| {
            record.emit_radial(r, render_rect(r), render_rect(area), radius.max(0) as f32, &stops);
        });
    });
}

/// Multi-stop radial gradient clipped to the rounded rectangle `r`, without clipping `r` to `area`.
/// `area` is `[x, y, w, h]` in layout coordinates; distance is `1.0` at the corners of `area`.
/// Stops are `(position, rgb, alpha)` and must be finite and ordered by position.
pub fn fill_radial_stops(r: Rect, area: [f32; 4], radius: f32, stops: &[(f32, u32, f32)]) {
    if stops.is_empty() || r.w <= 0 || r.h <= 0 || area[2] <= 0.0 || area[3] <= 0.0 {
        return;
    }
    let area = render::Rect { x: area[0], y: area[1], w: area[2], h: area[3] };
    let radius = radius.max(0.0);
    if stops.len() <= 8 {
        let mut buf = [(0.0f32, [0u8; 4]); 8];
        for (dst, &(pos, rgb, alpha)) in buf.iter_mut().zip(stops.iter()) {
            *dst = (pos, render_color(rgb, alpha));
        }
        render::record::with(|record| {
            record.emit_radial(r, render_rect(r), area, radius, &buf[..stops.len()]);
        });
    } else {
        let converted: Vec<(f32, render::Color)> = stops
            .iter()
            .map(|&(pos, rgb, alpha)| (pos, render_color(rgb, alpha)))
            .collect();
        render::record::with(|record| {
            record.emit_radial(r, render_rect(r), area, radius, &converted);
        });
    }
}

pub(crate) fn linear_runs(style: &LinearGradient, w: i32, h: i32) -> Vec<(Rect, u32, u8)> {
    let (dx, dy) = style.direction();
    // Along one axis every row (or column) is the same: one strip each instead of a row of runs.
    let (rows, row_h) = if dy == 0.0 { (1, h) } else { (h, 1) };
    let mut runs = Vec::new();
    for y in 0..rows {
        let mut x = 0;
        while x < w {
            let color = style.sample(w, h, x, y);
            let end = if dx == 0.0 { w } else { (x + 1..w).find(|&at| style.sample(w, h, at, y) != color).unwrap_or(w) };
            if color.1 > 0 {
                runs.push((Rect { x, y, w: end - x, h: row_h }, color.0, color.1));
            }
            x = end;
        }
    }
    runs
}

pub fn fill_linear(r: Rect, style: &LinearGradient, alpha: f32, radius: i32) {
    if alpha <= 0.0 || r.w <= 0 || r.h <= 0 {
        return;
    }
    let (w, h) = style.tile.map_or((r.w, r.h), |(w, h)| (w.max(1), h.max(1)));
    let runs = linear_runs(style, w, h);
    rounded_clip(r, radius, || {
        for top in (0..r.h).step_by(h as usize) {
            for left in (0..r.w).step_by(w as usize) {
                for &(run, color, run_alpha) in &runs {
                    let at = Rect { x: r.x + left + run.x, y: r.y + top + run.y, ..run }.intersect(r);
                    if at.w > 0 && at.h > 0 {
                        fill_alpha(at, color, run_alpha as f32 / 255.0 * alpha);
                    }
                }
            }
        }
    });
}

/// How far past its shape a shadow or a blur of this size reaches; none at all without one.
pub fn blur_support(blur: i32) -> i32 {
    if blur <= 0 { return 0; }
    ((blur as f32 * 0.56).round() as i32).max(1) * 3
}

pub(crate) fn subtract_rect(rect: Rect, painted: Rect, out: &mut Vec<Rect>) {
    rect.difference(painted, |piece| out.push(piece));
}

pub fn backdrop_blur(rect: Rect, blur: i32, radius: i32) {
    if blur > 0 {
        record_op(
            rect,
            Op::Backdrop {
                rect: render_rect(rect),
                radius: radius.max(0) as f32,
                blur: blur as f32,
            },
        );
    }
}

pub fn fill_shadow(rect: Rect, color: u32, alpha: f32, blur: i32, radius: i32, dx: i32, dy: i32) {
    box_shadow(rect, radius, crate::style::Shadow::new(color, alpha, blur, dx, dy));
}

/// One shadow of a box of this radius at `rect`: outside of it, or inside when `inset`.
pub fn box_shadow(rect: Rect, radius: i32, shadow: crate::style::Shadow) {
    if shadow.alpha <= 0.0 { return; }
    let bounds = if shadow.inset {
        rect
    } else {
        let shape = Rect { x: rect.x + shadow.x, y: rect.y + shadow.y, ..rect }.inflate(shadow.spread);
        if shape.w <= 0 || shape.h <= 0 { return; }
        shape.inflate(blur_support(shadow.blur))
    };
    record_op(
        bounds,
        Op::Shadow {
            rect: render_rect(rect),
            radius: radius.max(0) as f32,
            offset: [shadow.x as f32, shadow.y as f32],
            blur: shadow.blur.max(0) as f32,
            spread: shadow.spread as f32,
            inset: shadow.inset,
            color: render_color(shadow.color, shadow.alpha),
        },
    );
}

/// The shape a box's shadow is blurred from, and its radius: the box moved and grown by the
/// spread, or for an inset one the hole left inside, which may be empty.
pub fn shadow_shape(rect: Rect, radius: i32, offset: [i32; 2], spread: i32, inset: bool) -> (Rect, i32) {
    let grow = if inset { -spread } else { spread };
    let shape = Rect { x: rect.x + offset[0], y: rect.y + offset[1], ..rect }.inflate(grow);
    let shape = Rect { w: shape.w.max(0), h: shape.h.max(0), ..shape };
    // A square corner stays square however far the shadow spreads.
    let radius = if radius > 0 { (radius + grow).max(0).min(shape.w / 2).min(shape.h / 2) } else { 0 };
    (shape, radius)
}

pub fn fill_wedge(r: Rect, a0: f32, a1: f32, color: u32) {
    record_op(
        r,
        Op::Wedge {
            rect: render_rect(r),
            start_rad: a0,
            end_rad: a1,
            color: render_color(color, 1.0),
        },
    );
}

pub fn stroke_rounded(rect: Rect, color: u32, radius: i32, width: i32) {
    stroke_rounded_alpha(rect, color, 1.0, radius, width);
}

pub fn stroke_rounded_alpha(rect: Rect, color: u32, alpha: f32, radius: i32, width: i32) {
    if width > 0 && alpha > 0.0 {
        record_op(
            rect,
            Op::Stroke {
                rect: render_rect(rect),
                radius: radius.max(0) as f32,
                width: width as f32,
                color: render_color(color, alpha),
            },
        );
    }
}

/// Dash `(offset, len)` runs along `len`, adjusting gaps so dashes meet both ends.
pub(crate) fn dash_runs(len: i32, on: i32, off: i32) -> impl Iterator<Item = (i32, i32)> {
    let (count, run, step) = if len <= 0 {
        (0, 0, 0.0)
    } else if len <= on {
        (1, len, 0.0)
    } else {
        let n = (((len + off) as f32 / (on + off) as f32).round() as i32).max(2);
        let gap = (len - n * on) as f32 / (n - 1) as f32;
        (n, on, on as f32 + gap)
    };
    (0..count).map(move |i| ((i as f32 * step).round() as i32, run))
}

/// A dash and the gap after it, as Chromium draws them.
fn dash_of(width: i32, dotted: bool) -> (i32, i32) {
    match (dotted, width) {
        (true, _) => (width, width),
        (false, ..3) => (3 * width, 2 * width),
        (false, _) => (2 * width, width),
    }
}

/// The boxes that hold the dashes of a corner of `radius`, from its centre: `(along x, along y)`,
/// each `(from, to)` going away from it. The arc begins and ends in a gap.
fn corner_dashes(radius: i32, width: i32, dotted: bool) -> Vec<((i32, i32), (i32, i32))> {
    let (on, off) = dash_of(width, dotted);
    let (outer, inner) = (radius as f32, (radius - width) as f32);
    let arc = (outer + inner) / 2.0 * std::f32::consts::FRAC_PI_2;
    let n = (((arc - off as f32) / (on + off) as f32).round() as i32).max(1);
    let gap = ((arc - (n * on) as f32) / (n + 1) as f32).max(0.0);
    let span = |a: f32, b: f32| {
        let from = a.round() as i32;
        (from, (b.round() as i32).max(from + 1))
    };
    (0..n)
        .map(|i| {
            let from = gap + i as f32 * (on as f32 + gap);
            let to = (from + on as f32).min(arc);
            let (a, b) = (from / arc * std::f32::consts::FRAC_PI_2, to / arc * std::f32::consts::FRAC_PI_2);
            (span(inner * a.sin(), outer * b.sin()), span(inner * b.cos(), outer * a.cos()))
        })
        .collect()
}

/// A dashed or dotted straight border strip (horizontal when wider than tall).
pub fn fill_broken(strip: Rect, color: u32, width: i32, dotted: bool) {
    let (on, off) = dash_of(width, dotted);
    let horizontal = strip.w >= strip.h;
    let len = if horizontal { strip.w } else { strip.h };
    for (at, run) in dash_runs(len, on, off) {
        let dash = if horizontal {
            Rect { x: strip.x + at, w: run, ..strip }
        } else {
            Rect { y: strip.y + at, h: run, ..strip }
        };
        fill(dash, color);
    }
}

/// A dashed or dotted ring: its straight edges and the arcs between them broken into dashes.
pub fn stroke_broken(rect: Rect, color: u32, radius: i32, width: i32, dotted: bool) {
    if width <= 0 {
        return;
    }
    let corner = radius.max(width).min(rect.w / 2).min(rect.h / 2);
    if radius > 0 {
        let (left, right) = (rect.x + corner, rect.x + rect.w - corner);
        let (top, bottom) = (rect.y + corner, rect.y + rect.h - corner);
        for ((x0, x1), (y0, y1)) in corner_dashes(corner, width, dotted) {
            for x in [left - x1, right + x0] {
                for y in [top - y1, bottom + y0] {
                    win::push_clip(Rect { x, y, w: x1 - x0, h: y1 - y0 });
                    stroke_rounded(rect, color, radius, width);
                    win::pop_clip();
                }
            }
        }
    }
    let inner = if radius > 0 { corner } else { 0 };
    let (w, h) = (rect.w - 2 * inner, rect.h - 2 * inner);
    fill_broken(Rect { x: rect.x + inner, y: rect.y, w, h: width }, color, width, dotted);
    fill_broken(Rect { x: rect.x + inner, y: rect.y + rect.h - width, w, h: width }, color, width, dotted);
    fill_broken(Rect { x: rect.x, y: rect.y + inner, w: width, h }, color, width, dotted);
    fill_broken(Rect { x: rect.x + rect.w - width, y: rect.y + inner, w: width, h }, color, width, dotted);
}

pub fn with_rounded_clip(rect: Rect, radius: i32, draw: impl FnOnce()) {
    rounded_clip(rect, radius, draw);
}

pub(crate) fn rounded_clip(rect: Rect, radius: i32, draw: impl FnOnce()) {
    render::record::with(|record| record.push_clip(rect, radius));
    win::with_raster_clip(rect, draw);
    render::record::with(|record| record.pop_clip());
}

pub(crate) fn render_group(key: Option<(u64, u64)>, bounds: Rect, opacity: f32, draw: impl FnOnce()) -> bool {
    group(key, bounds, None, opacity, [0, 0, 0, 0], draw)
}

/// Cached layer cleared to opaque `bg` so subpixel text renders correctly; `false` on OOM.
pub(crate) fn opaque_group(key: (u64, u64), bounds: Rect, bg: u32, draw: impl FnOnce()) -> bool {
    group(Some(key), bounds, None, 1.0, render_color(bg, 1.0), draw)
}

/// Renders `band` offscreen and composites 1px strips with per-coordinate `alpha`.
pub(crate) fn ramped_group(band: Rect, rows: bool, alpha: &dyn Fn(i32) -> f32, draw: impl FnOnce()) {
    let bounds = win::current_clip(band).intersect(crate::engine::window_rect());
    if bounds.w <= 0 || bounds.h <= 0 { return; }
    match begin_group(None, bounds, None, 1.0, [0, 0, 0, 0]) {
        Ok(true) => {
            win::with_raster_clip(bounds, draw);
            if let Some(Err(error)) = render::record::with(|record| record.end_ramped_group(rows, alpha)) {
                win::backend_paint_error(error);
            }
        }
        Ok(false) => {}
        Err(error) => win::backend_paint_error(error),
    }
}

/// Renders `source` offscreen (unclipped by outer damage) and composites to `dst` (`[x0, y0, x1, y1]`).
pub(crate) fn transformed_group(key: Option<(u64, u64)>, source: Rect, dst: [f32; 4], opacity: f32, draw: impl FnOnce()) -> bool {
    let [x0, y0, x1, y1] = dst;
    let dst = render::Rect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 };
    group(key, source, Some(dst), opacity, [0, 0, 0, 0], draw)
}

/// In the browser there is no record: what is in the group goes nowhere, as all that is painted.
fn begin_group(key: Option<(u64, u64)>, bounds: Rect, dst: Option<render::Rect>, opacity: f32, clear: render::Color) -> Result<bool, render::Error> {
    render::record::with(|record| record.begin_group(key, bounds, dst, opacity, clear)).unwrap_or(Ok(true))
}

fn group(key: Option<(u64, u64)>, bounds: Rect, dst: Option<render::Rect>, opacity: f32, clear: render::Color, draw: impl FnOnce()) -> bool {
    match begin_group(key, bounds, dst, opacity, clear) {
        Ok(true) => {
            if dst.is_some() { win::with_isolated_clip(bounds, draw) } else { win::with_raster_clip(bounds, draw) }
            if let Some(Err(error)) = render::record::with(|record| record.end_group()) {
                win::backend_paint_error(error);
            }
        }
        Ok(false) => {}
        Err(render::Error::OutOfMemory) if key.is_some() => return false,
        Err(error) => win::backend_paint_error(error),
    }
    true
}

pub(crate) fn opacity_group(rect: Rect, opacity: f32, draw: impl FnOnce()) {
    let (w, h) = win::size();
    let bounds = win::current_clip(rect).intersect(Rect { x: 0, y: 0, w, h });
    if bounds.w <= 0 || bounds.h <= 0 {
        return;
    }
    render_group(None, bounds, opacity, draw);
}

#[cfg(test)]
mod dash_tests {
    use super::dash_runs;

    #[test]
    fn dashes_start_and_end_on_the_edge_ends() {
        let runs: Vec<_> = dash_runs(100, 3, 3).collect();
        assert_eq!(runs.first(), Some(&(0, 3)));
        let (at, on) = *runs.last().unwrap();
        assert_eq!(at + on, 100);
        assert_eq!(runs.len(), 17);
        assert!(runs.windows(2).all(|w| w[1].0 - w[0].0 >= 5 && w[1].0 - w[0].0 <= 7));
        assert_eq!(dash_runs(2, 3, 3).collect::<Vec<_>>(), vec![(0, 2)]);
        assert!(dash_runs(0, 3, 3).next().is_none());
    }

    #[test]
    fn a_corner_holds_as_many_dashes_as_fit_between_two_gaps() {
        assert_eq!(super::corner_dashes(6, 1, false).len(), 1);
        let two = super::corner_dashes(8, 1, false);
        assert_eq!(two.len(), 2);
        let ((_, x_end), (y_start, _)) = two[0];
        let ((x_next, _), (_, y_next)) = two[1];
        assert!(x_end <= x_next && y_next <= y_start, "{two:?}");
        assert!(two.iter().all(|((_, x), (_, y))| *x <= 8 && *y <= 8));
    }
}

#[cfg(test)]
mod gradient_tests {
    use super::*;

    /// T3's usage bar: `repeating-linear-gradient(135deg, transparent 0 1px, c 1px 2px, transparent 2px 50%)`
    /// on a 7px tile is one slanted line a pixel wide that goes on from tile to tile.
    #[test]
    fn a_repeating_slanted_gradient_on_a_tile_is_a_whole_pixel_hatch() {
        use crate::style::ColorStop as S;
        let c = 0x336699;
        let hatch = LinearGradient::new(135.0, &[
            S::px(c, 0.0, 0.0), S::px(c, 0.0, 1.0), S::px(c, 1.0, 1.0), S::px(c, 1.0, 2.0),
            S::px(c, 0.0, 2.0), S::part(c, 0.0, 0.5),
        ]).repeating().tile(7, 7);
        for y in 0..7 {
            for x in 0..7 {
                let want = if (x + y) % 7 == 1 { (c, 255) } else { (0, 0) };
                assert_eq!(hatch.sample(7, 7, x, y), want, "pixel {x},{y}");
            }
        }
        let lit: i32 = linear_runs(&hatch, 7, 7).iter().map(|run| run.0.w * run.0.h).sum();
        assert_eq!(lit, 7);
    }

    #[test]
    fn a_gradient_along_one_axis_is_one_strip_per_step() {
        use crate::style::ColorStop as S;
        let across = LinearGradient::new(90.0, &[S::part(0x000000, 1.0, 0.0), S::part(0xffffff, 1.0, 1.0)]);
        let runs = linear_runs(&across, 4, 30);
        assert_eq!(runs.len(), 4);
        assert!(runs.iter().all(|run| run.0.h == 30 && run.0.w == 1));
        assert_eq!((runs[0].1, runs[3].1), (0x202020, 0xdfdfdf));
        let down = LinearGradient::new(180.0, &[S::part(0xff0000, 0.0, 0.0), S::part(0xff0000, 1.0, 1.0)]);
        let runs = linear_runs(&down, 50, 2);
        assert_eq!(runs.len(), 2);
        assert_eq!((runs[0].0, runs[0].1, runs[0].2), (Rect { x: 0, y: 0, w: 50, h: 1 }, 0xff0000, 64));
    }

    #[test]
    fn gradient_scroll_copies_only_columns_that_stay_inside_the_flat_stop() {
        let area = Rect {
            x: 0,
            y: 0,
            w: 1280,
            h: 900,
        };
        let r = Rect {
            x: 300,
            y: 90,
            w: 980,
            h: 750,
        };
        let style = RadialGradient {
            inner: 0xeff4f9,
            outer: 0xf3f3f3,
            start: 0.75,
            end: 1.0,
        };
        let copy = flat_gradient_columns(r, area, style).expect("constant Mica columns");
        assert!(copy.w >= r.w * 2 / 3 && copy.w < r.w);
        for y in [copy.y, copy.y + copy.h - 1] {
            for x in [copy.x, copy.x + copy.w - 1] {
                let x = 2.0 * (x as f32 + 0.5) / area.w as f32 - 1.0;
                let y = 2.0 * (y as f32 + 0.5) / area.h as f32 - 1.0;
                assert!((0.5 * (x * x + y * y)).sqrt() < style.start);
            }
        }
    }
}

#[cfg(test)]
mod group_tests {
    use super::*;

    #[test]
    fn with_no_renderer_a_group_draws_into_nothing() {
        let (at, drawn) = (Rect { x: 0, y: 0, w: 20, h: 20 }, std::cell::Cell::new(0));
        let draw = || drawn.set(drawn.get() + 1);
        assert!(transformed_group(None, at, [12.0, 0.0, 32.0, 20.0], 1.0, draw));
        assert!(render_group(None, at, 0.5, draw));
        ramped_group(at, true, &|_| 0.5, draw);
        assert_eq!(drawn.get(), 3);
    }
}
