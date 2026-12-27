use super::*;
use crate::render::Limits;

/// Text for tests: every char as wide as half the size, as `win` measures without an engine.
#[cfg(test)]
struct TestText;

#[cfg(test)]
impl Engine for TestText {
    fn measure(&mut self, text: &str, style: Style) -> (i32, i32) {
        let n = text.chars().count() as i32;
        (n * (style.size.max(1) / 2).max(1) + (n as f32 * style.letter_spacing).round() as i32, style.size.max(1))
    }

    fn layout(&mut self, text: &str, style: Style, out: &mut Vec<GlyphOut>) -> std::io::Result<()> {
        let advance = (style.size.max(1) / 2).max(1);
        for (i, c) in text.chars().enumerate() {
            if c != ' ' {
                let key = c as u128 | (style.size as u128) << 32 | (style.weight as u128) << 48;
                out.push(GlyphOut::Glyph { key: GlyphKey(key), x: i as i32 * advance, y: 0 });
            }
        }
        if style.strike {
            let w = text.chars().count() as i32 * advance;
            out.push(GlyphOut::Rect(ElementRect { x: 0, y: style.size / 2, w, h: 1 }));
        }
        Ok(())
    }

    fn rasterize(&mut self, key: GlyphKey) -> Option<text::Mask> {
        let width = 2 + (key.0 % 4) as u32;
        Some(text::Mask { left: 0, top: 1, width, height: 5, pixels: vec![0xff00_0000; (width * 5) as usize] })
    }
}

/// A recorder for this thread, with `TestText`, until `stop`.
#[cfg(test)]
pub(crate) fn start_for_test(size: Size) {
    let formats = Formats { glyph: Format::Mask8, image: Format::Bgra8, renderable: Some(Format::Rgba8) };
    let limits = Limits { texture: [4096, 4096], render_target: [4096, 4096] };
    let recorder = Recorder::new(1, limits, size, formats, Box::new(TestText));
    RECORDER.with(|slot| *slot.borrow_mut() = Some(recorder));
}

#[cfg(test)]
pub(crate) fn scale_for_test(scale: f32) {
    with(|record| record.scale = scale);
}

/// The draws of the frame so far that show anything, in order, each with all the clips around
/// it intersected (radii aside) and the glyphs that show; the frame is emptied.
#[cfg(test)]
pub(crate) fn take_shown() -> Vec<String> {
    with(|recorder| {
        let mut shown = Vec::new();
        let mut clips: Vec<Rect> = Vec::new();
        for op in &recorder.ops {
            let clip = clips.last().copied().unwrap_or(recorder.viewport());
            match *op {
                Op::PushClip { rect, .. } => clips.push(intersect(clip, rect)),
                Op::PopClip => {
                    clips.pop();
                }
                _ if clip.w <= 0.0 || clip.h <= 0.0 => {}
                Op::Text { glyphs, color, lcd } => {
                    let seen: Vec<String> = recorder.glyph_arena[glyphs.range()]
                        .iter()
                        .filter(|glyph| shows(glyph.dst, clip))
                        .map(|glyph| format!("{glyph:?}"))
                        .collect();
                    if !seen.is_empty() {
                        shown.push(format!("text {color:?} {lcd} {seen:?} in {clip:?}"));
                    }
                }
                Op::Radial { rect, area, radius, stops } => {
                    if shows(rect, clip) {
                        shown.push(format!("radial {rect:?} {area:?} {radius} {:?} in {clip:?}", &recorder.stop_arena[stops.range()]));
                    }
                }
                op => {
                    if op_shows(op, clip) {
                        shown.push(format!("{:?} in {clip:?}", seen_in(op, clip)));
                    }
                }
            }
        }
        recorder.clear_frame();
        shown
    })
    .unwrap_or_default()
}

/// Where each image of the frame so far goes and how opaque it is; the frame is emptied.
#[cfg(test)]
pub(crate) fn take_images() -> Vec<(Rect, f32)> {
    with(|recorder| {
        let images = recorder.ops.iter().filter_map(|op| match *op {
            Op::Image { dst, opacity, .. } => Some((dst, opacity)),
            _ => None,
        }).collect();
        recorder.clear_frame();
        images
    })
    .unwrap_or_default()
}

