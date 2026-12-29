use super::{native_scalar, pass::{reaches_corner, rounds}, Draws};
use crate::render::{Draw, Error, Pixels, Status};
use crate::Rect;

/// What draws a pass once `PassClips` has worked out where each draw may land.
pub trait Painter {
    type Group;

    /// Opens a rounded clip whose corners show; the draws up to `end_group` belong to it.
    fn begin_group(&mut self, clip: Rect, rect: Rect, radius: i32) -> Result<Option<Self::Group>, Error>;
    fn end_group(&mut self, group: Self::Group) -> Status;
    fn paint(&mut self, clip: Rect, draw: &Draw<'_>) -> Status;
}

/// The damage and the open clips of a pass, kept from one pass to the next for their memory.
pub struct PassClips<G> {
    regions: Vec<Rect>,
    open: Vec<OpenClip<G>>,
}

struct OpenClip<G> {
    prior: Rect,
    within_one_region: bool,
    group: Option<G>,
}

impl<G> Default for PassClips<G> {
    fn default() -> Self {
        Self { regions: Vec::new(), open: Vec::new() }
    }
}

impl<G> PassClips<G> {
    /// Starts a pass over the damage that lies in `bounds`, and returns whether any does.
    pub fn start(&mut self, damage: &[Pixels], origin: [i32; 2], bounds: Rect) -> bool {
        self.open.clear();
        self.regions.clear();
        self.regions.extend(damage.iter().filter_map(|area| {
            let region = Rect {
                x: origin[0].saturating_add(area.x),
                y: origin[1].saturating_add(area.y),
                w: area.w.min(i32::MAX as u32) as i32,
                h: area.h.min(i32::MAX as u32) as i32,
            }
            .intersect(bounds);
            (region.w > 0 && region.h > 0).then_some(region)
        }));
        !self.regions.is_empty()
    }

    pub fn regions(&self) -> &[Rect] {
        &self.regions
    }

    /// The groups an error left open.
    pub fn abandoned(&mut self) -> impl Iterator<Item = G> + '_ {
        self.open.drain(..).filter_map(|clip| clip.group)
    }

