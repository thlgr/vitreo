//! Images, text, uploads and their order.
use crate::bench::{bytes, place, twice, Work};
use crate::tools::{
    blend, fill, levels, over, pattern, pixels, rect, within, BLACK, BLUE, GREEN, NOTHING, RED, TEAL, WHITE,
};
use crate::Make;
use vitreo_core::render::{
    Color, Draw, Filter, Format, Glyph, GlyphKind, LcdParams, Load, Pass, Resource, Target, Usage,
};

const SCENE: [u32; 2] = [64, 64];

/// Translucent texels, premultiplied.
fn glass(x: i32, y: i32) -> Color {
    let a = (x * 16 + 15) as u8;
    [a, (i32::from(a) * y / 16) as u8, 0, a]
}

pub fn an_image_takes_opacity_tint_and_invert(make: Make) {
    twice(make, SCENE, |bench| {
        let under = [250, 180, 90, 255];
        let id = bench.picture([16, 16], glass);
        let looks = [
            (1.0, None, 0.0),
            (0.5, None, 0.0),
            (0.0, None, 0.0),
            (1.0, None, 1.0),
            (0.7, None, 0.3),
            (1.0, Some(TEAL), 0.0),
            (0.6, Some([0, 64, 32, 128]), 0.0),
            (1.0, Some(RED), 1.0),
        ];
        let draws: Vec<Draw<'_>> = looks
            .iter()
            .enumerate()
            .map(|(i, &(opacity, tint, invert))| Draw::Image {
                id,
                src: pixels(0, 0, 16, 16),
                dst: rect(i as i32 % 4 * 16, i as i32 / 4 * 16, 16, 16),
                filter: Filter::Linear,
                opacity,
                tint,
                invert,
            })
            .collect();
        bench.paint(Load::Clear(under), &draws);
        bench.shot().expect("opacity, tint and invert", 2, |x, y| {
            let Some(&(opacity, tint, invert)) = looks.get((y / 16 * 4 + x / 16) as usize) else { return under };
            let source = levels(glass(x % 16, y % 16));
            let a = source[3];
            let mut color = source;
            if let Some(tint) = tint {
                let tint = levels(tint);
                // Inverting comes before the alpha of the tint, so it works on the tint's own color.
                color = [0, 1, 2, 3].map(|i| if i < 3 { tint[i] * 255.0 / tint[3] * a / 255.0 } else { a });
            }
            for level in &mut color[..3] {
                *level += (a - 2.0 * *level) * invert;
            }
            blend(under, color, opacity * tint.map_or(1.0, |tint| f32::from(tint[3]) / 255.0))
        });
    });
}

pub fn a_part_of_an_image_shows_nothing_around_it(make: Make) {
    twice(make, SCENE, |bench| {
        let inside = pixels(5, 3, 4, 4);
        let id = bench.picture([16, 16], |x, y| if within(inside, x, y) { TEAL } else { RED });
        let image = |filter, dst| Draw::Image {
            id,
            src: inside,
            dst,
            filter,
            opacity: 1.0,
            tint: None,
            invert: 0.0,
        };
        bench.paint(
            Load::Clear(WHITE),
            &[image(Filter::Nearest, rect(8, 8, 32, 32)), image(Filter::Linear, rect(50, 50, 4, 4))],
        );
        bench.shot().expect("a part larger and at its size", 0, |x, y| {
            if within(pixels(8, 8, 32, 32), x, y) || within(pixels(50, 50, 4, 4), x, y) { TEAL } else { WHITE }
        });
    });
}

pub fn a_format_names_the_order_of_its_bytes(make: Make) {
    twice(make, SCENE, |bench| {
        let mut shown = 0;
        for format in [Format::Bgra8, Format::Rgba8] {
            for usage in [Usage::Sampled, Usage::RenderAndSample] {
                if !bench.backend().accepts(format, usage) {
                    continue;
                }
                let id = bench.create([16, 16], format, usage);
                let color = [200, 100, 20, 220];
                bench.write(id, pixels(0, 0, 16, 16), 64, &bytes(format, [16, 16], |_, _| color));
                bench.paint(Load::Clear(WHITE), &[place(id, [16, 16], [0, 0])]);
                bench.shot().expect(&format!("{format:?} for {usage:?}"), 1, |x, y| {
                    if x < 16 && y < 16 { over(WHITE, color) } else { WHITE }
                });
                shown += 1;
            }
        }
        assert!(shown > 0, "a backend takes at least one color format");
    });
}

