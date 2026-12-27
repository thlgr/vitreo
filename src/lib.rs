pub use vitreo_core::*;

#[cfg(all(any(target_os = "windows", target_os = "linux"), feature = "images"))]
pub use vitreo_image::{failed as image_failed, image, img, rgba as image_rgba, size as image_size, ImageExt, ImageFit, ImageSource};

#[cfg(all(target_os = "windows", feature = "directwrite"))]
pub use vitreo_directwrite::{load_font, Font};

#[cfg(all(target_os = "linux", feature = "freetype"))]
pub use vitreo_freetype::{load_font, Font};

#[cfg(any(target_os = "windows", target_os = "linux"))]
mod defaults {
    use vitreo_core::{Element, Plugins, Window};

    /// Returns the default plugins for the current platform and enabled Cargo features.
    pub fn default_plugins() -> Plugins {
        let mut plugins = Plugins::default();
        #[cfg(all(target_os = "windows", feature = "d3d11"))]
        {
            plugins = plugins.renderer(vitreo_d3d11::backend);
        }
        #[cfg(all(target_os = "linux", feature = "wgpu"))]
        {
            plugins = plugins.renderer(vitreo_wgpu::backend);
        }
        #[cfg(all(target_os = "windows", feature = "directwrite"))]
        {
            plugins = plugins.text(vitreo_directwrite::engine);
        }
        #[cfg(all(target_os = "linux", feature = "freetype"))]
        {
            plugins = plugins.text(vitreo_freetype::engine);
        }
        plugins
    }

    /// Runs the UI event loop using default platform plugins
    /// (Windows: DX11, DirectWrite, WIC; Linux: wgpu, FreeType, and `image`).
    pub fn run(window: Window, build: impl FnOnce() -> Element + 'static) -> std::io::Result<()> {
        #[cfg(any(
            all(target_os = "windows", feature = "images", feature = "wic"),
            all(target_os = "linux", feature = "images", feature = "image-rs"),
        ))]
        let _clear = {
            struct ClearDecoder;
            impl Drop for ClearDecoder {
                fn drop(&mut self) {
                    vitreo_image::clear_decoder();
                }
            }
            #[cfg(all(target_os = "windows", feature = "images", feature = "wic"))]
            vitreo_image::set_decoder(vitreo_wic::decode);
            #[cfg(all(target_os = "linux", feature = "images", feature = "image-rs"))]
            vitreo_image::set_decoder(vitreo_image_rs::decode);
            ClearDecoder
        };
        vitreo_core::run_with(window, default_plugins(), build)
    }
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
pub use defaults::{default_plugins, run};
