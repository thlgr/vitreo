//! Clips, scrolls and effects.
use crate::bench::{place, twice, Bench, Work};
use crate::tools::{
    blend, blurred, box_radius, coverage, fill, levels, over, pattern, pixels, rect, within, BLACK, BLUE, GREEN,
    NOTHING, RED, TEAL, WHITE,
};
use crate::Make;
use vitreo_core::render::{Draw, Error, Load, Pass, Pixels, Rect, Target};

const SCENE: [u32; 2] = [64, 64];

fn clip(rect: Rect, radius: f32) -> Draw<'static> {
    Draw::PushClip { rect, radius }
}

pub fn a_square_clip_cuts_until_it_is_popped(make: Make) {
    twice(make, SCENE, |bench| {
        let everything = rect(0, 0, 64, 64);
        let draws = [
            clip(rect(10, 12, 20, 18), 0.0),
            fill(everything, RED),
            clip(rect(20, 0, 40, 20), 0.0),
            fill(everything, BLUE),
            Draw::PopClip,
            clip(rect(12, 14, 0, 10), 0.0),
            fill(everything, BLACK),
            Draw::PopClip,
            fill(rect(0, 28, 64, 1), GREEN),
            Draw::PopClip,
            fill(rect(0, 60, 64, 4), GREEN),
        ];
        bench.paint(Load::Clear(WHITE), &draws);
        bench.shot().expect("nested square clips", 0, |x, y| {
            if y >= 60 {
                GREEN
            } else if !within(pixels(10, 12, 20, 18), x, y) {
                WHITE
            } else if x >= 20 && y < 20 {
                BLUE
            } else if y == 28 {
                GREEN
            } else {
                RED
            }
        });
    });
}

pub fn a_round_clip_cuts_the_corners_of_what_it_holds(make: Make) {
    twice(make, SCENE, |bench| {
        let area = rect(6, 8, 44, 40);
        let color = [0, 0, 120, 150];
        let draws = [clip(area, 12.0), fill(rect(0, 0, 64, 64), TEAL), fill(rect(0, 0, 64, 64), color), Draw::PopClip];
        bench.paint(Load::Clear(WHITE), &draws);
        bench.shot().expect("a round clip", 2, |x, y| {
            blend(WHITE, levels(over(TEAL, color)), coverage(area, 12.0, x, y))
        });
    });
}

pub fn a_round_clip_cuts_within_another(make: Make) {
    twice(make, SCENE, |bench| {
        let (outer, inner) = (rect(4, 4, 48, 48), rect(4, 10, 40, 42));
        let draws = [
            clip(outer, 14.0),
            clip(rect(0, 0, 64, 50), 0.0),
            clip(inner, 10.0),
            fill(rect(0, 0, 64, 64), RED),
            Draw::PopClip,
            Draw::PopClip,
            fill(rect(48, 0, 16, 64), GREEN),
            Draw::PopClip,
        ];
        bench.paint(Load::Clear(WHITE), &draws);
        bench.shot().expect("nested round clips", 2, |x, y| {
            let color = if x >= 48 {
                GREEN
            } else if y < 50 {
                blend(WHITE, levels(RED), coverage(inner, 10.0, x, y))
            } else {
                WHITE
            };
            blend(WHITE, levels(color), coverage(outer, 14.0, x, y))
        });
    });
}

pub fn a_round_clip_cuts_a_transparent_layer(make: Make) {
    twice(make, SCENE, |bench| {
        let layer = bench.layer(SCENE);
        let area = rect(6, 8, 44, 40);
        let color = [0, 0, 120, 150];
        let draws = [clip(area, 12.0), fill(rect(0, 0, 64, 64), color), Draw::PopClip];
        bench.paint_layer(layer, SCENE, [0, 0], Load::Clear(NOTHING), &draws);
        for under in [WHITE, RED] {
            bench.paint(Load::Clear(under), &[place(layer, SCENE, [0, 0])]);
            bench.shot().expect("a round clip in a layer", 2, |x, y| {
                blend(under, levels(color), coverage(area, 12.0, x, y))
            });
        }
    });
}