pub fn a_large_picture_is_drawn_as_a_small_one(make: Make) {
    const LARGE: [u32; 2] = [300, 280];
    let color = |x: i32, y: i32| [(x / 4) as u8, (y / 4) as u8, 30, 160];
    twice(make, LARGE, |bench| {
        let id = bench.picture(LARGE, color);
        let picture = Draw::Image {
            id,
            src: pixels(0, 0, LARGE[0], LARGE[1]),
            dst: rect(0, 0, 300, 280),
            filter: Filter::Linear,
            opacity: 0.5,
            tint: None,
            invert: 0.0,
        };
        let (below, above) = (pixels(10, 10, 100, 100), pixels(60, 60, 100, 100));
        let draws = [fill(rect(10, 10, 100, 100), BLUE), picture, fill(rect(60, 60, 100, 100), [0, 40, 0, 80])];
        bench.paint(Load::Clear(WHITE), &draws);
        bench.shot().expect("between two fills", 2, |x, y| {
            let under = if within(below, x, y) { BLUE } else { WHITE };
            let shown = blend(under, levels(color(x, y)), 0.5);
            if within(above, x, y) { over(shown, [0, 40, 0, 80]) } else { shown }
        });
    });
}

/// `text_color` of quad.hlsl for a glyph of gray coverage.
fn gray(coverage: u8, color: Color, params: &LcdParams) -> f32 {
    let [r, g, b, _] = levels(color).map(|level| level / 255.0);
    let light = r * 0.25 + g * 0.5 + b * 0.25;
    let a = f32::from(coverage) / 255.0;
    let a = a + (1.0 - a) * params.gray_contrast * a;
    let [first, second, third, fourth] = params.gamma_ratios;
    a + a * (1.0 - a) * ((first * light + second) * a + (third * light + fourth))
}

fn ramp(x: i32, y: i32) -> u8 {
    (x * 6 + y * 5) as u8
}

pub fn a_mask_covers_text_with_its_color(make: Make) {
    // `contrast` and `level` are for subpixel coverage, and gray text does not read them.
    let params =
        LcdParams { gamma_ratios: [0.1, -0.2, 0.3, 0.05], contrast: 3.0, gray_contrast: 0.5, level: 1.0 };
    twice(make, SCENE, |bench| {
        for size in [[40, 24], [256, 256], [512, 16]] {
            let Some(atlas) = bench.mask(size, ramp) else { return };
            let glyph = |src, dst| Glyph { atlas, src, dst, kind: GlyphKind::Coverage };
            let glyphs = [
                glyph(pixels(0, 0, 20, 16), rect(4, 6, 20, 16)),
                glyph(pixels(21, 3, 19, 13), rect(30, 20, 19, 13)),
            ];
            for (under, color) in [(WHITE, BLACK), (BLACK, WHITE), (BLUE, [250, 140, 20, 255])] {
                for lcd in [None, Some(&params)] {
                    bench.paint(Load::Clear(under), &[Draw::Text { glyphs: &glyphs, color, lcd }]);
                    bench.shot().expect(&format!("{color:?} from {size:?}, {lcd:?}"), 2, |x, y| {
                        let texel = if within(pixels(4, 6, 20, 16), x, y) {
                            ramp(x - 4, y - 6)
                        } else if within(pixels(30, 20, 19, 13), x, y) {
                            ramp(x - 30 + 21, y - 20 + 3)
                        } else {
                            return under;
                        };
                        blend(under, levels(color), gray(texel, color, lcd.unwrap_or(&LcdParams::default())))
                    });
                }
            }
        }
    });
}