    pub fn draw(&mut self, draws: Draws<'_>, painter: &mut impl Painter<Group = G>) -> Status {
        let Self { regions, open } = self;
        let Some((&first, others)) = regions.split_first() else { return Ok(()) };
        let within_one = |clip: Rect| others.is_empty() || regions.iter().any(|region| region.contains_rect(clip));
        let mut clip = others.iter().fold(first, |all, region| all.union(*region));
        let mut within_one_region = within_one(clip);
        for (index, draw) in draws.iter().enumerate() {
            match draw {
                Draw::PushClip { rect, radius } => {
                    let (rect, radius) = (rect.to_pixel_rect(), native_scalar(radius));
                    let next = clip.intersect(rect);
                    let group = if next.w > 0
                        && next.h > 0
                        && rounds(rect, radius, next)
                        && reaches_corner(draws.after(index + 1), rect, radius, next)
                    {
                        painter.begin_group(clip, rect, radius)?
                    } else {
                        None
                    };
                    open.push(OpenClip { prior: clip, within_one_region, group });
                    clip = next;
                    within_one_region = within_one(clip);
                }
                Draw::PopClip => {
                    let ended = open.pop().ok_or(Error::InvalidArgument("unbalanced clip stack"))?;
                    if let Some(group) = ended.group {
                        painter.end_group(group)?;
                    }
                    clip = ended.prior;
                    within_one_region = ended.within_one_region;
                }
                _ if clip.w <= 0 || clip.h <= 0 => {}
                draw if within_one_region => painter.paint(clip, &draw)?,
                draw => {
                    for region in regions.iter() {
                        let part = clip.intersect(*region);
                        if part.w > 0 && part.h > 0 {
                            painter.paint(part, &draw)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render;

    const RED: render::Color = [255, 0, 0, 255];

    #[derive(Default)]
    struct Recorder {
        painted: Vec<[i32; 4]>,
        groups: Vec<&'static str>,
        fails: bool,
    }

    impl Painter for Recorder {
        type Group = i32;

        fn begin_group(&mut self, _: Rect, _: Rect, radius: i32) -> Result<Option<i32>, Error> {
            self.groups.push("begin");
            Ok(Some(radius))
        }

        fn end_group(&mut self, _: i32) -> Status {
            self.groups.push("end");
            Ok(())
        }

        fn paint(&mut self, clip: Rect, _: &Draw<'_>) -> Status {
            if self.fails {
                return Err(Error::OutOfMemory);
            }
            self.painted.push([clip.x, clip.y, clip.w, clip.h]);
            Ok(())
        }
    }

    fn area(x: f32, y: f32, w: f32, h: f32) -> render::Rect {
        render::Rect { x, y, w, h }
    }

    fn fill() -> Draw<'static> {
        Draw::Fill { rect: area(0.0, 0.0, 100.0, 100.0), radius: 0.0, color: RED }
    }

    fn started(damage: &[Pixels]) -> PassClips<i32> {
        let mut clips = PassClips::default();
        assert!(clips.start(damage, [0, 0], Rect { x: 0, y: 0, w: 100, h: 100 }));
        clips
    }

    #[test]
    fn a_draw_lands_once_in_each_region_unless_one_holds_its_clip() {
        let left = Pixels { x: 0, y: 0, w: 20, h: 20 };
        let right = Pixels { x: 60, y: 0, w: 20, h: 20 };
        let inner = Draw::PushClip { rect: area(62.0, 2.0, 5.0, 5.0), radius: 0.0 };
        let mut recorder = Recorder::default();
        let draws = [fill(), inner, fill(), Draw::PopClip, fill()];
        started(&[left, right]).draw(Draws::Lent(&draws), &mut recorder).unwrap();
        let both = [[0, 0, 20, 20], [60, 0, 20, 20]];
        assert_eq!(recorder.painted, [both[0], both[1], [62, 2, 5, 5], both[0], both[1]]);
    }

    #[test]
    fn a_region_that_holds_the_others_is_painted_alone() {
        let all = Pixels { x: 0, y: 0, w: 50, h: 50 };
        let part = Pixels { x: 10, y: 10, w: 5, h: 5 };
        let mut recorder = Recorder::default();
        started(&[all, part]).draw(Draws::Lent(&[fill()]), &mut recorder).unwrap();
        assert_eq!(recorder.painted, [[0, 0, 50, 50]]);
    }

    #[test]
    fn only_a_rounded_clip_with_something_in_a_corner_opens_a_group() {
        let round = Draw::PushClip { rect: area(0.0, 0.0, 40.0, 40.0), radius: 8.0 };
        let middle = Draw::Fill { rect: area(15.0, 15.0, 5.0, 5.0), radius: 0.0, color: RED };
        for (content, groups) in [(fill(), &["begin", "end"][..]), (middle, &[])] {
            let mut recorder = Recorder::default();
            let draws = [round, content, Draw::PopClip];
            started(&[Pixels { x: 0, y: 0, w: 100, h: 100 }]).draw(Draws::Lent(&draws), &mut recorder).unwrap();
            assert_eq!(recorder.groups, groups);
        }
    }

    #[test]
    fn an_error_leaves_the_open_groups_to_the_renderer() {
        let round = Draw::PushClip { rect: area(0.0, 0.0, 40.0, 40.0), radius: 8.0 };
        let mut recorder = Recorder { fails: true, ..Recorder::default() };
        let mut clips = started(&[Pixels { x: 0, y: 0, w: 100, h: 100 }]);
        let draws = [round, fill(), Draw::PopClip];
        assert_eq!(clips.draw(Draws::Lent(&draws), &mut recorder), Err(Error::OutOfMemory));
        assert_eq!(clips.abandoned().collect::<Vec<_>>(), [8]);
    }

    #[test]
    fn damage_is_moved_by_the_origin_and_cut_to_the_target() {
        let mut clips = PassClips::<i32>::default();
        let bounds = Rect { x: 10, y: 10, w: 20, h: 20 };
        let damage = [Pixels { x: 15, y: 15, w: 500, h: 2 }, Pixels { x: 40, y: 0, w: 5, h: 5 }];
        assert!(clips.start(&damage, [10, 10], bounds));
        assert_eq!(clips.regions(), [Rect { x: 25, y: 25, w: 5, h: 2 }]);
        assert!(!clips.start(&damage[1..], [10, 10], bounds));
    }
}
