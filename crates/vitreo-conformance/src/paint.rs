//! Colors, areas and the primitives.
use crate::bench::{place, twice};
use crate::tools::{
    blend, coverage, fill, levels, over, pattern, pixels, rect, within, BLACK, BLUE, GREEN, NOTHING, RED, TEAL, WHITE,
};
use crate::Make;
use vitreo_core::render::{Color, Draw, Filter, Glyph, GlyphKind, Load, Rect};

const SCENE: [u32; 2] = [64, 64];

pub fn black_at_half_over_white_is_middle_gray(make: Make) {
    twice(make, [16, 16], |bench| {
        bench.paint(Load::Clear(WHITE), &[fill(rect(4, 4, 8, 8), [0, 0, 0, 128])]);
        let [r, g, b, a] = bench.shot().at(8, 8);
        assert!([r, g, b].iter().all(|level| matches!(level, 127 | 128)) && a >= 254, "found {:?}", [r, g, b, a]);
    });
}

pub fn premultiplied_colors_go_over_what_is_there(make: Make) {
    twice(make, SCENE, |bench| {
        let under = [10, 200, 30, 255];
        let colors = [NOTHING, [100, 50, 0, 128], [1, 1, 1, 1], [0, 64, 16, 64], [254, 0, 127, 254], TEAL];
        let draws: Vec<Draw<'_>> =
            colors.iter().enumerate().map(|(i, &color)| fill(rect(i as i32 * 10, 0, 10, 64), color)).collect();
        bench.paint(Load::Clear(under), &draws);
        bench.shot().expect("translucent fills", 1, |x, _| {
            colors.get(x as usize / 10).map_or(under, |&color| over(under, color))
        });
    });
}

pub fn an_edge_belongs_to_the_box_it_starts(make: Make) {
    twice(make, SCENE, |bench| {
        let color = [0, 0, 0, 128];
        let boxes = [rect(8, 8, 16, 16), rect(24, 8, 9, 16), rect(8, 24, 25, 7), rect(40, 40, 0, 10)];
        bench.paint(Load::Clear(WHITE), &boxes.map(|area| fill(area, color)));
        bench.shot().expect("boxes that touch", 1, |x, y| {
            if within(pixels(8, 8, 25, 23), x, y) { over(WHITE, color) } else { WHITE }
        });
        // Both edges go to the nearest pixel: 8.4 to 8 and 23.6 to 24.
        let between = Rect { x: 8.4, y: 8.4, w: 15.2, h: 15.2 };
        bench.paint(Load::Clear(WHITE), &[fill(between, BLACK)]);
        bench.shot().expect("a box between pixels", 0, |x, y| {
            if within(pixels(8, 8, 16, 16), x, y) { BLACK } else { WHITE }
        });
    });
}

pub fn nothing_outside_the_damage_changes(make: Make) {
    twice(make, SCENE, |bench| {
        let base = bench.picture(SCENE, pattern);
        let damage = [pixels(3, 5, 10, 7), pixels(20, 5, 1, 30), pixels(40, 40, 24, 24)];
        let color = [0, 60, 0, 90];
        bench.paint(Load::Keep, &[place(base, SCENE, [0, 0])]);
        bench.paint_in(Load::Keep, &damage, &[fill(rect(-5, -5, 100, 100), color)]);
        bench.shot().expect("three damaged areas", 1, |x, y| {
            let under = pattern(x, y);
            if damage.iter().any(|area| within(*area, x, y)) { over(under, color) } else { under }
        });
        bench.paint(Load::Clear(WHITE), &[]);
        bench.paint_in(Load::Clear(BLACK), &[], &[fill(rect(0, 0, 64, 64), RED)]);
        bench.shot().expect("no damage", 0, |_, _| WHITE);
    });
}