pub fn a_glyph_cut_by_a_clip_keeps_its_place(make: Make) {
    twice(make, SCENE, |bench| {
        let Some(atlas) = bench.mask([40, 24], ramp) else { return };
        let glyphs = [Glyph { atlas, src: pixels(5, 2, 30, 20), dst: rect(-4, 10, 30, 20), kind: GlyphKind::Coverage }];
        let draws = [
            Draw::PushClip { rect: rect(0, 13, 17, 40), radius: 0.0 },
            Draw::Text { glyphs: &glyphs, color: BLACK, lcd: None },
            Draw::PopClip,
        ];
        bench.paint(Load::Clear(WHITE), &[]);
        bench.paint_in(Load::Keep, &[pixels(0, 0, 9, 64), pixels(12, 0, 52, 22)], &draws);
        bench.shot().expect("a cut glyph", 1, |x, y| {
            let damaged = x < 9 || (x >= 12 && y < 22);
            if !damaged || !within(pixels(0, 13, 17, 17), x, y) {
                return WHITE;
            }
            blend(WHITE, levels(BLACK), f32::from(ramp(x + 4 + 5, y - 10 + 2)) / 255.0)
        });
    });
}

pub fn a_color_glyph_keeps_its_colors(make: Make) {
    twice(make, SCENE, |bench| {
        let atlas = bench.picture([32, 20], |x, y| glass(x % 16, y % 16));
        let glyphs = [Glyph { atlas, src: pixels(16, 2, 14, 12), dst: rect(9, 8, 14, 12), kind: GlyphKind::Color }];
        for alpha in [255, 128] {
            bench.paint(Load::Clear(TEAL), &[Draw::Text { glyphs: &glyphs, color: [0, 0, 0, alpha], lcd: None }]);
            bench.shot().expect(&format!("text of alpha {alpha}"), 2, |x, y| {
                if !within(pixels(9, 8, 14, 12), x, y) {
                    return TEAL;
                }
                blend(TEAL, levels(glass(x - 9, y - 8 + 2)), f32::from(alpha) / 255.0)
            });
        }
    });
}

pub fn text_alternates_between_more_pages_than_forty(make: Make) {
    const PAGES: i32 = 45;
    twice(make, SCENE, |bench| {
        let level = |page: i32| (page * 5 + 20) as u8;
        let mut pages = Vec::new();
        for page in 0..PAGES {
            let Some(id) = bench.mask([8, 8], |_, _| level(page)) else { return };
            pages.push(id);
        }
        // Neighbors are seven pages apart, and every page comes back later in the run.
        let glyphs: Vec<Glyph> = (0..256)
            .map(|i| Glyph {
                atlas: pages[(i * 7 % PAGES) as usize],
                src: pixels(2, 2, 4, 4),
                dst: rect(i % 16 * 4, i / 16 * 4, 4, 4),
                kind: GlyphKind::Coverage,
            })
            .collect();
        bench.paint(Load::Clear(WHITE), &[Draw::Text { glyphs: &glyphs, color: BLACK, lcd: None }]);
        bench.shot().expect("45 pages", 1, |x, y| {
            let page = (y / 4 * 16 + x / 4) * 7 % PAGES;
            blend(WHITE, levels(BLACK), f32::from(level(page)) / 255.0)
        });
    });
}

pub fn a_write_skips_what_lies_between_its_rows(make: Make) {
    twice(make, SCENE, |bench| {
        for format in [Format::Bgra8, Format::Rgba8, Format::Mask8] {
            if !bench.backend().accepts(format, Usage::Sampled) {
                continue;
            }
            let pixel = format.bytes_per_pixel();
            let (row, stride) = (24 * pixel, 24 * pixel + 7);
            let color = |x: i32, y: i32| [(x * 7) as u8, (y * 9) as u8, 40, 255];
            let packed: Vec<u8> = match format {
                Format::Mask8 => (0..20).flat_map(|y| (0..24).map(move |x| ramp(x, y))).collect(),
                _ => bytes(format, [24, 20], color),
            };
            let mut spaced = vec![0xaa; 19 * stride + row];
            for (y, source) in packed.chunks_exact(row).enumerate() {
                spaced[y * stride..y * stride + row].copy_from_slice(source);
            }
            let id = bench.create([24, 20], format, Usage::Sampled);
            bench.write(id, pixels(0, 0, 24, 20), stride, &spaced);
            let glyphs = [Glyph { atlas: id, src: pixels(0, 0, 24, 20), dst: rect(3, 5, 24, 20), kind: GlyphKind::Coverage }];
            let draw = match format {
                Format::Mask8 => Draw::Text { glyphs: &glyphs, color: BLACK, lcd: None },
                _ => place(id, [24, 20], [3, 5]),
            };
            bench.paint(Load::Clear(WHITE), &[draw]);
            bench.shot().expect(&format!("{format:?} with a stride of {stride}"), 1, |x, y| {
                let (tx, ty) = (x - 3, y - 5);
                if !within(pixels(0, 0, 24, 20), tx, ty) {
                    WHITE
                } else if format == Format::Mask8 {
                    blend(WHITE, levels(BLACK), f32::from(ramp(tx, ty)) / 255.0)
                } else {
                    color(tx, ty)
                }
            });
        }
    });
}

