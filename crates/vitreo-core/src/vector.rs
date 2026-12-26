//! Filled and stroked paths drawn on the CPU (SVG `<path>` with `fill`, `fill-opacity`, `stroke`
//! and `stroke-width`), for charts and shapes vitreo has no element for. Draw on a `VectorCanvas` the
//! size of the box in device pixels and give its pixels to a `PixelSurface` from a `Widget`'s
//! `paint`, once per size: the picture is a bitmap, so redraw it only when the box or the data
//! changes.
//!
//! Coverage is the exact area each pixel has inside the shape (signed area accumulated per row,
//! as font rasterizers do), so edges are smooth at any slope. Fill is nonzero; a stroke is the
//! union of a band along each segment and a round join at each point.

/// A path in pixel units from the canvas's top-left, kept as flattened polylines.
#[derive(Clone, Debug, Default)]
pub struct VectorPath {
    subpaths: Vec<Vec<(f32, f32)>>,
    closed: Vec<bool>,
}

impl VectorPath {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn move_to(&mut self, x: f32, y: f32) -> &mut Self {
        self.subpaths.push(vec![(x, y)]);
        self.closed.push(false);
        self
    }

    pub fn line_to(&mut self, x: f32, y: f32) -> &mut Self {
        match self.subpaths.last_mut() {
            Some(sub) => sub.push((x, y)),
            None => {
                self.move_to(x, y);
            }
        }
        self
    }

    /// A cubic Bézier from the current point (SVG `C`), flattened finely enough that the
    /// polyline stays within a tenth of a pixel of the curve.
    pub fn cubic_to(&mut self, c1x: f32, c1y: f32, c2x: f32, c2y: f32, x: f32, y: f32) -> &mut Self {
        let Some(&(x0, y0)) = self.subpaths.last().and_then(|s| s.last()) else {
            return self.move_to(x, y);
        };
        // How far the control points stray from the chord bounds the flattening error.
        let dd = |ax: f32, ay: f32, bx: f32, by: f32, cx: f32, cy: f32| ((ax - 2.0 * bx + cx).powi(2) + (ay - 2.0 * by + cy).powi(2)).sqrt();
        let d = dd(x0, y0, c1x, c1y, c2x, c2y).max(dd(c1x, c1y, c2x, c2y, x, y));
        let n = ((d * 0.75 / 0.1).sqrt().ceil() as usize).clamp(1, 128);
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            let (a, b, c, e) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            self.line_to(a * x0 + b * c1x + c * c2x + e * x, a * y0 + b * c1y + c * c2y + e * y);
        }
        self
    }

    /// Joins the last point to the first of the subpath (SVG `Z`).
    pub fn close(&mut self) -> &mut Self {
        if let Some(c) = self.closed.last_mut() {
            *c = true;
        }
        self
    }

    pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Self {
        let mut p = Self::new();
        p.move_to(x, y).line_to(x + w, y).line_to(x + w, y + h).line_to(x, y + h).close();
        p
    }
}

/// Premultiplied RGBA pixels, 0..=1, drawn over transparent.
pub struct VectorCanvas {
    w: usize,
    h: usize,
    px: Vec<[f32; 4]>,
    acc: Vec<f32>,
}

impl VectorCanvas {
    pub fn new(width: i32, height: i32) -> Self {
        let (w, h) = (width.max(0) as usize, height.max(0) as usize);
        Self { w, h, px: vec![[0.0; 4]; w * h], acc: vec![0.0; w * h] }
    }

    pub fn width(&self) -> i32 {
        self.w as i32
    }

    pub fn height(&self) -> i32 {
        self.h as i32
    }

    /// Paints `color` (0xRRGGBB) at `alpha` over the whole canvas.
    pub fn clear(&mut self, color: u32, alpha: f32) {
        let c = premul(color, alpha);
        self.px.iter_mut().for_each(|p| *p = c);
    }

    /// Fills the inside of `path` (nonzero; open subpaths are closed), `fill-opacity` as `alpha`.
    pub fn fill(&mut self, path: &VectorPath, color: u32, alpha: f32) {
        self.acc.iter_mut().for_each(|a| *a = 0.0);
        for sub in &path.subpaths {
            self.polygon(sub, false);
        }
        self.composite(color, alpha);
    }