pub fn a_clear_replaces_only_the_damage(make: Make) {
    twice(make, SCENE, |bench| {
        for color in [NOTHING, TEAL, [64, 32, 0, 128]] {
            bench.paint(Load::Clear(RED), &[]);
            bench.shot().expect("a whole clear", 0, |_, _| RED);
            let damage = [pixels(4, 4, 20, 9), pixels(30, 30, 34, 34)];
            bench.paint_in(Load::Clear(color), &damage, &[]);
            bench.shot().expect("a partial clear", 1, |x, y| {
                if damage.iter().any(|area| within(*area, x, y)) { color } else { RED }
            });
            bench.paint(Load::Clear(color), &[]);
            bench.shot().expect("a whole clear", 1, |_, _| color);
        }
    });
}

pub fn an_origin_moves_every_primitive(make: Make) {
    twice(make, SCENE, |bench| {
        const LAYER: [u32; 2] = [32, 32];
        let base = bench.picture(SCENE, pattern);
        let stamp = bench.picture([16, 16], |x, y| [x as u8 * 8, y as u8 * 8, 0, 128]);
        let page = bench.mask([16, 16], |x, y| (x * 16 + y) as u8);
        let layer = bench.layer(LAYER);
        let area = rect(10, 8, 30, 28);
        let stops = [(0.1, RED), (0.5, [0, 60, 0, 120]), (0.9, BLUE)];
        let opaque = [(0.1, RED), (0.9, BLUE)];
        let color = [0, 40, 80, 160];
        let glyphs = page.map(|atlas| {
            [Glyph { atlas, src: pixels(2, 1, 13, 14), dst: rect(18, 14, 13, 14), kind: GlyphKind::Coverage }]
        });
        let shadow = |inset| Draw::Shadow { rect: area, radius: 6.0, offset: [3.0, 2.0], blur: 8.0, spread: 1.0, inset, color };
        let clip = Draw::PushClip { rect: area, radius: 9.0 };
        let mut cases: Vec<(&str, Vec<Draw<'_>>)> = vec![
            ("Fill", vec![Draw::Fill { rect: area, radius: 7.0, color }]),
            ("Stroke", vec![Draw::Stroke { rect: area, radius: 7.0, width: 3.0, color }]),
            ("Wedge", vec![Draw::Wedge { rect: area, start_rad: 0.3, end_rad: 2.1, color }]),
            ("Radial", vec![Draw::Radial { rect: area, area: rect(4, 12, 50, 32), radius: 5.0, stops: &stops }]),
            ("opaque Radial", vec![Draw::Radial { rect: area, area: rect(4, 12, 50, 32), radius: 5.0, stops: &opaque }]),
            ("Image", vec![place(stamp, [16, 16], [16, 13])]),
            ("Shadow", vec![shadow(false)]),
            ("inset Shadow", vec![shadow(true)]),
            ("Backdrop of 8", vec![Draw::Backdrop { rect: area, radius: 6.0, blur: 8.0 }]),
            ("Backdrop of 24", vec![Draw::Backdrop { rect: area, radius: 6.0, blur: 24.0 }]),
            ("PushClip", vec![clip, fill(rect(0, 0, 64, 64), color), Draw::PopClip]),
        ];
        if let Some(glyphs) = &glyphs {
            cases.push(("Text", vec![Draw::Text { glyphs, color: TEAL, lcd: None }]));
        }
        for (name, draws) in &cases {
            bench.paint(Load::Keep, &[place(base, SCENE, [0, 0])]);
            bench.paint(Load::Keep, draws);
            let direct = bench.shot();
            for origin in [[20, 12], [-6, -4]] {
                bench.paint(Load::Keep, &[place(base, SCENE, [0, 0])]);
                bench.paint_layer(layer, LAYER, origin, Load::Clear(NOTHING), draws);
                bench.paint(Load::Keep, &[place(layer, LAYER, origin)]);
                let covered = pixels(origin[0], origin[1], LAYER[0], LAYER[1]);
                bench.shot().expect(&format!("{name} from {origin:?}"), 2, |x, y| {
                    if within(covered, x, y) { direct.at(x, y) } else { pattern(x, y) }
                });
            }
        }
    });
}