pub fn a_write_changes_only_its_region(make: Make) {
    twice(make, SCENE, |bench| {
        let id = bench.picture(SCENE, pattern);
        let format = bench.color_format(Usage::Sampled);
        for empty in [pixels(0, 0, 0, 5), pixels(7, 9, 12, 0), pixels(64, 64, 0, 0)] {
            bench.write(id, empty, 0, &[]);
        }
        bench.paint(Load::Clear(WHITE), &[place(id, SCENE, [0, 0])]);
        bench.shot().expect("after empty writes", 0, pattern);
        let region = pixels(11, 50, 53, 14);
        bench.write(id, region, 53 * 4, &bytes(format, [53, 14], |x, y| [x as u8, 0, y as u8, 255]));
        bench.paint(Load::Clear(WHITE), &[place(id, SCENE, [0, 0])]);
        bench.shot().expect("after a write to a corner", 0, |x, y| {
            if within(region, x, y) { [(x - 11) as u8, 0, (y - 50) as u8, 255] } else { pattern(x, y) }
        });
    });
}

pub fn pages_come_and_go_while_others_stay(make: Make) {
    const PAGE: [u32; 2] = [256, 256];
    twice(make, SCENE, |bench| {
        let format = bench.color_format(Usage::Sampled);
        let kept = [bench.picture(PAGE, |_, _| GREEN), bench.picture(PAGE, |_, _| BLUE)];
        let color = |cell: i32| [(cell * 3) as u8, 255 - (cell * 2) as u8, 77, 255];
        let part = |id, cell: i32, x| Draw::Image {
            id,
            src: pixels(100, 200, 4, 8),
            dst: rect(cell % 8 * 8 + x, cell / 8 * 8, 4, 8),
            filter: Filter::Linear,
            opacity: 1.0,
            tint: None,
            invert: 0.0,
        };
        bench.paint(Load::Clear(WHITE), &[]);
        for cell in 0..64 {
            let page = bench.create(PAGE, format, Usage::Sampled);
            bench.write(page, pixels(0, 0, 256, 256), 1024, &bytes(format, PAGE, |_, _| color(cell)));
            bench.paint(Load::Keep, &[part(page, cell, 0), part(kept[cell as usize % 2], cell, 4)]);
            bench.destroy(page);
        }
        bench.shot().expect("64 pages, one at a time", 0, |x, y| {
            let cell = y / 8 * 8 + x / 8;
            if x % 8 < 4 { color(cell) } else { [GREEN, BLUE][cell as usize % 2] }
        });
    });
}

pub fn a_texture_created_with_its_data_shows_it(make: Make) {
    twice(make, SCENE, |bench| {
        for format in [Format::Bgra8, Format::Rgba8] {
            if !bench.backend().accepts(format, Usage::Sampled) {
                continue;
            }
            let packed = bytes(format, [30, 30], pattern);
            let mut spaced = vec![0xaa; 29 * 128 + 120];
            for (y, source) in packed.chunks_exact(120).enumerate() {
                spaced[y * 128..y * 128 + 120].copy_from_slice(source);
            }
            let id = bench.id();
            let made = bench.backend().create_sampled_with_data(id, [30, 30], format, 128, &spaced).expect("create with data");
            if !made {
                // The caller goes on with the same ID.
                let op = Resource::Create { id, size: [30, 30], format, usage: Usage::Sampled };
                bench.resource(op).expect("create after a declined upload");
                bench.write(id, pixels(0, 0, 30, 30), 128, &spaced);
            }
            bench.paint(Load::Clear(WHITE), &[place(id, [30, 30], [0, 0])]);
            bench.shot().expect(&format!("{format:?}, made at once: {made}"), 0, |x, y| {
                if x < 30 && y < 30 { pattern(x, y) } else { WHITE }
            });
        }
    });
}

