//! Checks an implementation of [Backend] by its pixels, against values computed here from the
//! drawing contract. What the contract leaves open is as the Direct3D 11 backend does it.

mod bench;
mod frames;
mod layers;
mod paint;
mod pictures;
mod tools;

use std::panic::catch_unwind;
use vitreo_core::render::{Backend, Size};

pub trait Offscreen {
    fn backend(&mut self) -> &mut dyn Backend;
    /// The scene as premultiplied RGBA, row by row from the top, with all that was submitted drawn.
    /// Called only while a frame is acquired.
    fn read(&mut self) -> Vec<[u8; 4]>;
}

/// Makes a backend whose scene has this size. It is not configured yet.
pub type Make = fn(Size) -> Box<dyn Offscreen>;

pub struct Case {
    pub name: &'static str,
    pub run: fn(Make),
}

const fn case(name: &'static str, run: fn(Make)) -> Case {
    Case { name, run }
}

pub const CASES: &[Case] = &[
    case("black_at_half_over_white_is_middle_gray", paint::black_at_half_over_white_is_middle_gray),
    case("premultiplied_colors_go_over_what_is_there", paint::premultiplied_colors_go_over_what_is_there),
    case("an_edge_belongs_to_the_box_it_starts", paint::an_edge_belongs_to_the_box_it_starts),
    case("nothing_outside_the_damage_changes", paint::nothing_outside_the_damage_changes),
    case("a_clear_replaces_only_the_damage", paint::a_clear_replaces_only_the_damage),
    case("an_origin_moves_every_primitive", paint::an_origin_moves_every_primitive),
    case("a_part_repainted_is_the_whole_repainted", paint::a_part_repainted_is_the_whole_repainted),
    case("a_pixel_repainted_blends_in_order", paint::a_pixel_repainted_blends_in_order),
    case("a_shadow_repainted_in_parts_is_the_whole_shadow", paint::a_shadow_repainted_in_parts_is_the_whole_shadow),
    case("a_backdrop_painted_in_a_part_is_that_part_of_the_whole", paint::a_backdrop_painted_in_a_part_is_that_part_of_the_whole),
    case("a_fill_rounds_its_corners", paint::a_fill_rounds_its_corners),
    case("a_stroke_lies_inside_its_box", paint::a_stroke_lies_inside_its_box),
    case("a_wedge_opens_clockwise_from_the_right", paint::a_wedge_opens_clockwise_from_the_right),
    case("a_radial_gradient_follows_its_stops", paint::a_radial_gradient_follows_its_stops),
    case("a_filter_picks_a_texel_or_mixes_four", paint::a_filter_picks_a_texel_or_mixes_four),
    case("an_image_takes_opacity_tint_and_invert", pictures::an_image_takes_opacity_tint_and_invert),
    case("a_part_of_an_image_shows_nothing_around_it", pictures::a_part_of_an_image_shows_nothing_around_it),
    case("a_format_names_the_order_of_its_bytes", pictures::a_format_names_the_order_of_its_bytes),
    case("a_large_picture_is_drawn_as_a_small_one", pictures::a_large_picture_is_drawn_as_a_small_one),
    case("a_mask_covers_text_with_its_color", pictures::a_mask_covers_text_with_its_color),
    case("a_glyph_cut_by_a_clip_keeps_its_place", pictures::a_glyph_cut_by_a_clip_keeps_its_place),
    case("a_color_glyph_keeps_its_colors", pictures::a_color_glyph_keeps_its_colors),
    case("text_alternates_between_more_pages_than_forty", pictures::text_alternates_between_more_pages_than_forty),
    case("a_write_skips_what_lies_between_its_rows", pictures::a_write_skips_what_lies_between_its_rows),
    case("a_write_changes_only_its_region", pictures::a_write_changes_only_its_region),
    case("pages_come_and_go_while_others_stay", pictures::pages_come_and_go_while_others_stay),
    case("a_texture_created_with_its_data_shows_it", pictures::a_texture_created_with_its_data_shows_it),
    case("an_image_written_twice_in_a_frame_shows_both_versions", pictures::an_image_written_twice_in_a_frame_shows_both_versions),
    case("passes_on_targets_of_different_sizes_share_a_frame", pictures::passes_on_targets_of_different_sizes_share_a_frame),
    case("a_square_clip_cuts_until_it_is_popped", layers::a_square_clip_cuts_until_it_is_popped),
    case("a_round_clip_cuts_the_corners_of_what_it_holds", layers::a_round_clip_cuts_the_corners_of_what_it_holds),
    case("a_round_clip_cuts_within_another", layers::a_round_clip_cuts_within_another),
    case("a_round_clip_cuts_a_transparent_layer", layers::a_round_clip_cuts_a_transparent_layer),
    case("unbalanced_clips_are_refused", layers::unbalanced_clips_are_refused),
    case("a_scroll_moves_its_area_over_itself", layers::a_scroll_moves_its_area_over_itself),
    case("a_scroll_that_does_not_fit_moves_nothing", layers::a_scroll_that_does_not_fit_moves_nothing),
    case("a_scroll_moves_what_was_drawn_before_it", layers::a_scroll_moves_what_was_drawn_before_it),
    case("a_backdrop_blurs_as_much_as_three_boxes", layers::a_backdrop_blurs_as_much_as_three_boxes),
    case("a_backdrop_reads_only_its_own_box", layers::a_backdrop_reads_only_its_own_box),
    case("a_backdrop_in_an_opaque_layer_blurs_the_layer", layers::a_backdrop_in_an_opaque_layer_blurs_the_layer),
    case("a_backdrop_in_a_transparent_layer_blurs_the_scene", layers::a_backdrop_in_a_transparent_layer_blurs_the_scene),
    case("a_shadow_without_blur_is_a_shape", layers::a_shadow_without_blur_is_a_shape),
    case("a_shadow_that_shrinks_to_nothing_is_not_drawn", layers::a_shadow_that_shrinks_to_nothing_is_not_drawn),
    case("an_inset_shadow_lies_around_its_hole", layers::an_inset_shadow_lies_around_its_hole),
    case("a_blurred_shadow_fades_as_three_boxes_do", layers::a_blurred_shadow_fades_as_three_boxes_do),
    case("a_layer_is_drawn_into_a_layer", layers::a_layer_is_drawn_into_a_layer),
    case("a_texture_destroyed_after_its_draw_was_drawn", frames::a_texture_destroyed_after_its_draw_was_drawn),
    case("ids_of_another_window_or_generation_are_refused", frames::ids_of_another_window_or_generation_are_refused),
    case("a_pass_does_not_read_its_own_target", frames::a_pass_does_not_read_its_own_target),
    case("a_pass_with_an_unknown_id_is_refused", frames::a_pass_with_an_unknown_id_is_refused),
    case("a_frame_is_acquired_once_and_before_drawing", frames::a_frame_is_acquired_once_and_before_drawing),
    case("an_abort_or_another_size_forgets_the_scene", frames::an_abort_or_another_size_forgets_the_scene),
    case("a_kept_scene_is_the_one_presented", frames::a_kept_scene_is_the_one_presented),
    case("a_present_may_have_no_damage", frames::a_present_may_have_no_damage),
];

/// Runs every case, each under `catch_unwind`, and panics at the end with every failure's name and message.
pub fn run(make: Make) {
    run_without(make, &[]);
}

/// `run` without the cases of these names, which the caller has a reason to leave out.
pub fn run_without(make: Make, names: &[&str]) {
    let mut failures = Vec::new();
    for case in CASES.iter().filter(|case| !names.contains(&case.name)) {
        let test = case.run;
        if let Err(panic) = catch_unwind(move || test(make)) {
            let message: &str = match (panic.downcast_ref::<String>(), panic.downcast_ref::<&str>()) {
                (Some(message), _) => message,
                (None, Some(message)) => *message,
                (None, None) => "a panic without a message",
            };
            failures.push(format!("{}: {message}", case.name));
        }
    }
    assert!(failures.is_empty(), "{} of {} cases failed\n{}", failures.len(), CASES.len(), failures.join("\n"));
}