/// `op` as far as it can show in `clip`: a shadow is cut to what reaches there, so that two
/// that differ only farther away than their blur carries read the same.
#[cfg(test)]
fn seen_in(op: Op, clip: Rect) -> Op {
    match op {
        Op::Shadow { rect, radius, offset, blur, spread, inset, color } => {
            let reach = crate::raster::blur_support(blur.ceil() as i32) as f32 + offset[0].abs() + offset[1].abs() + spread.abs() + radius + 1.0;
            let near = Rect { x: clip.x - reach, y: clip.y - reach, w: clip.w + 2.0 * reach, h: clip.h + 2.0 * reach };
            Op::Shadow { rect: intersect(rect, near), radius, offset, blur, spread, inset, color }
        }
        op => op,
    }
}

#[cfg(test)]
mod tests {
    use super::super::atlas::PAGED_PICTURE;
    use super::*;
    use crate::element::Face;
    use crate::render::{Acquire, Config, Contents, Limits, Pacing, Step as Sent};
    use std::cell::Cell;

    const SIZE: Size = [320, 240];
    const LIMITS: Limits = Limits { texture: [4096, 4096], render_target: [4096, 4096] };
    const FORMATS: Formats = Formats { glyph: Format::LcdRgb8, image: Format::Bgra8, renderable: Some(Format::Rgba8) };
    const WORDS: [&str; 4] = ["vitreo", "hands frames", "over", "a b c"];

    fn recorder() -> Recorder {
        Recorder::new(1, LIMITS, SIZE, FORMATS, Box::new(TestText))
    }

    fn bitmaps() -> Vec<Rc<Bitmap>> {
        (0..3u32)
            .map(|i| {
                let width = 2 + i as usize;
                Rc::new(Bitmap { width, height: 3, pixels: vec![0xff00_00ff + i; width * 3] })
            })
            .collect()
    }

    struct Random(u64);

    impl Random {
        fn below(&mut self, n: u32) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            ((self.0 >> 32) % u64::from(n.max(1))) as u32
        }

        fn at(&mut self, n: u32) -> i32 {
            self.below(n) as i32
        }

        fn rect(&mut self) -> ElementRect {
            ElementRect { x: self.at(300) - 10, y: self.at(220) - 10, w: 1 + self.at(90), h: 1 + self.at(70) }
        }

