use crate::element::Rect;

#[derive(Default)]
pub struct Damage {
    pub rects: Vec<Rect>,
}

impl Damage {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `r`, merging rectangles that touch into their bounding box until none do. The
    /// list never holds two that touch, so only the newcomer can: each sweep is one pass.
    pub fn add(&mut self, mut r: Rect) {
        loop {
            let mut grew = false;
            let mut i = 0;
            while i < self.rects.len() {
                let b = self.rects[i];
                if r.x <= b.x + b.w && b.x <= r.x + r.w && r.y <= b.y + b.h && b.y <= r.y + r.h {
                    r = r.union(b);
                    self.rects.swap_remove(i);
                    grew = true;
                } else {
                    i += 1;
                }
            }
            if !grew { break; }
        }
        self.rects.push(r);
    }
}