    /// Draws a line `width` px wide along `path` (round joins, butt ends), at `alpha`. Where the
    /// band overlaps itself it is painted once.
    pub fn stroke(&mut self, path: &VectorPath, width: f32, color: u32, alpha: f32) {
        if width <= 0.0 {
            return;
        }
        self.acc.iter_mut().for_each(|a| *a = 0.0);
        let r = width / 2.0;
        for (sub, &closed) in path.subpaths.iter().zip(&path.closed) {
            let mut pts: Vec<(f32, f32)> = sub.clone();
            if closed && pts.len() > 1 && pts.first() != pts.last() {
                pts.push(pts[0]);
            }
            for seg in pts.windows(2) {
                let ((x0, y0), (x1, y1)) = (seg[0], seg[1]);
                let len = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
                if len == 0.0 {
                    continue;
                }
                let (nx, ny) = (-(y1 - y0) / len * r, (x1 - x0) / len * r);
                self.polygon(&[(x0 + nx, y0 + ny), (x1 + nx, y1 + ny), (x1 - nx, y1 - ny), (x0 - nx, y0 - ny)], true);
            }
            let inner = if closed { &pts[..] } else if pts.len() > 2 { &pts[1..pts.len() - 1] } else { &[][..] };
            for &(x, y) in inner {
                let n = ((r * 4.0).ceil() as usize).clamp(8, 32);
                let disc: Vec<(f32, f32)> = (0..n)
                    .map(|i| {
                        let a = i as f32 / n as f32 * std::f32::consts::TAU;
                        (x + r * a.cos(), y + r * a.sin())
                    })
                    .collect();
                self.polygon(&disc, true);
            }
        }
        self.composite(color, alpha);
    }

    /// Premultiplied BGRA (`0xAARRGGBB`), as `PixelSurface::set_pixels` takes.
    pub fn pixels(&self) -> Vec<u32> {
        let ch = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u32;
        self.px.iter().map(|p| (ch(p[3]) << 24) | (ch(p[0]) << 16) | (ch(p[1]) << 8) | ch(p[2])).collect()
    }

    fn composite(&mut self, color: u32, alpha: f32) {
        let src = premul(color, alpha);
        for (row, line) in self.px.chunks_mut(self.w.max(1)).enumerate() {
            let mut sum = 0.0f32;
            for (x, p) in line.iter_mut().enumerate() {
                sum += self.acc[row * self.w + x];
                let cover = sum.abs().min(1.0);
                if cover <= 0.0 {
                    continue;
                }
                let k = 1.0 - src[3] * cover;
                for i in 0..4 {
                    p[i] = src[i] * cover + p[i] * k;
                }
            }
        }
    }

    /// Adds a closed polygon's signed coverage to `acc`. `oriented` turns it to one winding
    /// first, so overlapping pieces of a stroke add up instead of cancelling.
    fn polygon(&mut self, pts: &[(f32, f32)], oriented: bool) {
        if pts.len() < 2 {
            return;
        }
        let flip = oriented && signed_area(pts) < 0.0;
        for i in 0..pts.len() {
            let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
            if flip { self.edge(b, a) } else { self.edge(a, b) }
        }
    }

    fn edge(&mut self, a: (f32, f32), b: (f32, f32)) {
        let (w, h) = (self.w as f32, self.h as f32);
        // Left of the canvas counts as its left edge: the winding to the right stays the same.
        let clamp = |p: (f32, f32)| (p.0.clamp(0.0, w), p.1);
        let (p0, p1) = (clamp(a), clamp(b));
        if p0.1 == p1.1 {
            return;
        }
        let (dir, p0, p1) = if p0.1 < p1.1 { (1.0, p0, p1) } else { (-1.0, p1, p0) };
        let dxdy = (p1.0 - p0.0) / (p1.1 - p0.1);
        let start = p0.1.max(0.0);
        let end = p1.1.min(h);
        if start >= end {
            return;
        }
        let mut x = p0.0 + dxdy * (start - p0.1);
        let mut y = start.floor() as usize;
        while (y as f32) < end {
            let dy = ((y + 1) as f32).min(end) - (y as f32).max(start);
            let xnext = x + dxdy * dy;
            self.span(y, x, xnext, dy * dir);
            x = xnext;
            y += 1;
        }
    }

