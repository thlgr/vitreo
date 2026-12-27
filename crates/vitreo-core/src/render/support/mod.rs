//! What the renderers share: the math of blurs, shadows and rounded clips, how a pass is read
//! whether lent or handed, and the thread that draws.

mod blur;
mod pass;
#[cfg(not(target_arch = "wasm32"))]
mod present;

pub use blur::{blur_support, halved_blur_boxes, halved_roi, joined_boxes, scaled_blur_radii, shadow_shape};
pub use pass::{
    convert_pixels, corner_squares, native_scalar, reaches_corner, render_color, rgba, rounds, scroll_fits,
    target_local, Drawn, Draws, Handed,
};
#[cfg(not(target_arch = "wasm32"))]
pub use present::{in_move_size_loop, Presenter, Work};