/// Paints `draws` whole, then spoils and repaints one area after another.
fn repaint_in_parts(make: Make, tolerance: u8, draws: &[Draw<'_>]) {
    twice(make, SCENE, |bench| {
        bench.paint(Load::Clear(WHITE), draws);
        let whole = bench.shot();
        for part in [pixels(13, 9, 22, 17), pixels(41, 30, 11, 21), pixels(0, 0, 64, 5)] {
            bench.paint_in(Load::Clear(RED), &[part], &[]);
            bench.paint_in(Load::Clear(WHITE), &[part], draws);
            bench.shot().same(&format!("repainted {part:?}"), tolerance, &whole);
        }
    });
}

pub fn a_part_repainted_is_the_whole_repainted(make: Make) {
    let stops = [(0.0, RED), (0.4, [0, 50, 0, 100]), (1.0, BLUE)];
    let draws = [
        fill(rect(2, 2, 30, 30), TEAL),
        fill(rect(20, 10, 30, 40), [0, 0, 90, 90]),
        Draw::Fill { rect: rect(10, 6, 24, 24), radius: 9.0, color: [80, 0, 0, 120] },
        Draw::Stroke { rect: rect(12, 12, 40, 40), radius: 12.0, width: 3.0, color: BLACK },
        Draw::Wedge { rect: rect(30, 24, 30, 30), start_rad: 0.2, end_rad: 1.8, color: GREEN },
        Draw::Radial { rect: rect(36, 4, 24, 24), area: rect(30, 0, 40, 36), radius: 5.0, stops: &stops },
        Draw::PushClip { rect: rect(14, 14, 36, 36), radius: 11.0 },
        fill(rect(0, 0, 64, 24), [60, 60, 0, 100]),
        fill(rect(0, 40, 64, 24), RED),
        Draw::PopClip,
    ];
    repaint_in_parts(make, 0, &draws);
}

pub fn a_pixel_repainted_blends_in_order(make: Make) {
    twice(make, SCENE, |bench| {
        let area = rect(10, 10, 40, 40);
        let draws = [fill(area, [80, 0, 0, 120]), fill(area, [0, 90, 0, 150]), fill(area, [0, 0, 60, 200])];
        bench.paint(Load::Clear(WHITE), &draws);
        let whole = bench.shot();
        for part in [pixels(17, 17, 1, 1), pixels(20, 21, 2, 2), pixels(9, 30, 2, 1)] {
            bench.paint_in(Load::Clear(WHITE), &[part], &draws);
            bench.shot().same(&format!("repainted {part:?}"), 0, &whole);
        }
    });
}

pub fn a_shadow_repainted_in_parts_is_the_whole_shadow(make: Make) {
    let shadow = |rect, blur, inset| Draw::Shadow {
        rect,
        radius: 6.0,
        offset: [2.0, 3.0],
        blur,
        spread: 1.0,
        inset,
        color: [0, 0, 0, 180],
    };
    let draws = [shadow(rect(12, 10, 30, 20), 12.0, false), shadow(rect(24, 32, 30, 24), 6.0, true)];
    repaint_in_parts(make, 1, &draws);
}

pub fn a_backdrop_painted_in_a_part_is_that_part_of_the_whole(make: Make) {
    twice(make, SCENE, |bench| {
        let base = bench.picture(SCENE, pattern);
        for blur in [2.0, 4.0, 8.0, 12.0, 24.0] {
            for radius in [0.0, 10.0] {
                let draws = [Draw::Backdrop { rect: rect(3, 5, 55, 52), radius, blur }];
                bench.paint(Load::Keep, &[place(base, SCENE, [0, 0])]);
                bench.paint(Load::Keep, &draws);
                let whole = bench.shot();
                for part in [pixels(20, 21, 9, 5), pixels(0, 0, 14, 17), pixels(47, 40, 17, 24)] {
                    bench.paint(Load::Keep, &[place(base, SCENE, [0, 0])]);
                    bench.paint_in(Load::Keep, &[part], &draws);
                    bench.shot().expect(&format!("blur {blur}, radius {radius}, {part:?}"), 1, |x, y| {
                        if within(part, x, y) { whole.at(x, y) } else { pattern(x, y) }
                    });
                }
            }
        }
    });
}

pub fn a_fill_rounds_its_corners(make: Make) {
    twice(make, SCENE, |bench| {
        let color = [90, 0, 45, 180];
        // The last radius is cut to half of the shorter side.
        for (area, radius) in [(rect(5, 6, 40, 30), 0.0), (rect(5, 6, 40, 30), 8.0), (rect(10, 4, 16, 50), 100.0)] {
            bench.paint(Load::Clear(WHITE), &[Draw::Fill { rect: area, radius, color }]);
            bench.shot().expect(&format!("radius {radius}"), 2, |x, y| {
                blend(WHITE, levels(color), coverage(area, radius, x, y))
            });
        }
    });
}

pub fn a_stroke_lies_inside_its_box(make: Make) {
    twice(make, SCENE, |bench| {
        let area = rect(8, 10, 40, 28);
        let color = [0, 0, 120, 200];
        for (radius, width) in [(0.0, 1.0), (0.0, 4.0), (9.0, 3.0), (3.0, 5.0), (0.0, 20.0)] {
            bench.paint(Load::Clear(WHITE), &[Draw::Stroke { rect: area, radius, width, color }]);
            let inner = Rect { x: area.x + width, y: area.y + width, w: area.w - 2.0 * width, h: area.h - 2.0 * width };
            bench.shot().expect(&format!("radius {radius}, width {width}"), 2, |x, y| {
                let hole = if inner.h > 0.0 { coverage(inner, (radius - width).max(0.0), x, y) } else { 0.0 };
                blend(WHITE, levels(color), (coverage(area, radius, x, y) - hole).max(0.0))
            });
        }
    });
}

pub fn a_wedge_opens_clockwise_from_the_right(make: Make) {
    twice(make, SCENE, |bench| {
        let area = rect(10, 12, 40, 40);
        let color = [0, 100, 0, 200];
        let quarter = std::f32::consts::FRAC_PI_2;
        for (start_rad, end_rad) in [(0.0, quarter), (0.3, 1.9), (quarter * 2.0, quarter * 3.0)] {
            bench.paint(Load::Clear(WHITE), &[Draw::Wedge { rect: area, start_rad, end_rad, color }]);
            let shot = bench.shot();
            shot.expect(&format!("from {start_rad} to {end_rad}"), 2, |x, y| {
                let (dx, dy) = (x as f32 + 0.5 - 30.0, y as f32 + 0.5 - 32.0);
                let outside = (dx.hypot(dy) - 20.0)
                    .max(dx * start_rad.sin() - dy * start_rad.cos())
                    .max(dy * end_rad.cos() - dx * end_rad.sin());
                blend(WHITE, levels(color), if coverage(area, 0.0, x, y) > 0.0 { (0.5 - outside).clamp(0.0, 1.0) } else { 0.0 })
            });
            if start_rad == 0.0 {
                assert_ne!(shot.at(36, 38), WHITE, "below and right of the center");
                assert_eq!(shot.at(24, 26), WHITE, "above and left of the center");
            }
        }
    });
}

fn gradient(stops: &[(f32, Color)], distance: f32) -> [f32; 4] {
    let (first, last) = (stops[0], stops[stops.len() - 1]);
    if distance < first.0 {
        return levels(first.1);
    }
    for pair in stops.windows(2) {
        let ((start, from), (end, to)) = (pair[0], pair[1]);
        if distance >= start && distance < end {
            let t = (distance - start) / (end - start);
            let (from, to) = (levels(from), levels(to));
            return std::array::from_fn(|i| from[i] + (to[i] - from[i]) * t);
        }
    }
    levels(last.1)
}

pub fn a_radial_gradient_follows_its_stops(make: Make) {
    // No pixel center of the first area is at the distance 0.53, where two of the gradients jump.
    const SQUARE: Rect = Rect { x: 8.0, y: 8.0, w: 40.0, h: 40.0 };
    const WIDE: Rect = Rect { x: 4.0, y: 12.0, w: 50.0, h: 32.0 };
    let gradients: [(&str, Rect, &[(f32, Color)]); 9] = [
        ("one stop", SQUARE, &[(0.5, TEAL)]),
        ("one translucent stop", SQUARE, &[(0.0, [0, 64, 0, 128])]),
        ("two stops", SQUARE, &[(0.2, RED), (0.8, BLUE)]),
        ("two stops at one place", SQUARE, &[(0.53, RED), (0.53, BLUE)]),
        ("two translucent stops", SQUARE, &[(0.1, [200, 0, 0, 200]), (0.9, NOTHING)]),
        ("four stops", SQUARE, &[(0.0, WHITE), (0.3, RED), (0.6, GREEN), (1.0, BLACK)]),
        ("a repeated stop", SQUARE, &[(0.2, RED), (0.53, GREEN), (0.53, BLUE), (0.9, WHITE)]),
        ("four translucent stops", WIDE, &[(0.1, RED), (0.4, [0, 50, 0, 100]), (0.7, [0, 0, 20, 20]), (0.9, TEAL)]),
        ("two stops in another area", WIDE, &[(0.0, BLACK), (1.0, WHITE)]),
    ];
    twice(make, SCENE, |bench| {
        let under = [240, 230, 200, 255];
        for (name, area, stops) in gradients {
            bench.paint(Load::Clear(under), &[Draw::Radial { rect: SQUARE, area, radius: 6.0, stops }]);
            bench.shot().expect(name, 2, |x, y| {
                let dx = 2.0 * (x as f32 + 0.5 - area.x) / area.w - 1.0;
                let dy = 2.0 * (y as f32 + 0.5 - area.y) / area.h - 1.0;
                let color = gradient(stops, ((dx * dx + dy * dy) * 0.5).sqrt());
                blend(under, color, coverage(SQUARE, 6.0, x, y))
            });
        }
        bench.paint(Load::Clear(under), &[Draw::Radial { rect: SQUARE, area: SQUARE, radius: 6.0, stops: &[] }]);
        bench.shot().expect("no stops", 0, |_, _| under);
    });
}

/// Sixteen texels, no two alike.
fn texel(x: i32, y: i32) -> Color {
    [(x * 60) as u8, (y * 60) as u8, 200 - (x * 40) as u8, 255]
}

pub fn a_filter_picks_a_texel_or_mixes_four(make: Make) {
    twice(make, SCENE, |bench| {
        let id = bench.picture([4, 4], texel);
        let image = |filter, x| Draw::Image {
            id,
            src: pixels(0, 0, 4, 4),
            dst: rect(x, 8, 32, 32),
            filter,
            opacity: 1.0,
            tint: None,
            invert: 0.0,
        };
        bench.paint(Load::Clear(WHITE), &[image(Filter::Nearest, 0), image(Filter::Linear, 32)]);
        bench.shot().expect("four texels eight times larger", 2, |x, y| {
            if !within(pixels(0, 8, 64, 32), x, y) {
                return WHITE;
            }
            if x < 32 {
                return texel(x / 8, (y - 8) / 8);
            }
            let along = |pixel: i32| {
                let at = ((pixel as f32 + 0.5) / 8.0 - 0.5).clamp(0.0, 3.0);
                let first = (at as i32).min(2);
                (first, at - first as f32)
            };
            let ((tx, fx), (ty, fy)) = (along(x - 32), along(y - 8));
            let corner = |dx, dy| levels(texel(tx + dx, ty + dy));
            let (a, b, c, d) = (corner(0, 0), corner(1, 0), corner(0, 1), corner(1, 1));
            std::array::from_fn(|i| {
                let (top, bottom) = (a[i] + (b[i] - a[i]) * fx, c[i] + (d[i] - c[i]) * fx);
                (top + (bottom - top) * fy).round() as u8
            })
        });
    });
}