    /// One row's share of an edge going from `x` to `xnext` over `d` of the row's height.
    fn span(&mut self, y: usize, x: f32, xnext: f32, d: f32) {
        let base = y * self.w;
        let w = self.w as i32;
        let mut add = |xi: i32, v: f32| {
            if (0..w).contains(&xi) {
                self.acc[base + xi as usize] += v;
            }
        };
        let (x0, x1) = if x < xnext { (x, xnext) } else { (xnext, x) };
        let x0floor = x0.floor();
        let x0i = x0floor as i32;
        let x1ceil = x1.ceil();
        let x1i = x1ceil as i32;
        if x1i <= x0i + 1 {
            let xmf = 0.5 * (x + xnext) - x0floor;
            add(x0i, d - d * xmf);
            add(x0i + 1, d * xmf);
        } else {
            let s = (x1 - x0).recip();
            let x0f = x0 - x0floor;
            let a0 = 0.5 * s * (1.0 - x0f) * (1.0 - x0f);
            let x1f = x1 - x1ceil + 1.0;
            let am = 0.5 * s * x1f * x1f;
            add(x0i, d * a0);
            if x1i == x0i + 2 {
                add(x0i + 1, d * (1.0 - a0 - am));
            } else {
                let a1 = s * (1.5 - x0f);
                add(x0i + 1, d * (a1 - a0));
                for xi in x0i + 2..x1i - 1 {
                    add(xi, d * s);
                }
                let a2 = a1 + (x1i - x0i - 3) as f32 * s;
                add(x1i - 1, d * (1.0 - a2 - am));
            }
            add(x1i, d * am);
        }
    }
}

fn premul(color: u32, alpha: f32) -> [f32; 4] {
    let a = alpha.clamp(0.0, 1.0);
    let ch = |shift: u32| ((color >> shift) & 0xff) as f32 / 255.0 * a;
    [ch(16), ch(8), ch(0), a]
}

fn signed_area(pts: &[(f32, f32)]) -> f32 {
    (0..pts.len()).map(|i| {
        let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
        a.0 * b.1 - b.0 * a.1
    }).sum::<f32>() / 2.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha_at(c: &VectorCanvas, x: usize, y: usize) -> f32 {
        c.px[y * c.w + x][3]
    }

    #[test]
    fn a_filled_rect_covers_its_pixels_and_half_of_a_half_pixel_edge() {
        let mut c = VectorCanvas::new(10, 10);
        c.fill(&VectorPath::rect(2.0, 2.0, 4.5, 3.0), 0xff0000, 1.0);
        assert!((alpha_at(&c, 3, 3) - 1.0).abs() < 1e-4);
        assert!((alpha_at(&c, 6, 3) - 0.5).abs() < 1e-4);
        assert_eq!(alpha_at(&c, 8, 3), 0.0);
        assert_eq!(alpha_at(&c, 3, 6), 0.0);
        assert_eq!(c.pixels()[3 * 10 + 3], 0xffff0000);
    }

    #[test]
    fn a_shape_past_the_left_edge_still_fills_what_is_inside() {
        let mut c = VectorCanvas::new(8, 4);
        c.fill(&VectorPath::rect(-5.0, 0.0, 9.0, 4.0), 0x00ff00, 1.0);
        assert!((alpha_at(&c, 0, 1) - 1.0).abs() < 1e-4);
        assert!((alpha_at(&c, 3, 1) - 1.0).abs() < 1e-4);
        assert_eq!(alpha_at(&c, 5, 1), 0.0);
    }

    #[test]
    fn a_stroke_is_its_width_and_overlaps_paint_once() {
        let mut c = VectorCanvas::new(20, 10);
        let mut p = VectorPath::new();
        p.move_to(2.0, 5.0).line_to(10.0, 5.0).line_to(18.0, 5.0);
        c.stroke(&p, 2.0, 0x0000ff, 0.5);
        assert!((alpha_at(&c, 10, 4) - 0.5).abs() < 1e-3);
        assert!((alpha_at(&c, 10, 5) - 0.5).abs() < 1e-3);
        assert_eq!(alpha_at(&c, 10, 7), 0.0);
    }

    #[test]
    fn a_flattened_cubic_ends_on_its_end_point() {
        let mut p = VectorPath::new();
        p.move_to(0.0, 0.0).cubic_to(10.0, 0.0, 10.0, 10.0, 20.0, 10.0);
        assert_eq!(p.subpaths[0].last(), Some(&(20.0, 10.0)));
        assert!(p.subpaths[0].len() > 4);
    }
}