pub fn unbalanced_clips_are_refused(make: Make) {
    twice(make, SCENE, |bench| {
        bench.paint(Load::Clear(WHITE), &[]);
        let open = [clip(rect(0, 0, 20, 20), 5.0), fill(rect(0, 0, 64, 64), RED)];
        let closed = [fill(rect(0, 0, 64, 64), RED), Draw::PopClip];
        let crossed = [Draw::PopClip, clip(rect(0, 0, 20, 20), 0.0)];
        for draws in [&open[..], &closed, &crossed] {
            let damage = [bench.whole()];
            let pass = Pass { target: Target::Scene, origin: [0, 0], load: Load::Clear(BLACK), damage: &damage, draws };
            let result = bench.run(&[Work::Pass(pass)]);
            assert!(matches!(result, Err(Error::InvalidArgument(_))), "{draws:?} gave {result:?}");
            bench.shot().expect("after a refused pass", 0, |_, _| WHITE);
        }
        bench.paint(Load::Keep, &[fill(rect(30, 30, 10, 10), GREEN)]);
        bench.shot().expect("a pass after the refused ones", 0, |x, y| {
            if within(pixels(30, 30, 10, 10), x, y) { GREEN } else { WHITE }
        });
    });
}

/// What was above or below shows in `source`. The strip the scroll uncovers may hold anything.
fn expect_scrolled(bench: &mut Bench, source: Pixels, dy: i32, scrolled: bool) {
    bench.shot().check(&format!("{source:?} by {dy}, scrolled: {scrolled}"), 0, |x, y| {
        if !scrolled || !within(source, x, y) {
            return Some(pattern(x, y));
        }
        within(source, x, y - dy).then(|| pattern(x, y - dy))
    });
}

pub fn a_scroll_moves_its_area_over_itself(make: Make) {
    twice(make, SCENE, |bench| {
        let base = bench.picture(SCENE, pattern);
        let whole = bench.whole();
        for source in [pixels(8, 6, 41, 50), whole] {
            for dy in [1, 5, -5, 40, -40] {
                bench.paint(Load::Keep, &[place(base, SCENE, [0, 0])]);
                let unscrolled = bench.run(&[Work::Scroll(source, dy)]).expect("a scroll");
                expect_scrolled(bench, source, dy, unscrolled.is_empty());
            }
        }
    });
}

pub fn a_scroll_that_does_not_fit_moves_nothing(make: Make) {
    twice(make, SCENE, |bench| {
        let base = bench.picture(SCENE, pattern);
        bench.paint(Load::Keep, &[place(base, SCENE, [0, 0])]);
        let cases = [
            (pixels(8, 8, 20, 20), 0),
            (pixels(8, 8, 20, 20), 20),
            (pixels(8, 8, 20, 20), -33),
            (pixels(50, 8, 20, 20), 3),
            (pixels(8, 50, 20, 20), 3),
            (pixels(-1, 8, 20, 20), 3),
            (pixels(8, 8, 0, 20), 3),
        ];
        for (source, dy) in cases {
            let unscrolled = bench.run(&[Work::Scroll(source, dy)]).expect("a scroll that does not fit");
            assert_eq!(unscrolled, [source], "by {dy}");
            expect_scrolled(bench, source, dy, false);
        }
    });
}

pub fn a_scroll_moves_what_was_drawn_before_it(make: Make) {
    twice(make, SCENE, |bench| {
        let whole = [bench.whole()];
        let before = [fill(rect(10, 20, 20, 10), RED)];
        let after = [fill(rect(40, 20, 10, 10), BLUE)];
        let pass = |load, draws| Work::Pass(Pass { target: Target::Scene, origin: [0, 0], load, damage: &whole, draws });
        let source = pixels(0, 10, 64, 40);
        let unscrolled = bench
            .run(&[pass(Load::Clear(WHITE), &before), Work::Scroll(source, 7), pass(Load::Keep, &after)])
            .expect("a scroll between two passes");
        let dy = if unscrolled.is_empty() { 7 } else { 0 };
        bench.shot().expect(&format!("moved by {dy}"), 0, |x, y| {
            if within(pixels(10, 20 + dy, 20, 10), x, y) {
                RED
            } else if within(pixels(40, 20, 10, 10), x, y) {
                BLUE
            } else {
                WHITE
            }
        });
    });
}

const BLURS: [i32; 5] = [2, 4, 8, 12, 24];

fn backdrop(rect: Rect, radius: f32, blur: i32) -> Draw<'static> {
    Draw::Backdrop { rect, radius, blur: blur as f32 }
}

