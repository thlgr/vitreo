use super::backend::WgpuBackend;
use super::conformance::offscreen;
use super::worker::Counted;
use vitreo_core::render::{
    Acquire, Backend, Batch, Color, Config, Filter, Format, Glyph, GlyphKind, Id, Load, Op, Pixels, PresentMode,
    Rect, Resource, Size, Span, Step, Target, Usage,
};

const SIZE: Size = [640, 480];
const WHOLE: Pixels = Pixels { x: 0, y: 0, w: 640, h: 480 };
const PAGE: u32 = 256;
const GRAY: Color = [40, 40, 40, 255];
const WHITE: Color = [255; 4];

fn id(slot: u64) -> Id {
    Id::from_parts(1, 1, slot)
}

fn setup_with_glyph_page() -> Option<(WgpuBackend, Id)> {
    let mut backend = offscreen()?;
    let config = Config { size: SIZE, mode: PresentMode::Vsync, background: 0, live_resize: false };
    backend.configure(&config).unwrap();
    let atlas = id(1);
    let bytes = vec![255; (PAGE * PAGE) as usize];
    let uploaded = backend.create_sampled_with_data(atlas, [PAGE; 2], Format::Mask8, PAGE as usize, &bytes);
    assert_eq!(uploaded, Ok(true));
    assert_eq!(backend.counted().unwrap().uploads, 1);
    Some((backend, atlas))
}

fn acquire(backend: &mut WgpuBackend) {
    assert!(matches!(backend.acquire(), Ok(Acquire::Ready(_))));
}

fn submit(backend: &mut WgpuBackend, mut batch: Batch) {
    let mut unscrolled = Vec::new();
    backend.submit_batch(&mut batch, &mut unscrolled).unwrap();
    assert!(unscrolled.is_empty());
}

fn run_frame(backend: &mut WgpuBackend, batch: Batch, damage: Pixels) -> Counted {
    acquire(backend);
    submit(backend, batch);
    backend.present(&[damage]).unwrap();
    backend.counted().unwrap()
}

fn to_rect(pixels: Pixels) -> Rect {
    Rect { x: pixels.x as f32, y: pixels.y as f32, w: pixels.w as f32, h: pixels.h as f32 }
}

fn fill_op(pixels: Pixels, radius: f32) -> Op {
    Op::Fill { rect: to_rect(pixels), radius, color: GRAY }
}

fn text_op(batch: &mut Batch, atlas: Id, x: i32, y: i32) -> Op {
    let start = batch.glyphs.len() as u32;
    batch.glyphs.extend((0..12).map(|index| {
        let src = Pixels { x: index * 10, y: 0, w: 8, h: 12 };
        let dst = to_rect(Pixels { x: x + index * 9, y, ..src });
        Glyph { atlas, src, dst, kind: GlyphKind::Coverage }
    }));
    Op::Text { glyphs: Span { start, len: 12 }, color: WHITE, lcd: false }
}

fn push_pass(batch: &mut Batch, target: Target, load: Load, damage: Pixels, ops: &[Op]) {
    let draws = Span { start: batch.ops.len() as u32, len: ops.len() as u32 };
    batch.ops.extend_from_slice(ops);
    let span = Span { start: batch.damage.len() as u32, len: 1 };
    batch.damage.push(damage);
    batch.steps.push(Step::Pass { target, origin: [0, 0], load, damage: span, draws });
}

#[track_caller]
fn assert_budget(counted: &Counted, draws: u64, passes: u64, copies: u64) {
    assert!(counted.draws <= draws, "more than {draws} draws: {counted:?}");
    assert!(counted.passes <= passes, "more than {passes} passes: {counted:?}");
    assert!(counted.copies <= copies, "more than {copies} copies: {counted:?}");
    assert_eq!((counted.uploads, counted.textures), (0, 0), "a warm frame uploads and makes nothing: {counted:?}");
}

#[test]
fn a_page_of_glyphs_is_uploaded_once() {
    let Some((mut backend, atlas)) = setup_with_glyph_page() else { return };
    let mut paint = || {
        let mut batch = Batch::default();
        let ops = [fill_op(WHOLE, 0.0), text_op(&mut batch, atlas, 20, 20)];
        push_pass(&mut batch, Target::Scene, Load::Keep, WHOLE, &ops);
        run_frame(&mut backend, batch, WHOLE)
    };
    paint();
    assert_budget(&paint(), 1, 1, 0);
}

