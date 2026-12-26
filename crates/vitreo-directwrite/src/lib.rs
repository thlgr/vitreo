//! DirectWrite text engine for vitreo: `Plugins::default().text(vitreo_directwrite::engine)`.
#![cfg(windows)]
#![allow(non_snake_case)]

mod engine;

use std::path::Path;

/// Creates a DirectWrite text engine for one window.
pub fn engine() -> std::io::Result<Box<dyn vitreo_core::text::Engine>> {
    engine::TextRenderer::new()
        .map(|text| Box::new(text) as Box<dyn vitreo_core::text::Engine>)
        .map_err(std::io::Error::other)
}

/// A private font that engines created by [`engine`] can select by family name,
/// for example with `.font_face(Face::Named("Family"))`. It is unregistered when dropped.
pub struct Font(u64);

impl Drop for Font {
    fn drop(&mut self) {
        engine::unregister_private_font(self.0);
    }
}

/// Registers a TrueType or OpenType file, or the bytes `embed-assets` embedded for `path`.
pub fn load_font(path: impl AsRef<Path>) -> std::io::Result<Font> {
    let path = path.as_ref();
    let name = path.to_string_lossy();
    let id = match vitreo_core::embedded(&name) {
        Some(bytes) => engine::register_private_font(&name, bytes)?,
        None => engine::register_private_font(&name, &std::fs::read(path)?)?,
    };
    Ok(Font(id))
}

#[cfg(test)]
mod tests {
    use vitreo_core::text::{Face, GlyphOut, Style};

    #[test]
    fn letter_spacing_widens_measure_and_spreads_glyphs() {
        let mut engine = super::engine().unwrap();
        let style = |letter_spacing| Style { face: Face::Ui, size: 14, weight: 400, italic: false, strike: false, letter_spacing };
        let (plain, h) = engine.measure("abcd", style(0.0));
        let (spaced, spaced_h) = engine.measure("abcd", style(2.0));
        assert!((spaced - plain - 8).abs() <= 1, "{plain} -> {spaced}");
        assert_eq!(h, spaced_h);
        let xs = |engine: &mut Box<dyn vitreo_core::text::Engine>, s| {
            let mut out = Vec::new();
            engine.layout("abcd", style(s), &mut out).unwrap();
            out.iter().filter_map(|g| match g { GlyphOut::Glyph { x, .. } => Some(*x), _ => None }).collect::<Vec<_>>()
        };
        let (a, b) = (xs(&mut engine, 0.0), xs(&mut engine, 2.0));
        assert_eq!(a.len(), 4);
        assert!((b[3] - a[3] - 6).abs() <= 1, "{a:?} {b:?}");
    }

    #[test]
    fn the_underline_sits_below_the_baseline_inside_the_line_box() {
        let mut engine = super::engine().unwrap();
        let style = Style { face: Face::Ui, size: 14, weight: 400, italic: false, strike: false, letter_spacing: 0.0 };
        let (_, h) = engine.measure("x", style);
        let (top, thick) = engine.underline(style).expect("DirectWrite knows the font's underline");
        assert!(top > h / 2 && top < h, "{top} in a {h} px line");
        assert!((1..=3).contains(&thick), "{thick}");
    }
}
