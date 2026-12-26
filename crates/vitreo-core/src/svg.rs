//! Icons and pictures given as a whole `<svg>` tag or as SVG paths of one color, drawn crisp at any
//! scale and turned by CSS `rotate`.

mod tag;

use std::any::Any;
use std::borrow::Cow;
use std::cell::Cell;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use crate::element::Element;
use crate::leaf::{leaf, Leaf};
use crate::style::BoxStyle;
use crate::Rect;

use tag::Drawing;

/// SVG `fill-rule`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FillRule {
    NonZero,
    EvenOdd,
}

/// An SVG picture: a whole tag ([`Svg::tag`], or a `&'static str` or `String` where one is taken),
/// or paths in the current color.
#[derive(Clone, Debug)]
pub struct Svg(Source);

#[derive(Clone, Debug)]
enum Source {
    Tag(Cow<'static, str>),
    Paths { view: [f32; 4], stroke: Option<f32>, fill: Option<FillRule>, paths: &'static [&'static str] },
}

impl From<&'static str> for Svg {
    fn from(markup: &'static str) -> Self {
        Self::tag(markup)
    }
}

impl From<String> for Svg {
    fn from(markup: String) -> Self {
        Self(Source::Tag(Cow::Owned(markup)))
    }
}

/// A turned picture is drawn and cached per this many degrees.
const TURN_STEP: f32 = 5.0;

impl Svg {
    /// A whole tag, `"<svg ...>...</svg>"`. It keeps the colors it names; `currentColor`, and all of
    /// a picture that names none, is drawn in the current one.
    pub const fn tag(markup: &'static str) -> Self {
        Self(Source::Tag(Cow::Borrowed(markup)))
    }

    /// Paths (each the `d` of a `<path>`) in the units of `view`, the `viewBox`: min-x, min-y,
    /// width, height.
    pub const fn filled(view: [f32; 4], rule: FillRule, paths: &'static [&'static str]) -> Self {
        Self(Source::Paths { view, stroke: None, fill: Some(rule), paths })
    }

    /// The same drawn as lines `width` units wide, with round caps and joins.
    pub const fn stroked(view: [f32; 4], width: f32, paths: &'static [&'static str]) -> Self {
        Self(Source::Paths { view, stroke: Some(width), fill: None, paths })
    }

    /// Draws it in `rect`, for a widget's `paint`; as an element it is [`svg`].
    #[track_caller]
    pub fn draw(&self, rect: Rect, color: u32) {
        Icon::new(self.clone()).draw(rect, color, 0);
    }

    /// How much of each pixel of a `w` by `h` picture it covers, 0 to 1, turned clockwise by
    /// `degrees` about the middle.
    #[track_caller]
    pub fn coverage(&self, w: u32, h: u32, degrees: f32) -> Vec<f32> {
        match &self.0 {
            Source::Tag(markup) => drawing_of(markup).paint(w, h, degrees, 0).into_iter().map(|[.., alpha]| alpha).collect(),
            Source::Paths { view, stroke, fill, paths } => coverage(*view, *stroke, *fill, paths, w, h, degrees),
        }
    }
}

#[track_caller]
fn drawing_of(markup: &str) -> Drawing {
    Drawing::read(markup).unwrap_or_else(|| {
        let start: String = markup.trim().chars().take(60).collect();
        panic!("not a whole <svg> tag: {start:?}")
    })
}

/// A picture ready to draw.
pub(crate) struct Icon {
    picture: Svg,
    /// Of a tag, read once.
    drawing: Option<Drawing>,
    /// The same for the same picture: paths are told by where their text is.
    pub(crate) identity: u64,
}

impl Icon {
    #[track_caller]
    pub(crate) fn new(picture: Svg) -> Self {
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        let drawing = match &picture.0 {
            Source::Tag(markup) => {
                markup.hash(&mut hash);
                Some(drawing_of(markup))
            }
            Source::Paths { view, stroke, fill, paths } => {
                (view.map(f32::to_bits), stroke.map(f32::to_bits), fill).hash(&mut hash);
                paths.iter().for_each(|path| (path.as_ptr() as usize, path.len()).hash(&mut hash));
                None
            }
        };
        Self { picture, drawing, identity: hash.finish() }
    }

