use super::{
    intersect, op_shows, shows, span_from, Color, ElementRect, Glyph, Id, Op, Recorder, Rect,
};
#[cfg(test)]
use super::to_rect;

/// Recorded draws for a list row, captured without outer clips/damage so `replay` can translate them.
pub(crate) struct Tape {
    pub(super) items: Vec<Taped>,
    glyphs: Vec<Glyph>,
    stops: Vec<(f32, Color)>,
    images: Vec<Id>,
    generation: u64,
    glyph_epoch: u64,
}

impl Tape {
    pub(crate) fn bytes(&self) -> usize {
        self.items.len() * std::mem::size_of::<Taped>()
            + self.glyphs.len() * std::mem::size_of::<Glyph>()
            + self.stops.len() * std::mem::size_of::<(f32, Color)>()
    }

    // Intersect clips with `view` because shifted `UNCLIPPED` rects differ even though both cover `view`.
    #[cfg(test)]
    pub(crate) fn same_moved(&self, other: &Tape, dx: i32, dy: i32, view: ElementRect) -> bool {
        let (fx, fy) = (dx as f32, dy as f32);
        let view = to_rect(view);
        let same_clip = |a: Rect, b: Rect| intersect(moved(a, fx, fy), view) == intersect(b, view);
        self.items.len() == other.items.len()
            && self.items.iter().zip(&other.items).all(|(a, b)| match (*a, *b) {
                (Taped::Push(a, ra), Taped::Push(b, rb)) => ra == rb && ElementRect { x: a.x + dx, y: a.y + dy, ..a } == b,
                (Taped::Pop, Taped::Pop) => true,
                (Taped::Draw(a, ca), Taped::Draw(b, cb)) => {
                    same_clip(ca, cb) && match (a, b) {
                        (Op::Text { glyphs: ga, color: xa, lcd: la }, Op::Text { glyphs: gb, color: xb, lcd: lb }) => {
                            let (ga, gb) = (&self.glyphs[ga.range()], &other.glyphs[gb.range()]);
                            xa == xb && la == lb && ga.len() == gb.len()
                                && ga.iter().zip(gb).all(|(a, b)| Glyph { dst: moved(a.dst, fx, fy), ..*a } == *b)
                        }
                        (Op::Radial { rect: ra, area: aa, radius: da, stops: sa }, Op::Radial { rect: rb, area: ab, radius: db, stops: sb }) => {
                            moved(ra, fx, fy) == rb && moved(aa, fx, fy) == ab && da == db
                                && self.stops[sa.range()] == other.stops[sb.range()]
                        }
                        (a, b) => moved_op(a, fx, fy) == b,
                    }
                }
                _ => false,
            })
    }
}