pub fn a_backdrop_blurs_as_much_as_three_boxes(make: Make) {
    twice(make, SCENE, |bench| {
        let step: Vec<f32> = (0..64).map(|x| if x < 32 { 0.0 } else { 255.0 }).collect();
        for blur in BLURS {
            let everything = rect(0, 0, 64, 64);
            bench.paint(Load::Clear(WHITE), &[fill(rect(0, 0, 32, 64), BLACK), backdrop(everything, 0.0, blur)]);
            let line = blurred(&step, box_radius(blur));
            // Above a blur of 2 a backend may blur a smaller copy, with boxes that only come near.
            let tolerance = if blur == 2 { 3 } else { 10 };
            bench.shot().expect(&format!("an edge under a blur of {blur}"), tolerance, |x, _| {
                let level = line[x as usize].round() as u8;
                [level, level, level, 255]
            });
        }
    });
}

pub fn a_backdrop_reads_only_its_own_box(make: Make) {
    twice(make, SCENE, |bench| {
        // Three of the boxes go past an edge of the scene.
        for area in [rect(6, 6, 51, 45), rect(-10, -12, 40, 40), rect(40, 30, 40, 50), rect(-5, 20, 80, 21)] {
            for blur in BLURS {
                for radius in [0.0, 9.0] {
                    bench.paint(Load::Clear(BLACK), &[fill(area, TEAL), backdrop(area, radius, blur)]);
                    bench.shot().expect(&format!("{area:?}, radius {radius}, blur {blur}"), 1, |x, y| {
                        if coverage(area, 0.0, x, y) > 0.0 { TEAL } else { BLACK }
                    });
                }
            }
        }
    });
}

pub fn a_backdrop_in_an_opaque_layer_blurs_the_layer(make: Make) {
    twice(make, SCENE, |bench| {
        let base = bench.picture(SCENE, pattern);
        let layer = bench.layer(SCENE);
        for blur in BLURS {
            let draws = [place(base, SCENE, [0, 0]), backdrop(rect(5, 3, 50, 52), 8.0, blur)];
            bench.paint(Load::Clear(WHITE), &draws);
            let direct = bench.shot();
            bench.paint(Load::Clear(RED), &[]);
            bench.paint_layer(layer, SCENE, [0, 0], Load::Clear(WHITE), &draws);
            bench.paint(Load::Keep, &[place(layer, SCENE, [0, 0])]);
            bench.shot().same(&format!("a blur of {blur} in an opaque layer"), 2, &direct);
        }
    });
}

pub fn a_backdrop_in_a_transparent_layer_blurs_the_scene(make: Make) {
    twice(make, SCENE, |bench| {
        let base = bench.picture(SCENE, pattern);
        let layer = bench.layer(SCENE);
        let area = rect(5, 3, 50, 52);
        for blur in BLURS {
            bench.paint(Load::Clear(WHITE), &[place(base, SCENE, [0, 0]), backdrop(area, 0.0, blur)]);
            let direct = bench.shot();
            bench.paint(Load::Keep, &[place(base, SCENE, [0, 0])]);
            // The layer's own red is neither read nor left to show through.
            let draws = [fill(rect(20, 20, 10, 10), RED), backdrop(area, 0.0, blur)];
            bench.paint_layer(layer, SCENE, [0, 0], Load::Clear(NOTHING), &draws);
            bench.paint(Load::Keep, &[place(layer, SCENE, [0, 0])]);
            bench.shot().same(&format!("a blur of {blur} in a transparent layer"), 2, &direct);
        }
    });
}

pub fn a_shadow_without_blur_is_a_shape(make: Make) {
    twice(make, SCENE, |bench| {
        let area = rect(18, 16, 24, 20);
        let color = [0, 0, 60, 180];
        // The box, offset, spread and radius of the shadow, and the shape it draws.
        let cases = [
            (0.0, [6.0, 4.0], 0.0, rect(24, 20, 24, 20), 0.0),
            (0.0, [0.0, 0.0], 5.0, rect(13, 11, 34, 30), 0.0),
            (6.0, [3.0, 7.0], 4.0, rect(17, 19, 32, 28), 10.0),
            (6.0, [12.0, 0.0], -4.0, rect(34, 20, 16, 12), 2.0),
        ];
        for (radius, offset, spread, shape, shape_radius) in cases {
            let draw = Draw::Shadow { rect: area, radius, offset, blur: 0.0, spread, inset: false, color };
            bench.paint(Load::Clear(WHITE), &[draw]);
            bench.shot().expect(&format!("radius {radius}, offset {offset:?}, spread {spread}"), 2, |x, y| {
                let outside = 1.0 - coverage(area, radius, x, y);
                blend(WHITE, levels(color), outside * coverage(shape, shape_radius, x, y))
            });
        }
    });
}

