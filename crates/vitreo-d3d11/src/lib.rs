//! Direct3D 11 drawing backend for vitreo: `Plugins::default().renderer(vitreo_d3d11::backend)`.
#![cfg(windows)]

mod backend;
#[cfg(all(test, windows))]
mod conformance;
mod device;
mod draw;
mod effects;
mod ffi;

pub use backend::{backend, copy_frame, device, show_frame};