#[test]
fn a_scrolled_list_draws_only_the_uncovered_rows() {
    let Some((mut backend, atlas)) = setup_with_glyph_page() else { return };
    let list = Pixels { x: 20, y: 40, w: 400, h: 400 };
    let strip = Pixels { y: 380, h: 60, ..list };
    let mut scroll = || {
        let mut batch = Batch::default();
        batch.steps.push(Step::Scroll { source: list, dy: -60 });
        let mut ops = vec![Op::PushClip { rect: to_rect(list), radius: 0.0 }];
        for y in [380, 400, 420] {
            ops.push(fill_op(Pixels { y, h: 20, ..list }, 0.0));
            ops.push(text_op(&mut batch, atlas, 30, y + 4));
        }
        ops.push(Op::PopClip);
        push_pass(&mut batch, Target::Scene, Load::Keep, strip, &ops);
        run_frame(&mut backend, batch, list)
    };
    scroll();
    assert_budget(&scroll(), 1, 1, 2);
}

#[test]
fn a_dialog_that_fades_in_makes_its_layer_once() {
    let Some((mut backend, atlas)) = setup_with_glyph_page() else { return };
    let format = [Format::Bgra8, Format::Rgba8]
        .into_iter()
        .find(|&format| backend.accepts(format, Usage::RenderAndSample))
        .unwrap();
    let panel = Pixels { x: 120, y: 90, w: 400, h: 300 };
    for index in 0..10 {
        let layer = id(2 + index);
        acquire(&mut backend);
        backend.resource(Resource::Create { id: layer, size: SIZE, format, usage: Usage::RenderAndSample }).unwrap();
        let mut batch = Batch::default();
        // Draw the scene first so the layer's full clear cannot merge with an upfront clear at creation.
        push_pass(&mut batch, Target::Scene, Load::Keep, WHOLE, &[fill_op(WHOLE, 0.0)]);
        let ops = [fill_op(panel, 12.0), text_op(&mut batch, atlas, 140, 110)];
        push_pass(&mut batch, Target::Texture(layer), Load::Clear([0; 4]), WHOLE, &ops);
        let opacity = (index + 1) as f32 / 10.0;
        let shown = Op::Image {
            id: layer,
            src: WHOLE,
            dst: to_rect(WHOLE),
            filter: Filter::Linear,
            opacity,
            tint: None,
            invert: 0.0,
        };
        push_pass(&mut batch, Target::Scene, Load::Keep, WHOLE, &[shown]);
        submit(&mut backend, batch);
        backend.present(&[WHOLE]).unwrap();
        backend.resource(Resource::Destroy(layer)).unwrap();
        let counted = backend.counted().unwrap();
        if index > 0 {
            assert_budget(&counted, 3, 3, 0);
        }
    }
}

#[test]
fn a_typed_letter_is_one_draw() {
    let Some((mut backend, atlas)) = setup_with_glyph_page() else { return };
    let line = Pixels { x: 40, y: 60, w: 140, h: 24 };
    let mut letter = || {
        let mut batch = Batch::default();
        let caret = Pixels { x: 150, y: 63, w: 1, h: 18 };
        let ops = [
            Op::PushClip { rect: to_rect(line), radius: 0.0 },
            fill_op(line, 0.0),
            text_op(&mut batch, atlas, 44, 66),
            fill_op(caret, 0.0),
            Op::PopClip,
        ];
        push_pass(&mut batch, Target::Scene, Load::Keep, line, &ops);
        run_frame(&mut backend, batch, line)
    };
    letter();
    assert_budget(&letter(), 1, 1, 0);
}

#[test]
fn a_small_backdrop_uses_joined_kernel_passes() {
    let Some((mut backend, _)) = setup_with_glyph_page() else { return };
    let panel = Pixels { x: 80, y: 60, w: 200, h: 120 };
    let mut blur = || {
        let mut batch = Batch::default();
        let ops = [Op::Backdrop { rect: to_rect(panel), radius: 0.0, blur: 2.0 }];
        push_pass(&mut batch, Target::Scene, Load::Keep, panel, &ops);
        run_frame(&mut backend, batch, panel)
    };
    blur();
    assert_budget(&blur(), 3, 3, 1);
}