pub fn a_shadow_that_shrinks_to_nothing_is_not_drawn(make: Make) {
    twice(make, SCENE, |bench| {
        for spread in [-10.0, -14.0] {
            for blur in [0.0, 6.0, 20.0] {
                let draw = Draw::Shadow {
                    rect: rect(18, 16, 24, 20),
                    radius: 4.0,
                    offset: [20.0, 0.0],
                    blur,
                    spread,
                    inset: false,
                    color: BLACK,
                };
                bench.paint(Load::Clear(WHITE), &[draw]);
                bench.shot().expect(&format!("spread {spread}, blur {blur}"), 0, |_, _| WHITE);
            }
        }
    });
}

pub fn an_inset_shadow_lies_around_its_hole(make: Make) {
    twice(make, SCENE, |bench| {
        let area = rect(18, 16, 24, 20);
        let color = [0, 0, 60, 180];
        // The second hole shrinks to nothing, and the shadow fills the box.
        for (offset, spread, hole) in [([4.0, 0.0], 2.0, Some(rect(24, 18, 20, 16))), ([0.0, 0.0], 12.0, None)] {
            let draw = Draw::Shadow { rect: area, radius: 0.0, offset, blur: 0.0, spread, inset: true, color };
            bench.paint(Load::Clear(WHITE), &[draw]);
            bench.shot().expect(&format!("an inset shadow of spread {spread}"), 1, |x, y| {
                let empty = hole.map_or(0.0, |hole| coverage(hole, 0.0, x, y));
                blend(WHITE, levels(color), coverage(area, 0.0, x, y) - coverage(area, 0.0, x, y) * empty)
            });
        }
    });
}

pub fn a_blurred_shadow_fades_as_three_boxes_do(make: Make) {
    twice(make, SCENE, |bench| {
        let area = rect(20, 20, 24, 24);
        let color = [0, 0, 0, 200];
        let fade = |start: usize, end: usize| {
            let line: Vec<f32> = (0..64).map(|at| if (start..end).contains(&at) { 1.0 } else { 0.0 }).collect();
            blurred(&line, box_radius(6))
        };
        // Moved by [3, -2]. The shape grows by the spread of 2, and shrinks by it when inset.
        for (inset, across, down) in [(false, fade(21, 49), fade(16, 44)), (true, fade(25, 45), fade(20, 40))] {
            let draw = Draw::Shadow { rect: area, radius: 0.0, offset: [3.0, -2.0], blur: 6.0, spread: 2.0, inset, color };
            bench.paint(Load::Clear(WHITE), &[draw]);
            bench.shot().expect(&format!("a blurred shadow, inset: {inset}"), 4, |x, y| {
                let mask = across[x as usize] * down[y as usize];
                let inside = coverage(area, 0.0, x, y);
                blend(WHITE, levels(color), if inset { inside * (1.0 - mask) } else { (1.0 - inside) * mask })
            });
        }
    });
}

pub fn a_layer_is_drawn_into_a_layer(make: Make) {
    twice(make, SCENE, |bench| {
        let (inner, outer) = (bench.layer([20, 20]), bench.layer([40, 40]));
        let (first, second) = ([0, 90, 0, 120], [100, 0, 0, 200]);
        bench.paint_layer(inner, [20, 20], [0, 0], Load::Clear(NOTHING), &[fill(rect(5, 5, 10, 10), first)]);
        let draws = [fill(rect(0, 0, 40, 18), second), place(inner, [20, 20], [10, 8])];
        bench.paint_layer(outer, [40, 40], [0, 0], Load::Clear(NOTHING), &draws);
        bench.paint(Load::Clear(WHITE), &[place(outer, [40, 40], [12, 14])]);
        bench.shot().expect("a layer in a layer", 2, |x, y| {
            let (x, y) = (x - 12, y - 14);
            let below = if within(pixels(0, 0, 40, 18), x, y) { over(WHITE, second) } else { WHITE };
            if within(pixels(15, 13, 10, 10), x, y) { over(below, first) } else { below }
        });
    });
}