fn moved_op(op: Op, dx: f32, dy: f32) -> Op {
    match op {
        Op::Fill { rect, radius, color } => Op::Fill { rect: moved(rect, dx, dy), radius, color },
        Op::Stroke { rect, radius, width, color } => Op::Stroke { rect: moved(rect, dx, dy), radius, width, color },
        Op::Wedge { rect, start_rad, end_rad, color } => Op::Wedge { rect: moved(rect, dx, dy), start_rad, end_rad, color },
        Op::Radial { rect, area, radius, stops } => Op::Radial { rect: moved(rect, dx, dy), area: moved(area, dx, dy), radius, stops },
        Op::Image { id, src, dst, filter, opacity, tint, invert } => Op::Image { id, src, dst: moved(dst, dx, dy), filter, opacity, tint, invert },
        Op::Shadow { rect, radius, offset, blur, spread, inset, color } => {
            Op::Shadow { rect: moved(rect, dx, dy), radius, offset, blur, spread, inset, color }
        }
        op => op,
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Taped {
    Draw(Op, Rect),
    Push(ElementRect, i32),
    Pop,
}

pub(super) struct Taping {
    pub(super) tape: Tape,
    pub(super) ok: bool,
    pub(super) depth: i32,
}

pub(super) const UNCLIPPED: ElementRect = ElementRect { x: -(1 << 29), y: -(1 << 29), w: 1 << 30, h: 1 << 30 };

fn moved(r: Rect, dx: f32, dy: f32) -> Rect {
    Rect { x: r.x + dx, y: r.y + dy, ..r }
}

impl Recorder {
    // Drains `op`'s arena slices, which must be the most recently appended entries.
    pub(super) fn tape_op(&mut self, op: Op, clip: Rect) {
        let Some(taping) = self.taping.as_mut() else { return };
        let tape = &mut taping.tape;
        let op = match op {
            Op::Text { glyphs, color, lcd } => {
                let start = tape.glyphs.len();
                tape.glyphs.extend(self.glyph_arena.drain(glyphs.range()));
                Op::Text { glyphs: span_from(start, tape.glyphs.len()), color, lcd }
            }
            Op::Radial { rect, area, radius, stops } => {
                let start = tape.stops.len();
                tape.stops.extend(self.stop_arena.drain(stops.range()));
                Op::Radial { rect, area, radius, stops: span_from(start, tape.stops.len()) }
            }
            Op::Image { id, .. } => {
                tape.images.push(id);
                op
            }
            // What is under the row, and the clips the frame pushes, are not the row's.
            Op::Backdrop { .. } | Op::PushClip { .. } | Op::PopClip => {
                taping.ok = false;
                return;
            }
            op => op,
        };
        tape.items.push(Taped::Draw(op, clip));
    }

    pub(crate) fn tape_begin(&mut self) {
        let tape = Tape {
            items: Vec::new(),
            glyphs: Vec::new(),
            stops: Vec::new(),
            images: Vec::new(),
            generation: self.generation,
            glyph_epoch: self.glyph_epoch,
        };
        self.taping = Some(Box::new(Taping { tape, ok: true, depth: 0 }));
    }

    // Tapes assume 1:1 pixel scaling so integer translation stays exact.
    pub(crate) fn tapes(&self) -> bool {
        self.scale == 1.0
    }

    pub(crate) fn is_taping(&self) -> bool {
        self.taping.is_some()
    }

    pub(crate) fn tape_end(&mut self) -> Option<Tape> {
        let taping = self.taping.take()?;
        (taping.ok && taping.depth == 0).then_some(taping.tape)
    }

    // Returns `false` if invalidated; `fresh` skips `live_ids` for same-frame images.
    pub(crate) fn replay(&mut self, tape: &Tape, dx: i32, dy: i32, fresh: bool) -> bool {
        if tape.generation != self.generation || tape.glyph_epoch != self.glyph_epoch {
            return false;
        }
        if !fresh && tape.images.iter().any(|id| !self.live_ids.contains(id)) {
            return false;
        }
        let Some(around) = self.raster_clip() else { return true };
        let (fx, fy) = (dx as f32, dy as f32);
        for item in &tape.items {
            match *item {
                Taped::Push(rect, radius) => self.push_clip(ElementRect { x: rect.x + dx, y: rect.y + dy, ..rect }, radius),
                Taped::Pop => self.pop_clip(),
                Taped::Draw(op, clip) => {
                    let clip = intersect(moved(clip, fx, fy), around);
                    if clip.w <= 0.0 || clip.h <= 0.0 {
                        continue;
                    }
                    let op = match op {
                        Op::Text { glyphs, color, lcd } => {
                            let start = self.glyph_arena.len();
                            for glyph in &tape.glyphs[glyphs.range()] {
                                let dst = moved(glyph.dst, fx, fy);
                                if shows(dst, clip) {
                                    self.glyph_arena.push(Glyph { dst, ..*glyph });
                                }
                            }
                            if self.glyph_arena.len() == start {
                                continue;
                            }
                            Op::Text { glyphs: span_from(start, self.glyph_arena.len()), color, lcd }
                        }
                        Op::Radial { rect, area, radius, stops } => {
                            let rect = moved(rect, fx, fy);
                            if !shows(rect, clip) {
                                continue;
                            }
                            let start = self.stop_arena.len();
                            self.stop_arena.extend_from_slice(&tape.stops[stops.range()]);
                            let stops = span_from(start, self.stop_arena.len());
                            Op::Radial { rect, area: moved(area, fx, fy), radius, stops }
                        }
                        op => {
                            let op = moved_op(op, fx, fy);
                            if !op_shows(op, clip) {
                                continue;
                            }
                            op
                        }
                    };
                    self.push_op(op, clip);
                }
            }
        }
        true
    }
}