pub fn an_image_written_twice_in_a_frame_shows_both_versions(make: Make) {
    twice(make, SCENE, |bench| {
        let format = bench.color_format(Usage::Sampled);
        let whole = pixels(0, 0, 16, 16);
        let id = bench.create([16, 16], format, Usage::Sampled);
        let page = bench.mask([16, 16], |_, _| 0);
        bench.paint(Load::Clear(WHITE), &[]);
        for (step, color) in [RED, GREEN, BLUE, TEAL].into_iter().enumerate() {
            let x = step as i32 * 16;
            bench.write(id, whole, 64, &bytes(format, [16, 16], |_, _| color));
            bench.paint(Load::Keep, &[place(id, [16, 16], [x, 0])]);
            if let Some(atlas) = page {
                bench.write(atlas, whole, 16, &[step as u8 * 60 + 20; 256]);
                let glyphs = [Glyph { atlas, src: whole, dst: rect(x, 20, 16, 16), kind: GlyphKind::Coverage }];
                bench.paint(Load::Keep, &[Draw::Text { glyphs: &glyphs, color: BLACK, lcd: None }]);
            }
        }
        bench.shot().expect("four versions", 1, |x, y| {
            let step = x / 16;
            if y < 16 {
                [RED, GREEN, BLUE, TEAL][step as usize]
            } else if page.is_some() && (20..36).contains(&y) {
                blend(WHITE, levels(BLACK), (step * 60 + 20) as f32 / 255.0)
            } else {
                WHITE
            }
        });
    });
}

pub fn passes_on_targets_of_different_sizes_share_a_frame(make: Make) {
    twice(make, SCENE, |bench| {
        const SMALL: [u32; 2] = [16, 16];
        const LONG: [u32; 2] = [64, 9];
        let (small, long) = (bench.layer(SMALL), bench.layer(LONG));
        let everything = [bench.whole()];
        let (all_small, all_long) = ([pixels(0, 0, 16, 16)], [pixels(0, 0, 64, 9)]);
        let on_small = [fill(rect(4, 4, 8, 8), RED)];
        let on_scene = [fill(rect(32, 32, 32, 32), GREEN), place(small, SMALL, [0, 0])];
        let on_long = [fill(rect(60, 0, 4, 9), BLUE), place(small, SMALL, [20, 0])];
        let at_last = [place(long, LONG, [0, 20]), fill(rect(0, 60, 64, 4), BLACK)];
        let pass = |target, load, damage, draws| Work::Pass(Pass { target, origin: [0, 0], load, damage, draws });
        bench
            .run(&[
                pass(Target::Texture(small), Load::Clear(TEAL), &all_small, &on_small),
                pass(Target::Scene, Load::Clear(WHITE), &everything, &on_scene),
                pass(Target::Texture(long), Load::Clear(NOTHING), &all_long, &on_long),
                pass(Target::Scene, Load::Keep, &everything, &at_last),
            ])
            .expect("four passes");
        let stamp = |x, y| if within(pixels(4, 4, 8, 8), x, y) { RED } else { TEAL };
        bench.shot().expect("three targets", 0, |x, y| {
            if y >= 60 {
                BLACK
            } else if within(pixels(32, 32, 32, 28), x, y) {
                GREEN
            } else if within(all_small[0], x, y) {
                stamp(x, y)
            } else if within(pixels(20, 20, 16, 9), x, y) {
                stamp(x - 20, y - 20)
            } else if within(pixels(60, 20, 4, 9), x, y) {
                BLUE
            } else {
                WHITE
            }
        });
    });
}
