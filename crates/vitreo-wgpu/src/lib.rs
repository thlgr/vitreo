//! wgpu drawing backend for vitreo: `Plugins::default().renderer(vitreo_wgpu::backend)`.
#![cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
// vitreo has no macOS window host yet: only tests construct a backend there.
#![cfg_attr(target_os = "macos", allow(dead_code))]

mod backend;
mod cache;
#[cfg(test)]
mod conformance;
#[cfg(test)]
mod counters;
mod draw;
mod effects;
mod frame;
mod gpu;
mod pages;
mod screen;
mod shader;
mod worker;

#[cfg(any(target_os = "windows", target_os = "linux"))]
pub use backend::backend;