    pub(crate) fn draw(&self, rect: Rect, color: u32, turn: u16) {
        let (w, h) = (crate::win::screen_px(rect.w), crate::win::screen_px(rect.h));
        if w <= 0 || h <= 0 {
            return;
        }
        // What has colors of its own is drawn in them, and again for another current color.
        let own = self.drawing.as_ref().filter(|drawing| !drawing.tinted);
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        (self.identity, w, h, turn, own.map(|_| color)).hash(&mut hash);
        let (w, h, degrees) = (w as u32, h as u32, turn as f32 * TURN_STEP);
        crate::win::draw_cached_image(hash.finish(), rect, own.is_none().then_some(color), 0.0, || {
            let byte = |part: f32| (part * 255.0).round() as u32;
            let pixels = match (own, &self.drawing) {
                (Some(own), _) => {
                    let pixels = own.paint(w, h, degrees, color).into_iter();
                    pixels.map(|[r, g, b, a]| byte(a) << 24 | byte(r) << 16 | byte(g) << 8 | byte(b)).collect()
                }
                (None, Some(tinted)) => tinted.paint(w, h, degrees, 0).into_iter().map(|[.., a]| byte(a) * 0x0101_0101).collect(),
                (None, None) => self.picture.coverage(w, h, degrees).into_iter().map(|a| byte(a) * 0x0101_0101).collect(),
            };
            Some(([w, h], Arc::new(pixels)))
        });
    }
}

/// Paths of one color as [`Svg::coverage`] tells it.
fn coverage(view: [f32; 4], stroke: Option<f32>, rule: Option<FillRule>, paths: &[&str], w: u32, h: u32, degrees: f32) -> Vec<f32> {
    let (cw, ch) = (w * SS, h * SS);
    let [vx, vy, vw, vh] = view;
    // `preserveAspectRatio="xMidYMid meet"`
    let scale = (cw as f32 / vw).min(ch as f32 / vh);
    let (ox, oy) = ((cw as f32 - vw * scale) / 2.0, (ch as f32 - vh * scale) / 2.0);
    let (sin, cos) = degrees.to_radians().sin_cos();
    let (mx, my) = (cw as f32 / 2.0, ch as f32 / 2.0);
    let to_canvas = |(x, y): (f32, f32)| {
        let (x, y) = ((x - vx) * scale + ox - mx, (y - vy) * scale + oy - my);
        (mx + x * cos - y * sin, my + x * sin + y * cos)
    };
    // Flatten finely enough that chords stay well under a supersample of the curve.
    let tolerance = 0.2 / scale;
    let subpaths: Vec<Subpath> = paths
        .iter()
        .flat_map(|d| flatten(d, tolerance))
        .map(|sp| Subpath { points: sp.points.into_iter().map(to_canvas).collect(), closed: sp.closed })
        .collect();
    let mut cover = vec![0.0f32; (cw * ch) as usize];
    if let Some(rule) = rule {
        fill(&mut cover, cw, ch, &subpaths, rule == FillRule::EvenOdd);
    }
    if let Some(width) = stroke {
        for segment in subpaths.iter().flat_map(|sp| sp.segments()) {
            stroke_capsule(&mut cover, cw, ch, segment, width * scale / 2.0);
        }
    }
    downsample(&cover, w, h)
}

pub(crate) struct SvgNode {
    icon: Icon,
    size: (i32, i32),
    /// Clockwise turn in `TURN_STEP`s.
    turn: Cell<u16>,
}

impl SvgNode {
    pub(crate) fn turn_to(&self, degrees: f32) {
        let steps = (360.0 / TURN_STEP) as i32;
        self.turn.set(((degrees / TURN_STEP).round() as i32).rem_euclid(steps) as u16);
    }
}

impl Leaf for SvgNode {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn natural_width(&self, box_: &BoxStyle) -> i32 {
        self.size.0 + box_.pad_h()
    }

    fn layout_height(&self, box_: &BoxStyle, _width: i32, _offered_h: Option<i32>) -> i32 {
        self.size.1 + box_.pad_v()
    }

    fn fingerprint(&self, hash: &mut dyn Hasher) -> bool {
        hash.write_u64(self.icon.identity);
        hash.write_i32(self.size.0);
        hash.write_i32(self.size.1);
        hash.write_u16(self.turn.get());
        true
    }

