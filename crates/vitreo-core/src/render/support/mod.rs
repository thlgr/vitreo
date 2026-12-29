//! What the renderers share: the math of blurs, shadows and rounded clips, how a pass is read
//! whether lent or handed, and the thread that draws.

mod blur;
mod clips;
mod pass;
#[cfg(not(target_arch = "wasm32"))]
mod present;

pub use blur::{blur_support, choose_blur, joined_boxes, shadow_shape, BlurPath};
pub use clips::{Painter, PassClips};
pub use pass::{
    convert_pixels, corner_squares, native_scalar, render_color, rgba, scroll_fits, target_local, Drawn, Draws, Handed,
};
#[cfg(not(target_arch = "wasm32"))]
pub use present::{in_move_size_loop, Presenter, Work};