        fn color(&mut self) -> Color {
            let a = 1 + self.below(255) as u8;
            [self.below(u32::from(a) + 1) as u8, 0, a / 2, a]
        }
    }

    /// A little of everything a frame holds, as `random` picks it.
    fn paint(r: &mut Recorder, random: &mut Random, bitmaps: &[Rc<Bitmap>], depth: u32) {
        for _ in 0..1 + random.below(8) {
            let rect = to_rect(random.rect());
            let color = random.color();
            match random.below(12) {
                0 => r.emit(Draw::Fill { rect, radius: random.below(6) as f32, color }),
                1 => r.emit(Draw::Stroke { rect, radius: random.below(6) as f32, width: 1.0 + random.below(3) as f32, color }),
                2 => r.emit(Draw::Wedge { rect, start_rad: 0.25, end_rad: 2.5, color }),
                3 => {
                    let stops = [(0.0, color), (0.5, [0, 0, 0, 255]), (1.0, [9, 9, 9, 9])];
                    let n = 1 + random.below(3) as usize;
                    r.emit(Draw::Radial { rect, area: to_rect(random.rect()), radius: 3.0, stops: &stops[..n] });
                }
                4 | 5 => {
                    let at = random.rect();
                    let word = WORDS[random.below(4) as usize];
                    let clip = (random.below(3) == 0).then(|| random.rect());
                    let (size, strike) = (8 + random.at(10), random.below(4) == 0);
                    r.text(word, at.x, at.y, size, 400, false, strike, Face::Ui, 0.0, 0x336699, clip).unwrap();
                }
                6 => {
                    let bitmap = &bitmaps[random.below(bitmaps.len() as u32) as usize];
                    r.image(bitmap, random.rect(), Filter::Linear, 1.0, None, 0.0).unwrap();
                }
                7 => r.emit(Draw::Shadow { rect, radius: 2.0, offset: [1.0, 2.0], blur: 1.0 + random.below(4) as f32, spread: 0.0, inset: false, color }),
                8 => r.emit(Draw::Backdrop { rect, radius: 0.0, blur: 2.0 }),
                9 => {
                    let source = ElementRect { x: 0, y: random.at(120), w: SIZE[0] as i32, h: 10 + random.at(100) };
                    r.scroll(source, random.at(60) - 30);
                }
                10 if depth < 2 => {
                    r.push_clip(random.rect(), random.at(2) * 4);
                    paint(r, random, bitmaps, depth + 1);
                    r.pop_clip();
                }
                11 if depth < 2 => {
                    let bounds = random.rect();
                    let bounds = ElementRect { w: bounds.w + 4, h: bounds.h + 4, ..bounds };
                    let key = (random.below(2) == 0).then(|| (u64::from(random.below(3)) + 1, u64::from(random.below(2))));
                    let dst = (random.below(3) == 0)
                        .then(|| Rect { x: random.at(200) as f32, y: random.at(150) as f32, w: bounds.w as f32, h: bounds.h as f32 });
                    // Drawn or found kept, the group leaves the numbers after it as they were.
                    let mut inner = Random((random.0 ^ 0x5bd1_e995) | 1);
                    if r.begin_group(key, bounds, dst, 0.75, [0, 0, 0, 0]).unwrap() {
                        paint(r, &mut inner, bitmaps, depth + 1);
                        r.end_group().unwrap();
                    }
                }
                _ => r.emit(Draw::Fill { rect, radius: 0.0, color: [0, 0, 0, 255] }),
            }
        }
    }

    fn damage(random: &mut Random) -> Vec<ElementRect> {
        match random.below(5) {
            0 => Vec::new(),
            1 => vec![ElementRect { x: 0, y: 0, w: SIZE[0] as i32, h: SIZE[1] as i32 }],
            _ => (0..1 + random.below(3)).map(|_| random.rect()).collect(),
        }
    }

    /// Whether every recorded step spans the recorder's own arrays.
    fn consistent(r: &Recorder) -> bool {
        r.steps.iter().all(|step| match *step {
            Step::Pass { damage, draws, .. } => {
                damage.map_or(true, |damage| r.damage_arena.get(damage.range()).is_some())
                    && r.ops.get(draws.range()).is_some_and(|ops| {
                        ops.iter().all(|op| match *op {
                            Op::Text { glyphs, .. } => r.glyph_arena.get(glyphs.range()).is_some(),
                            Op::Radial { stops, .. } => r.stop_arena.get(stops.range()).is_some(),
                            _ => true,
                        })
                    })
            }
            Step::Scroll { .. } => true,
        })
    }

    /// Whether a test backend moves `source` by `dy`: by less than half its height.
    fn moves(source: Pixels, dy: i32) -> bool {
        dy.unsigned_abs() * 2 < source.h
    }

    /// What a backend was given, as text: the passes and scrolls in the order they are drawn,
    /// and the resource operations apart.
    #[derive(Default)]
    struct Log {
        draws: Vec<String>,
        resources: Vec<String>,
    }

    impl Log {
        fn resource(&mut self, op: Resource<'_>) {
            self.resources.push(match op {
                Resource::Write { id, region, stride, bytes } => format!("write {id:?} {region:?} {stride} {}", bytes.len()),
                op => format!("{op:?}"),
            });
        }

        fn pass(&mut self, pass: &Pass<'_>) {
            self.draws.push(format!("{pass:?}"));
        }

        fn scroll(&mut self, source: Pixels, dy: i32) -> bool {
            let moved = moves(source, dy);
            self.draws.push(format!("scroll {source:?} by {dy}: {moved}"));
            moved
        }
    }

    fn acquired(pending: &Cell<u32>) -> Acquire {
        match pending.get() {
            0 => Acquire::Ready(Contents::Previous),
            n => {
                pending.set(n - 1);
                Acquire::Pending
            }
        }
    }

    macro_rules! mock_backend_common {
        () => {
            fn limits(&self) -> Limits { LIMITS }
            fn configure(&mut self, _: &Config) -> Result<Pacing, Error> { Ok(Pacing::HostTimed) }
            fn accepts(&self, _: Format, _: Usage) -> bool { true }
            fn resource(&mut self, op: Resource<'_>) -> Status { self.log.resource(op); Ok(()) }
            fn acquire(&mut self) -> Result<Acquire, Error> { Ok(acquired(&self.pending)) }
            fn abort(&mut self) { self.log.draws.push("abort".into()); }
        };
    }

    /// Reads every pass where it is lent: through the default `submit_batch` when the recorder
    /// hands a batch.
    #[derive(Default)]
    struct Lending {
        log: Log,
        pending: Rc<Cell<u32>>,
    }

    impl Lending {
        fn new() -> Self { Self::default() }
    }

    impl Backend for Lending {
        mock_backend_common!();
        fn try_scroll(&mut self, source: Pixels, dy: i32) -> Result<bool, Error> {
            Ok(self.log.scroll(source, dy))
        }
        fn submit(&mut self, pass: Pass<'_>) -> Status {
            self.log.pass(&pass);
            Ok(())
        }
        fn present(&mut self, _: &[Pixels]) -> Status {
            self.log.draws.push("present".into());
            Ok(())
        }
    }

    /// Takes each batch and reads it only once the frame is presented, as the D3D11 job does,
    /// giving back in its place an emptied one of those it read before.
    #[derive(Default)]
    struct Taking {
        log: Log,
        pending: Rc<Cell<u32>>,
        held: Vec<Batch>,
        spare: Vec<Batch>,
        taken: usize,
        // Fails the next batch: `Some(false)` leaving it as given, `Some(true)` keeping it anyway.
        fail: Option<bool>,
    }

    impl Taking {
        fn new() -> Self { Self::default() }
    }

    impl Backend for Taking {
        mock_backend_common!();
        // Everything comes in batches: a lent pass or scroll fails the test.
        fn try_scroll(&mut self, _: Pixels, _: i32) -> Result<bool, Error> {
            Err(Error::InvalidArgument("a scroll was lent"))
        }
        fn submit(&mut self, _: Pass<'_>) -> Status {
            Err(Error::InvalidArgument("a pass was lent"))
        }
        fn submit_batch(&mut self, batch: &mut Batch, unscrolled: &mut Vec<Pixels>) -> Status {
            if let Some(keep) = self.fail.take() {
                if keep {
                    // Kept as it came, not emptied: the recorder empties what it gets back.
                    let back = self.spare.pop().unwrap_or_default();
                    self.spare.push(std::mem::replace(batch, back));
                }
                return Err(Error::Driver { operation: "a test backend failing on purpose", code: 1 });
            }
            for step in &batch.steps {
                if let Sent::Scroll { source, dy } = *step {
                    if !moves(source, dy) {
                        unscrolled.push(source);
                    }
                }
            }
            let back = self.spare.pop().unwrap_or_default();
            self.held.push(std::mem::replace(batch, back));
            self.taken += 1;
            Ok(())
        }
        fn present(&mut self, _: &[Pixels]) -> Status {
            for mut batch in self.held.drain(..) {
                for step in &batch.steps {
                    match *step {
                        Sent::Pass { target, origin, load, damage, draws } => {
                            let draws: Vec<Draw<'_>> = batch.ops[draws.range()].iter().map(|op| batch.draw(op)).collect();
                            let damage = &batch.damage[damage.range()];
                            self.log.pass(&Pass { target, origin, load, damage, draws: &draws });
                        }
                        Sent::Scroll { source, dy } => {
                            self.log.scroll(source, dy);
                        }
                    }
                }
                batch.clear();
                self.spare.push(batch);
            }
            self.log.draws.push("present".into());
            Ok(())
        }
    }

    /// The submit from before batches: every pass lent, one call each.
    fn send(r: &mut Recorder, frame: &mut Frame<'_>, lent: bool) -> Vec<ElementRect> {
        if !lent {
            return r.submit(frame).unwrap();
        }
        r.upload(frame).unwrap();
        let mut failed = std::mem::take(&mut r.repaint);
        r.lend(frame, &mut failed).unwrap();
        r.batches = 0;
        failed
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    struct Went {
        pending: bool,
        discarded: bool,
        resubmitted: bool,
        /// The scene held nothing valid when the frame was sent: only what was handed says
        /// that a second submit keeps it.
        blank: bool,
    }

    /// One frame as the host makes it (`external::finish`): recordings sealed, now and then a
    /// discard or acquisitions answered pending, the submit, a second one after repainting the
    /// scrolls not made, the present. `lent`: submitted as before batches.
    fn run_frame(
        r: &mut Recorder, backend: &mut dyn Backend, pending: &Cell<u32>, seed: u64, lent: bool, bitmaps: &[Rc<Bitmap>],
    ) -> Went {
        let mut random = Random(seed | 1);
        let mut went = Went::default();
        for _ in 0..1 + random.below(3) {
            paint(r, &mut random, bitmaps, 0);
            r.seal(&damage(&mut random));
            assert!(consistent(r));
        }
        if random.below(6) == 0 {
            r.discard();
            assert!(r.steps.is_empty() && r.ops.is_empty() && r.glyph_arena.is_empty());
            assert!(r.stop_arena.is_empty() && r.damage_arena.is_empty());
            paint(r, &mut random, bitmaps, 0);
            r.seal(&[ElementRect { x: 0, y: 0, w: SIZE[0] as i32, h: SIZE[1] as i32 }]);
            assert!(consistent(r));
            went.discarded = true;
        }
        pending.set(if random.below(4) == 0 { 1 + random.below(2) } else { 0 });
        while pending.get() > 0 {
            let recorded = (r.steps.len(), r.ops.len(), r.glyph_arena.len(), r.stop_arena.len());
            assert!(Frame::acquire(&mut *backend).unwrap().is_none());
            // Nothing was handed: what was recorded stays, and the next recording joins it.
            assert_eq!((r.steps.len(), r.ops.len(), r.glyph_arena.len(), r.stop_arena.len()), recorded);
            paint(r, &mut random, bitmaps, 0);
            r.seal(&damage(&mut random));
            assert!(consistent(r));
            went.pending = true;
        }
        let (_, mut frame) = Frame::acquire(&mut *backend).unwrap().unwrap();
        went.blank = !r.scene_valid;
        let unscrolled = send(r, &mut frame, lent);
        assert!(consistent(r));
        if !unscrolled.is_empty() {
            for rect in &unscrolled {
                r.emit(Draw::Fill { rect: to_rect(*rect), radius: 0.0, color: [7, 7, 7, 255] });
                r.text("again", rect.x, rect.y, 10, 600, false, false, Face::Ui, 0.0, 0x202020, Some(*rect)).unwrap();
            }
            r.seal(&unscrolled);
            send(r, &mut frame, lent);
            assert!(consistent(r));
            went.resubmitted = true;
        }
        frame.present(&[]).unwrap();
        r.presented(backend).unwrap();
        assert!(consistent(r));
        went
    }

    fn same(a: &[String], b: &[String], what: &str) {
        for (i, (a, b)) in a.iter().zip(b).enumerate() {
            assert_eq!(a, b, "{what} {i}");
        }
        assert_eq!(a.len(), b.len(), "{what}");
    }

    // The same frames go to a backend three ways: lent pass by pass as before batches, handed
    // to a backend that reads them in place, and handed to one that keeps them until the present
    // and gives back other arrays. All three backends must be given the same.
    #[test]
    fn scaled_boxes_share_their_edges_and_keep_their_hairlines() {
        for scale in [0.75, 1.0, 1.125, 1.25] {
            for x in 0..40 {
                let (a, b) = (ElementRect { x, y: 0, w: 5, h: 9 }, ElementRect { x: x + 5, y: 0, w: 7, h: 9 });
                let (a, b) = (scaled(a, scale), scaled(b, scale));
                assert_eq!(a.x + a.w, b.x, "at {x}, scale {scale}");
                assert_eq!(scaled(ElementRect { x, y: 3, w: 1, h: 20 }, scale).w, 1);
            }
        }
        assert_eq!(scaled(ElementRect { x: 0, y: 0, w: 801, h: 40 }, 1.25), ElementRect { x: 0, y: 0, w: 1001, h: 50 });
        assert!(scaled(UNCLIPPED, 3.0).w > 1 << 30);
    }

    #[test]
    fn a_scaled_recorder_draws_larger_and_measures_in_layout_px() {
        start_for_test([200, 100]);
        scale_for_test(1.25);
        crate::raster::fill(ElementRect { x: 8, y: 4, w: 40, h: 20 }, 0xFF0000);
        with(|record| {
            assert!(record.ops.contains(&Op::Fill { rect: Rect { x: 10.0, y: 5.0, w: 50.0, h: 25.0 }, radius: 0.0, color: [255, 0, 0, 255] }));
            // The engine was asked at 1.25 the size: 10 px of its text take 8 of the layout.
            assert_eq!(record.measure("ab", 10, 400, false, false, Face::Ui, 0.0), (8, 8));
            assert!(!record.tapes());
            record.scroll(ElementRect { x: 0, y: 0, w: 50, h: 50 }, 3);
            assert_eq!(record.repaint, [ElementRect { x: 0, y: 0, w: 50, h: 50 }]);
        });
        stop();
    }

    #[test]
    fn small_pictures_share_a_texture_and_keep_their_edge() {
        start_for_test([200, 100]);
        let shown = |identity: u64, side: u32| {
            let rect = ElementRect { x: 0, y: 0, w: side as i32, h: side as i32 };
            let pixels = Arc::new((0..side * side).collect::<Vec<u32>>());
            with(|record| record.draw_cached_image(identity, rect, None, 0.0, || Some(([side, side], pixels))));
            with(|record| match record.ops.last() {
                Some(&Op::Image { id, src, .. }) => (id, src),
                other => panic!("no picture drawn: {other:?}"),
            }).unwrap()
        };
        let (first, second, large) = (shown(1, 2), shown(2, 16), shown(3, PAGED_PICTURE + 1));
        assert_eq!((first.0, first.1), (second.0, Pixels { x: 1, y: 1, w: 2, h: 2 }));
        // A taller one starts a row of its own, below the edge of the row before.
        assert_eq!(second.1, Pixels { x: 1, y: 6, w: 16, h: 16 });
        assert!(large.0 != first.0 && large.1 == whole([PAGED_PICTURE + 1; 2]));
        assert_eq!(shown(1, 2), first);
        with(|record| {
            let cell = record.uploads.iter().find_map(|upload| match upload {
                Upload::Write { data: UploadData::Pixels(cell), region, .. } if region.w == 4 => Some(cell.clone()),
                _ => None,
            });
            assert_eq!(cell.unwrap(), [0, 0, 1, 1, 0, 0, 1, 1, 2, 2, 3, 3, 2, 2, 3, 3]);
        });
        stop();
    }

    /// One glyph of four pixels: gray, only alpha, subpixels with the largest as alpha, empty.
    struct Subpixels;

    const SUBPIXEL_PARAMS: LcdParams = LcdParams { gamma_ratios: [0.5; 4], contrast: 0.5, gray_contrast: 0.75, level: 1.0 };

    impl Engine for Subpixels {
        fn measure(&mut self, _: &str, _: Style) -> (i32, i32) {
            (4, 1)
        }

        fn layout(&mut self, _: &str, _: Style, out: &mut Vec<GlyphOut>) -> std::io::Result<()> {
            out.push(GlyphOut::Glyph { key: GlyphKey(1), x: 0, y: 0 });
            Ok(())
        }

        fn rasterize(&mut self, _: GlyphKey) -> Option<text::Mask> {
            let pixels = vec![0x8080_8080, 0x5a00_0000, 0xf0f0_7800, 0];
            Some(text::Mask { left: 0, top: 0, width: 4, height: 1, pixels })
        }

        fn lcd_params(&self) -> LcdParams {
            SUBPIXEL_PARAMS
        }
    }

    fn gray_text() -> Recorder {
        let mut r = Recorder::new(1, LIMITS, SIZE, Formats { glyph: Format::Mask8, ..FORMATS }, Box::new(Subpixels));
        r.text("a", 0, 0, 10, 400, false, false, Face::Ui, 0.0, 0x336699, None).unwrap();
        r
    }

    #[test]
    fn gray_glyphs_carry_the_text_parameters() {
        let r = gray_text();
        assert!(r.ops.iter().any(|op| matches!(op, Op::Text { lcd: true, .. })));
        assert_eq!(r.lcd, SUBPIXEL_PARAMS);
        assert_eq!(r.glyph_arena.iter().map(|glyph| glyph.kind).collect::<Vec<_>>(), [GlyphKind::Coverage]);
    }

    #[test]
    fn a_gray_page_holds_the_mean_of_the_subpixels() {
        let r = gray_text();
        let bytes = r.uploads.iter().find_map(|upload| match upload {
            Upload::Write { data: UploadData::Bytes(bytes), .. } => Some(bytes.clone()),
            _ => None,
        });
        // The glyph lies in a 1px border: its row is the second of three, six pixels wide.
        assert_eq!(bytes.unwrap()[6..12], [0, 0x80, 0x5a, 120, 0, 0]);
    }

    #[test]
    fn handed_frames_draw_what_lent_frames_draw() {
        let bitmaps = bitmaps();
        let (mut old, mut lent, mut taken) = ((recorder(), Lending::new()), (recorder(), Lending::new()), (recorder(), Taking::new()));
        let mut kept = Log::default();
        let mut went = Vec::new();
        let mut handed = 0;
        for frame in 0..96u64 {
            if frame == 48 {
                // A recreated device: the recorder rebinds, and the new backend has no arrays yet.
                for r in [&mut old.0, &mut lent.0, &mut taken.0] {
                    r.rebind(LIMITS, SIZE, FORMATS);
                }
                let before = std::mem::replace(&mut taken.1, Taking::new());
                handed += before.taken;
                kept.draws.extend(before.log.draws);
                kept.resources.extend(before.log.resources);
            }
            let seed = (frame + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            let pending = old.1.pending.clone();
            let this = run_frame(&mut old.0, &mut old.1, &pending, seed, true, &bitmaps);
            let pending = lent.1.pending.clone();
            assert_eq!(run_frame(&mut lent.0, &mut lent.1, &pending, seed, false, &bitmaps), this);
            let pending = taken.1.pending.clone();
            assert_eq!(run_frame(&mut taken.0, &mut taken.1, &pending, seed, false, &bitmaps), this);
            went.push(this);
        }
        handed += taken.1.taken;
        kept.draws.extend(std::mem::take(&mut taken.1.log.draws));
        kept.resources.extend(std::mem::take(&mut taken.1.log.resources));
        same(&old.1.log.draws, &lent.1.log.draws, "lent draw");
        same(&old.1.log.draws, &kept.draws, "kept draw");
        same(&old.1.log.resources, &lent.1.log.resources, "lent resource");
        same(&old.1.log.resources, &kept.resources, "kept resource");
        // What the frames held, so that the comparison is about something.
        let drawn = old.1.log.draws.join("\n");
        for part in ["Text {", "lcd: Some", "Radial {", "Image {", "Texture(", "PushClip", "Shadow {", ": true", ": false"] {
            assert!(drawn.contains(part), "no frame drew {part}");
        }
        assert!(went.iter().any(|w| w.pending) && went.iter().any(|w| w.discarded) && went.iter().any(|w| w.resubmitted));
        assert!(went.iter().any(|w| w.blank && w.resubmitted), "no blank scene was sent twice");
        assert!(handed > went.len() / 2);
    }

    // A failed hand leaves the frame to the recorder, which sends it with the next frame. A
    // backend that keeps the arrays and fails anyway takes the frame with it: the recorder drops
    // it rather than read arrays that went away, and records on.
    #[test]
    fn a_failed_hand_leaves_the_recorder_consistent() {
        let bitmaps = bitmaps();
        let (mut r, mut backend) = (recorder(), Taking::new());
        let whole = [ElementRect { x: 0, y: 0, w: SIZE[0] as i32, h: SIZE[1] as i32 }];
        let mut random = Random(0x0123_4567_89ab_cdef);
        let mut record = |r: &mut Recorder| {
            paint(r, &mut random, &bitmaps, 0);
            r.text("kept", 4, 4, 12, 400, false, true, Face::Ui, 0.0, 0x102030, None).unwrap();
            r.seal(&whole);
        };
        for keep in [false, true] {
            record(&mut r);
            let recorded = (r.steps.len(), r.ops.len(), r.glyph_arena.len(), r.stop_arena.len(), r.damage_arena.len());
            let passes = r.steps.iter().filter(|step| matches!(step, Step::Pass { damage: Some(_), .. })).count();
            backend.fail = Some(keep);
            {
                let (_, mut frame) = Frame::acquire(&mut backend).unwrap().unwrap();
                assert!(r.submit(&mut frame).is_err());
            }
            assert!(consistent(&r));
            let shown = backend.log.draws.len();
            if keep {
                assert!(r.steps.is_empty() && r.ops.is_empty() && r.glyph_arena.is_empty());
                record(&mut r);
            } else {
                let now = (r.steps.len(), r.ops.len(), r.glyph_arena.len(), r.stop_arena.len(), r.damage_arena.len());
                assert_eq!(now, recorded);
            }
            let (_, mut frame) = Frame::acquire(&mut backend).unwrap().unwrap();
            r.submit(&mut frame).unwrap();
            frame.present(&[]).unwrap();
            r.presented(&mut backend).unwrap();
            assert!(consistent(&r) && r.steps.is_empty());
            let sent = backend.log.draws[shown..].iter().filter(|line| line.starts_with("Pass {")).count();
            if !keep {
                assert_eq!(sent, passes);
            }
            assert!(sent > 0 && backend.log.draws[shown..].iter().any(|line| line.contains("Text {")));
        }
    }

    // Where each array of the recorder and the backend lives, and what it can hold.
    fn arrays(r: &Recorder, backend: &Taking) -> Vec<(usize, usize)> {
        let mut all = vec![
            (r.batch_steps.as_ptr() as usize, r.batch_steps.capacity()),
            (r.ops.as_ptr() as usize, r.ops.capacity()),
            (r.glyph_arena.as_ptr() as usize, r.glyph_arena.capacity()),
            (r.stop_arena.as_ptr() as usize, r.stop_arena.capacity()),
            (r.damage_arena.as_ptr() as usize, r.damage_arena.capacity()),
        ];
        for batch in backend.held.iter().chain(&backend.spare) {
            all.extend([
                (batch.steps.as_ptr() as usize, batch.steps.capacity()),
                (batch.ops.as_ptr() as usize, batch.ops.capacity()),
                (batch.glyphs.as_ptr() as usize, batch.glyphs.capacity()),
                (batch.stops.as_ptr() as usize, batch.stops.capacity()),
                (batch.damage.as_ptr() as usize, batch.damage.capacity()),
            ]);
        }
        all.sort_unstable();
        all
    }

    // The same frames again and again: once each array has held the largest of them, the
    // arrays only change hands. None grows, none is let go of, and none is made.
    #[test]
    fn handed_arrays_come_back_and_are_reused_without_growing() {
        let bitmaps = bitmaps();
        let (mut r, mut backend) = (recorder(), Taking::new());
        let pending = backend.pending.clone();
        let seeds: Vec<u64> = (1..=10u64).map(|i| i.wrapping_mul(0x2545_f491_4f6c_dd1d)).collect();
        let mut warm = None;
        for round in 0..24 {
            for &seed in &seeds {
                run_frame(&mut r, &mut backend, &pending, seed, false, &bitmaps);
            }
            let now = arrays(&r, &backend);
            if round == 15 {
                warm = Some(now);
            } else if round > 15 {
                assert_eq!(Some(&now), warm.as_ref(), "round {round}");
            }
        }
        assert!(backend.taken > seeds.len());
        // What the recorder refills came back with its capacity.
        assert!(r.ops.capacity() > 0 && r.glyph_arena.capacity() > 0 && r.damage_arena.capacity() > 0);
    }
}