    fn paint(&self, box_: &BoxStyle, fg: u32) {
        let rect = box_.content_rect();
        if rect.w <= 0 || rect.h <= 0 {
            return;
        }
        let (w, h) = self.size;
        let at = Rect { x: rect.x + (rect.w - w) / 2, y: rect.y + (rect.h - h) / 2, w, h };
        self.icon.draw(at, fg, self.turn.get());
    }
}

/// `picture`, a `"<svg ...>...</svg>"` or an [`Svg`], `w` by `h` px. What has no color of its own
/// takes the inherited `.color(...)`; `.rotate(...)` turns it. Panics on text that is no whole tag.
#[track_caller]
pub fn svg(picture: impl Into<Svg>, w: i32, h: i32) -> Element {
    leaf(SvgNode { icon: Icon::new(picture.into()), size: (w, h), turn: Cell::new(0) })
}

/// The lines of an SVG path in its own units, curves cut finely enough to stay within
/// `tolerance`: the points of each subpath and whether it is closed.
pub fn path_points(d: &str, tolerance: f32) -> Vec<(Vec<(f32, f32)>, bool)> {
    flatten(d, tolerance).into_iter().map(|sp| (sp.points, sp.closed)).collect()
}

/// Per-axis supersampling; the box-filtered result approximates exact area coverage.
const SS: u32 = 4;

struct Subpath {
    points: Vec<(f32, f32)>,
    closed: bool,
}

impl Subpath {
    fn segments(&self) -> impl Iterator<Item = ((f32, f32), (f32, f32))> + '_ {
        let closing = match (self.closed, self.points.first(), self.points.last()) {
            (true, Some(&first), Some(&last)) => Some((last, first)),
            _ => None,
        };
        let single = (self.points.len() == 1).then(|| (self.points[0], self.points[0]));
        self.points.windows(2).map(|p| (p[0], p[1])).chain(closing).chain(single)
    }
}

/// Union of round-capped segments is exactly a stroke with round caps and joins.
fn stroke_capsule(cov: &mut [f32], w: u32, h: u32, (a, b): ((f32, f32), (f32, f32)), r: f32) {
    let x0 = (a.0.min(b.0) - r - 1.0).floor().max(0.0) as i32;
    let x1 = (a.0.max(b.0) + r + 1.0).ceil().min(w as f32 - 1.0) as i32;
    let y0 = (a.1.min(b.1) - r - 1.0).floor().max(0.0) as i32;
    let y1 = (a.1.max(b.1) + r + 1.0).ceil().min(h as f32 - 1.0) as i32;
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len_sq = dx * dx + dy * dy;
    for py in y0..=y1 {
        for px in x0..=x1 {
            let (cx, cy) = (px as f32 + 0.5, py as f32 + 0.5);
            let t = if len_sq > 1e-9 { (((cx - a.0) * dx + (cy - a.1) * dy) / len_sq).clamp(0.0, 1.0) } else { 0.0 };
            let d = ((cx - a.0 - t * dx).powi(2) + (cy - a.1 - t * dy).powi(2)).sqrt() - r;
            let c = (0.5 - d).clamp(0.0, 1.0);
            let slot = &mut cov[(py as u32 * w + px as u32) as usize];
            if c > *slot {
                *slot = c;
            }
        }
    }
}

fn fill(cov: &mut [f32], w: u32, h: u32, subpaths: &[Subpath], even_odd: bool) {
    let mut crossings: Vec<(f32, i32)> = Vec::new();
    for py in 0..h {
        let cy = py as f32 + 0.5;
        crossings.clear();
        for sp in subpaths {
            let n = sp.points.len();
            for i in 0..n {
                // Fills always close their subpaths.
                let (a, b) = (sp.points[i], sp.points[(i + 1) % n]);
                if (a.1 <= cy) != (b.1 <= cy) {
                    let x = a.0 + (cy - a.1) / (b.1 - a.1) * (b.0 - a.0);
                    crossings.push((x, if b.1 > a.1 { 1 } else { -1 }));
                }
            }
        }
        crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut winding = 0;
        for pair in crossings.windows(2) {
            winding += pair[0].1;
            let inside = if even_odd { winding % 2 != 0 } else { winding != 0 };
            if !inside {
                continue;
            }
            let start = (pair[0].0 - 0.5).ceil().max(0.0) as i32;
            let end = (pair[1].0 - 0.5).ceil().min(w as f32) as i32;
            for px in start..end {
                cov[(py * w + px as u32) as usize] = 1.0;
            }
        }
    }
}

