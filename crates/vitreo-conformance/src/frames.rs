//! Resources, refusals and the state of the frame.
use crate::bench::{place, twice, Bench, Work, GENERATION, WINDOW};
use crate::tools::{fill, over, pattern, pixels, rect, within, BLACK, BLUE, GREEN, NOTHING, RED, TEAL, WHITE};
use crate::Make;
use std::time::Duration;
use vitreo_core::render::{
    Contents, Draw, Error, Glyph, GlyphKind, Id, Load, Pass, Resource, Status, Target, Usage,
};

const SCENE: [u32; 2] = [64, 64];
const SIZE: [u32; 2] = [16, 16];

#[track_caller]
fn refused(bench: &mut Bench, what: &str, status: Status) {
    assert!(matches!(status, Err(Error::InvalidArgument(_))), "{what} gave {status:?}");
    bench.paint(Load::Clear(WHITE), &[fill(rect(8, 8, 8, 8), TEAL)]);
    bench.shot().expect(&format!("a pass after {what} was refused"), 0, |x, y| {
        if within(pixels(8, 8, 8, 8), x, y) { TEAL } else { WHITE }
    });
}

fn try_pass(bench: &mut Bench, target: Target, draws: &[Draw<'_>]) -> Status {
    let damage = [pixels(0, 0, SIZE[0], SIZE[1])];
    let pass = Pass { target, origin: [0, 0], load: Load::Clear(BLACK), damage: &damage, draws };
    bench.run(&[Work::Pass(pass)]).map(drop)
}

pub fn a_texture_destroyed_after_its_draw_was_drawn(make: Make) {
    twice(make, SCENE, |bench| {
        let picture = bench.picture(SCENE, pattern);
        let layer = bench.layer(SIZE);
        bench.paint(Load::Clear(WHITE), &[place(picture, SCENE, [0, 0])]);
        bench.paint_layer(layer, SIZE, [0, 0], Load::Clear(RED), &[]);
        bench.paint(Load::Keep, &[place(layer, SIZE, [40, 40])]);
        bench.destroy(picture);
        bench.destroy(layer);
        // One of the same size may take over the memory of the last.
        let next = bench.layer(SIZE);
        bench.paint_layer(next, SIZE, [0, 0], Load::Clear(BLUE), &[]);
        bench.shot().expect("both were destroyed", 0, |x, y| {
            if within(pixels(40, 40, 16, 16), x, y) { RED } else { pattern(x, y) }
        });
        let status = try_pass(bench, Target::Scene, &[place(picture, SCENE, [0, 0])]);
        refused(bench, "an image that was destroyed", status);
        let status = try_pass(bench, Target::Texture(layer), &[]);
        refused(bench, "a target that was destroyed", status);
        let status = bench.resource(Resource::Destroy(picture));
        refused(bench, "a second destroy", status);
    });
}

pub fn ids_of_another_window_or_generation_are_refused(make: Make) {
    twice(make, SCENE, |bench| {
        let own = bench.picture(SIZE, |_, _| GREEN);
        let format = bench.color_format(Usage::Sampled);
        for (name, id) in [
            ("another window", Id::from_parts(WINDOW + 1, GENERATION, own.slot())),
            ("an old generation", Id::from_parts(WINDOW, GENERATION - 1, own.slot())),
        ] {
            let status = bench.resource(Resource::Create { id, size: SIZE, format, usage: Usage::Sampled });
            refused(bench, &format!("a create for {name}"), status);
            let region = pixels(0, 0, 1, 1);
            let status = bench.resource(Resource::Write { id, region, stride: 4, bytes: &[0; 4] });
            refused(bench, &format!("a write for {name}"), status);
            let status = bench.resource(Resource::Destroy(id));
            refused(bench, &format!("a destroy for {name}"), status);
            let status = try_pass(bench, Target::Scene, &[place(id, SIZE, [0, 0])]);
            refused(bench, &format!("an image of {name}"), status);
            let status = try_pass(bench, Target::Texture(id), &[]);
            refused(bench, &format!("a target of {name}"), status);
        }
        bench.paint(Load::Clear(WHITE), &[place(own, SIZE, [0, 0])]);
        bench.shot().expect("the window's own texture", 0, |x, y| if x < 16 && y < 16 { GREEN } else { WHITE });
    });
}

pub fn a_pass_does_not_read_its_own_target(make: Make) {
    twice(make, SCENE, |bench| {
        let layer = bench.layer(SIZE);
        bench.paint_layer(layer, SIZE, [0, 0], Load::Clear(GREEN), &[]);
        let status = try_pass(bench, Target::Texture(layer), &[place(layer, SIZE, [0, 0])]);
        refused(bench, "an image of the pass's own target", status);
        let glyphs = [Glyph { atlas: layer, src: pixels(0, 0, 8, 8), dst: rect(0, 0, 8, 8), kind: GlyphKind::Color }];
        let status = try_pass(bench, Target::Texture(layer), &[Draw::Text { glyphs: &glyphs, color: BLACK, lcd: None }]);
        refused(bench, "a glyph of the pass's own target", status);
        bench.paint(Load::Clear(WHITE), &[place(layer, SIZE, [0, 0])]);
        bench.shot().expect("the layer is as it was", 0, |x, y| if x < 16 && y < 16 { GREEN } else { WHITE });
    });
}

pub fn a_pass_with_an_unknown_id_is_refused(make: Make) {
    twice(make, SCENE, |bench| {
        let picture = bench.picture(SIZE, |_, _| GREEN);
        let unknown = bench.id();
        let status = try_pass(bench, Target::Scene, &[fill(rect(0, 0, 64, 64), RED), place(unknown, SIZE, [0, 0])]);
        refused(bench, "an unknown image", status);
        let status = try_pass(bench, Target::Texture(unknown), &[]);
        refused(bench, "an unknown target", status);
        let status = try_pass(bench, Target::Texture(picture), &[]);
        refused(bench, "a target that is only sampled", status);
        let status = try_pass(bench, Target::Scene, &[place(picture, [17, 16], [0, 0])]);
        refused(bench, "a part outside of its image", status);
    });
}

pub fn a_frame_is_acquired_once_and_before_drawing(make: Make) {
    twice(make, SCENE, |bench| {
        assert!(bench.backend().acquire().is_err(), "a second acquire within a frame");
        bench.paint(Load::Clear(TEAL), &[]);
        bench.shot().expect("the frame goes on", 0, |_, _| TEAL);
        bench.abort();
        let status = try_pass(bench, Target::Scene, &[]);
        assert!(status.is_err(), "a pass without a frame");
        assert!(bench.backend().present(&[]).is_err(), "a present without a frame");
        bench.acquire();
        bench.paint(Load::Clear(BLUE), &[]);
        bench.shot().expect("the next frame", 0, |_, _| BLUE);
    });
}

pub fn an_abort_or_another_size_forgets_the_scene(make: Make) {
    twice(make, SCENE, |bench| {
        let image = bench.picture(SIZE, |_, _| GREEN);
        bench.paint(Load::Clear(TEAL), &[]);
        bench.abort();
        assert_eq!(bench.acquire(), Contents::Unknown, "after an abort");
        bench.abort();
        for size in [[80, 48], [33, 71]] {
            bench.configure(size);
            assert_eq!(bench.acquire(), Contents::Unknown, "after the size changed to {size:?}");
            let corner = pixels(size[0] as i32 - 16, size[1] as i32 - 16, 16, 16);
            bench.paint(Load::Clear(WHITE), &[place(image, SIZE, [corner.x, corner.y])]);
            bench.shot().expect("textures outlive the size", 0, |x, y| {
                if within(corner, x, y) { GREEN } else { WHITE }
            });
            bench.abort();
        }
    });
}

/// How long to wait for a frame after a present. A window nobody sees may never get one.
const AFTER_PRESENT: Duration = Duration::from_secs(1);

// What these two read is not compared between the ways of submitting: which frames come back,
// and with what, is the system's choice.
pub fn a_kept_scene_is_the_one_presented(make: Make) {
    twice(make, SCENE, |bench| {
        let base = bench.picture(SCENE, pattern);
        let color = [0, 0, 0, 100];
        bench.paint(Load::Keep, &[place(base, SCENE, [0, 0])]);
        let mut damage = bench.whole();
        for step in 0..6 {
            bench.present(&[damage]);
            // Every frame darkens a square of its own, and the ones before have to stay.
            let expected = |x, y| {
                let dark = y < 8 && x / 8 < step;
                if dark { over(pattern(x, y), color) } else { pattern(x, y) }
            };
            match bench.acquire_within(AFTER_PRESENT) {
                Some(Contents::Previous) => bench.look().expect(&format!("kept by frame {step}"), 1, expected),
                Some(Contents::Unknown) => {
                    bench.paint(Load::Keep, &[place(base, SCENE, [0, 0]), fill(rect(0, 0, step * 8, 8), color)]);
                    damage = bench.whole();
                    bench.present(&[damage]);
                    if bench.acquire_within(AFTER_PRESENT) != Some(Contents::Previous) {
                        return;
                    }
                }
                None => return,
            }
            damage = pixels(step * 8, 0, 8, 8);
            bench.paint_in(Load::Keep, &[damage], &[fill(rect(0, 0, 64, 64), color)]);
        }
    });
}

pub fn a_present_may_have_no_damage(make: Make) {
    twice(make, SCENE, |bench| {
        bench.paint(Load::Clear(TEAL), &[]);
        for _ in 0..3 {
            bench.present(&[]);
            let Some(contents) = bench.acquire_within(AFTER_PRESENT) else { return };
            if contents == Contents::Previous {
                bench.look().expect("nothing was drawn since", 0, |_, _| TEAL);
            }
            bench.paint(Load::Clear(TEAL), &[fill(rect(0, 0, 9, 9), NOTHING)]);
        }
    });
}
