#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    #[inline]
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    #[inline]
    pub fn inflate(&self, n: i32) -> Rect {
        Rect {
            x: self.x - n,
            y: self.y - n,
            w: self.w + 2 * n,
            h: self.h + 2 * n,
        }
    }

    #[inline]
    pub fn intersect(&self, o: Rect) -> Rect {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = (self.x + self.w).min(o.x + o.w);
        let y1 = (self.y + self.h).min(o.y + o.h);
        Rect {
            x: x0,
            y: y0,
            w: (x1 - x0).max(0),
            h: (y1 - y0).max(0),
        }
    }

    #[inline]
    pub fn union(&self, o: Rect) -> Rect {
        let x0 = self.x.min(o.x);
        let y0 = self.y.min(o.y);
        Rect {
            x: x0,
            y: y0,
            w: (self.x + self.w).max(o.x + o.w) - x0,
            h: (self.y + self.h).max(o.y + o.h) - y0,
        }
    }

    #[inline]
    pub fn area(&self) -> i64 {
        self.w.max(0) as i64 * self.h.max(0) as i64
    }

    #[inline]
    pub fn covers(&self, inner: Rect) -> bool {
        self.intersect(inner) == inner
    }

    #[inline]
    pub fn contains_rect(&self, inner: Rect) -> bool {
        inner.x >= self.x
            && inner.y >= self.y
            && inner.x + inner.w <= self.x + self.w
            && inner.y + inner.h <= self.y + self.h
    }

    #[inline]
    pub fn difference(&self, cut: Rect, mut emit: impl FnMut(Rect)) {
        let overlap = self.intersect(cut);
        if overlap.w <= 0 || overlap.h <= 0 {
            if self.w > 0 && self.h > 0 {
                emit(*self);
            }
            return;
        }
        for piece in [
            Rect { h: overlap.y - self.y, ..*self },
            Rect { y: overlap.y + overlap.h, h: self.y + self.h - overlap.y - overlap.h, ..*self },
            Rect { y: overlap.y, w: overlap.x - self.x, h: overlap.h, ..*self },
            Rect {
                x: overlap.x + overlap.w,
                y: overlap.y,
                w: self.x + self.w - overlap.x - overlap.w,
                h: overlap.h,
                ..*self
            },
        ] {
            if piece.w > 0 && piece.h > 0 {
                emit(piece);
            }
        }
    }
}