fn downsample(cov: &[f32], w: u32, h: u32) -> Vec<f32> {
    let cw = w * SS;
    let denom = (SS * SS) as f32;
    let mut pixels = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let mut sum = 0.0;
            for sy in 0..SS {
                let row = ((y * SS + sy) * cw + x * SS) as usize;
                sum += cov[row..row + SS as usize].iter().sum::<f32>();
            }
            pixels.push((sum / denom).clamp(0.0, 1.0));
        }
    }
    pixels
}

fn flatten(d: &str, tolerance: f32) -> Vec<Subpath> {
    let mut out: Vec<Subpath> = Vec::new();
    let mut lex = Lexer { s: d.as_bytes(), i: 0 };
    let (mut cur, mut start) = ((0.0f32, 0.0f32), (0.0f32, 0.0f32));
    // Reflection points for S/T; any other command resets them.
    let (mut last_cubic, mut last_quad): (Option<(f32, f32)>, Option<(f32, f32)>) = (None, None);
    let mut cmd = b'M';
    while let Some(next) = lex.command_or_repeat(cmd) {
        cmd = next;
        let rel = cmd.is_ascii_lowercase();
        let base = if rel { cur } else { (0.0, 0.0) };
        let pt = |lex: &mut Lexer| -> Option<(f32, f32)> { Some((lex.number()? + base.0, lex.number()? + base.1)) };
        let mut pts: Vec<(f32, f32)> = Vec::new();
        let (mut cubic, mut quad) = (None, None);
        match cmd.to_ascii_uppercase() {
            b'M' => {
                let Some(p) = pt(&mut lex) else { break };
                (cur, start) = (p, p);
                out.push(Subpath { points: vec![p], closed: false });
                // Extra coordinate pairs after a moveto are implicit linetos.
                cmd = if rel { b'l' } else { b'L' };
                continue;
            }
            b'L' => pts.push(match pt(&mut lex) {
                Some(p) => p,
                None => break,
            }),
            b'H' => pts.push(match lex.number() {
                Some(x) => (x + base.0, cur.1),
                None => break,
            }),
            b'V' => pts.push(match lex.number() {
                Some(y) => (cur.0, y + base.1),
                None => break,
            }),
            b'C' | b'S' => {
                let c1 = if cmd.to_ascii_uppercase() == b'C' {
                    let Some(c1) = pt(&mut lex) else { break };
                    c1
                } else {
                    last_cubic.map_or(cur, |c| (2.0 * cur.0 - c.0, 2.0 * cur.1 - c.1))
                };
                let (Some(c2), Some(end)) = (pt(&mut lex), pt(&mut lex)) else { break };
                let n = segments_for(&[cur, c1, c2, end], tolerance);
                for k in 1..=n {
                    let t = k as f32 / n as f32;
                    let u = 1.0 - t;
                    let (a, b, c, e) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
                    pts.push((a * cur.0 + b * c1.0 + c * c2.0 + e * end.0, a * cur.1 + b * c1.1 + c * c2.1 + e * end.1));
                }
                cubic = Some(c2);
            }
            b'Q' | b'T' => {
                let c = if cmd.to_ascii_uppercase() == b'Q' {
                    let Some(c) = pt(&mut lex) else { break };
                    c
                } else {
                    last_quad.map_or(cur, |q| (2.0 * cur.0 - q.0, 2.0 * cur.1 - q.1))
                };
                let Some(end) = pt(&mut lex) else { break };
                let n = segments_for(&[cur, c, end], tolerance);
                for k in 1..=n {
                    let t = k as f32 / n as f32;
                    let u = 1.0 - t;
                    let (a, b, e) = (u * u, 2.0 * u * t, t * t);
                    pts.push((a * cur.0 + b * c.0 + e * end.0, a * cur.1 + b * c.1 + e * end.1));
                }
                quad = Some(c);
            }
            b'A' => {
                let (Some(rx), Some(ry), Some(rot)) = (lex.number(), lex.number(), lex.number()) else { break };
                let (Some(large), Some(sweep)) = (lex.flag(), lex.flag()) else { break };
                let Some(end) = pt(&mut lex) else { break };
                pts = arc_points(cur, end, rx.abs(), ry.abs(), rot, large, sweep, tolerance);
            }
            b'Z' => {
                if let Some(sp) = out.last_mut().filter(|sp| !sp.closed) {
                    sp.closed = true;
                }
                cur = start;
            }
            _ => break,
        }
        if let Some(&end) = pts.last() {
            // Drawing after a Z (or with no moveto) opens a new subpath at the current point.
            match out.last_mut().filter(|sp| !sp.closed) {
                Some(sp) => sp.points.extend(pts),
                None => out.push(Subpath { points: std::iter::once(cur).chain(pts).collect(), closed: false }),
            }
            cur = end;
        }
        (last_cubic, last_quad) = (cubic, quad);
    }
    // A lone moveto draws nothing; lucide's dots are zero-length segments (`M12 17h.01`).
    out.retain(|sp| sp.points.len() > 1);
    out
}

fn segments_for(ctrl: &[(f32, f32)], tolerance: f32) -> usize {
    let len: f32 = ctrl.windows(2).map(|p| ((p[1].0 - p[0].0).powi(2) + (p[1].1 - p[0].1).powi(2)).sqrt()).sum();
    ((len / tolerance).sqrt().ceil() as usize).clamp(1, 64)
}

/// SVG endpoint arc to points (SVG 1.1 appendix F.6.5), excluding the start point.
#[allow(clippy::too_many_arguments)]
fn arc_points(
    p0: (f32, f32),
    p1: (f32, f32),
    mut rx: f32,
    mut ry: f32,
    rot_deg: f32,
    large: bool,
    sweep: bool,
    tolerance: f32,
) -> Vec<(f32, f32)> {
    if rx < 1e-6 || ry < 1e-6 || (p0.0 - p1.0).abs() + (p0.1 - p1.1).abs() < 1e-6 {
        return vec![p1];
    }
    let (sin, cos) = rot_deg.to_radians().sin_cos();
    let (hx, hy) = ((p0.0 - p1.0) / 2.0, (p0.1 - p1.1) / 2.0);
    let (x1, y1) = (cos * hx + sin * hy, -sin * hx + cos * hy);
    let lambda = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
    if lambda > 1.0 {
        let s = lambda.sqrt();
        rx *= s;
        ry *= s;
    }
    let num = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1;
    let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let mut k = (num / den).max(0.0).sqrt();
    if large == sweep {
        k = -k;
    }
    let (cx1, cy1) = (k * rx * y1 / ry, -k * ry * x1 / rx);
    let (cx, cy) = (cos * cx1 - sin * cy1 + (p0.0 + p1.0) / 2.0, sin * cx1 + cos * cy1 + (p0.1 + p1.1) / 2.0);
    let angle = |ux: f32, uy: f32| uy.atan2(ux);
    let theta1 = angle((x1 - cx1) / rx, (y1 - cy1) / ry);
    let mut delta = angle((-x1 - cx1) / rx, (-y1 - cy1) / ry) - theta1;
    let tau = std::f32::consts::TAU;
    if sweep && delta < 0.0 {
        delta += tau;
    } else if !sweep && delta > 0.0 {
        delta -= tau;
    }
    // Chord sagitta r(1-cos(step/2)) stays under the tolerance.
    let r = rx.max(ry);
    let step = 2.0 * (1.0 - (tolerance / r).min(1.0)).acos().max(0.01);
    let n = ((delta.abs() / step).ceil() as usize).clamp(2, 256);
    (1..=n)
        .map(|i| {
            if i == n {
                return p1;
            }
            let t = theta1 + delta * i as f32 / n as f32;
            let (ex, ey) = (rx * t.cos(), ry * t.sin());
            (cos * ex - sin * ey + cx, sin * ex + cos * ey + cy)
        })
        .collect()
}

struct Lexer<'a> {
    s: &'a [u8],
    i: usize,
}

impl Lexer<'_> {
    fn skip_separators(&mut self) {
        while self.i < self.s.len() && (self.s[self.i].is_ascii_whitespace() || self.s[self.i] == b',') {
            self.i += 1;
        }
    }

    fn command_or_repeat(&mut self, prev: u8) -> Option<u8> {
        self.skip_separators();
        let c = *self.s.get(self.i)?;
        if c.is_ascii_alphabetic() {
            self.i += 1;
            Some(c)
        } else if prev.to_ascii_uppercase() == b'Z' {
            None
        } else {
            Some(prev)
        }
    }

    fn number(&mut self) -> Option<f32> {
        self.skip_separators();
        let start = self.i;
        let s = self.s;
        let mut i = self.i;
        if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
            i += 1;
        }
        let mut dot = false;
        while i < s.len() && (s[i].is_ascii_digit() || (s[i] == b'.' && !dot)) {
            dot |= s[i] == b'.';
            i += 1;
        }
        if i < s.len() && (s[i] == b'e' || s[i] == b'E') {
            let mut j = i + 1;
            if j < s.len() && (s[j] == b'+' || s[j] == b'-') {
                j += 1;
            }
            if j < s.len() && s[j].is_ascii_digit() {
                i = j;
                while i < s.len() && s[i].is_ascii_digit() {
                    i += 1;
                }
            }
        }
        let text = std::str::from_utf8(&s[start..i]).ok()?;
        let value = text.parse().ok()?;
        self.i = i;
        Some(value)
    }

    /// Arc flags may be packed without separators (`a.5.5 0 01-.62-.62`).
    fn flag(&mut self) -> Option<bool> {
        self.skip_separators();
        let c = *self.s.get(self.i)?;
        self.i += 1;
        match c {
            b'0' => Some(false),
            b'1' => Some(true),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn points(d: &str) -> Vec<Vec<(i32, i32)>> {
        flatten(d, 0.01)
            .into_iter()
            .map(|sp| sp.points.iter().map(|&(x, y)| ((x * 100.0).round() as i32, (y * 100.0).round() as i32)).collect())
            .collect()
    }

    #[test]
    fn parses_compact_numbers_and_implicit_lines() {
        assert_eq!(points("m21 21-4.34-4.34"), vec![vec![(2100, 2100), (1666, 1666)]]);
        assert_eq!(points("M2 5h20"), vec![vec![(200, 500), (2200, 500)]]);
        assert_eq!(points("M1 1 2 2 3 3"), vec![vec![(100, 100), (200, 200), (300, 300)]]);
        assert_eq!(points("M12 17h.01"), vec![vec![(1200, 1700), (1201, 1700)]]);
    }

    #[test]
    fn closes_subpaths_and_restarts_after_z() {
        let sps = flatten("M0 0H4V4ZM10 10h1", 0.01);
        assert_eq!(sps.len(), 2);
        assert!(sps[0].closed);
        assert_eq!(sps[1].points, vec![(10.0, 10.0), (11.0, 10.0)]);
    }

    #[test]
    fn arcs_reach_their_endpoint_through_the_right_side() {
        // Lower half of a circle of radius 8 around (11, 11), as lucide writes `<circle>`.
        let sp = &flatten("M3 11A8 8 0 1 0 19 11", 0.01)[0];
        let last = *sp.points.last().unwrap();
        assert!((last.0 - 19.0).abs() < 1e-4 && (last.1 - 11.0).abs() < 1e-4);
        let mid = sp.points[sp.points.len() / 2];
        assert!((mid.0 - 11.0).abs() < 0.2 && (mid.1 - 19.0).abs() < 0.2, "{mid:?}");
    }

    #[test]
    fn packed_arc_flags_parse() {
        let sp = &flatten("M0 0a.5.5 0 01-.62-.62", 0.01)[0];
        let last = *sp.points.last().unwrap();
        assert!((last.0 + 0.62).abs() < 1e-4 && (last.1 + 0.62).abs() < 1e-4);
    }

    #[test]
    fn a_turn_moves_the_ink_and_wraps_around() {
        let bar = Svg::filled([0.0, 0.0, 4.0, 4.0], FillRule::NonZero, &["M0 0H4V1H0Z"]);
        let rows = |cover: Vec<f32>| cover.chunks(4).map(|r| r.iter().sum::<f32>().round() as i32).collect::<Vec<_>>();
        assert_eq!(rows(bar.coverage(4, 4, 0.0)), [4, 0, 0, 0]);
        assert_eq!(rows(bar.coverage(4, 4, 90.0)), [1, 1, 1, 1]);
        assert_eq!(rows(bar.coverage(4, 4, 180.0)), [0, 0, 0, 4]);
        let node = SvgNode { icon: Icon::new(bar), size: (4, 4), turn: Cell::new(0) };
        node.turn_to(-90.0);
        assert_eq!(node.turn.get(), 54);
        node.turn_to(725.0);
        assert_eq!(node.turn.get(), 1);
    }
}
