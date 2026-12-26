//! Cross-platform raster image decoder plugin for vitreo using the `image` crate.

use std::io::{self, Cursor};

use image::imageops::FilterType;
use image::ImageReader;
use vitreo_core::codec::{checked_pixels, target_size, Image, Request};

fn premultiply_bgra(rgba: &[u8]) -> Vec<u32> {
    let mut pixels = Vec::with_capacity(rgba.len() / 4);
    for px in rgba.chunks_exact(4) {
        let a = px[3] as u32;
        let r = (px[0] as u32 * a + 127) / 255;
        let g = (px[1] as u32 * a + 127) / 255;
        let b = (px[2] as u32 * a + 127) / 255;
        pixels.push((a << 24) | (r << 16) | (g << 8) | b);
    }
    pixels
}

fn invalid<E: Into<Box<dyn std::error::Error + Send + Sync>>>(e: E) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e)
}

/// Decodes PNG, JPEG, BMP, GIF, and WebP bytes into premultiplied BGRA8 pixels.
pub fn decode(_source: &str, bytes: &[u8], request: Request) -> io::Result<Image> {
    let reader = || ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(invalid);
    let (nw, nh) = reader()?.into_dimensions().map_err(invalid)?;
    if nw == 0 || nh == 0 {
        return Err(invalid("empty image"));
    }
    if request == Request::Probe {
        return Ok(Image::probe([nw, nh]));
    }
    let (tw, th) = target_size([nw, nh], request);
    if checked_pixels(tw, th).is_none() {
        return Err(invalid("image exceeds size limits"));
    }
    let decoded = reader()?.decode().map_err(invalid)?;
    let img = if (tw, th) == (nw, nh) {
        decoded
    } else {
        decoded.resize_exact(tw, th, FilterType::Triangle)
    };
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Ok(Image {
        natural: [nw, nh],
        size: [w, h],
        pixels: premultiply_bgra(rgba.as_raw()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn probes_decodes_and_scales_fixtures() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let jpg = std::fs::read(root.join("assets/hills.jpg")).unwrap();
        let probe = decode("hills.jpg", &jpg, Request::Probe).unwrap();
        assert_eq!(probe.natural, [960, 600]);
        assert!(probe.pixels.is_empty());

        let scaled = decode("hills.jpg", &jpg, Request::Cover([240, 135])).unwrap();
        assert_eq!(scaled.natural, [960, 600]);
        assert_eq!(scaled.size, [240, 150]);
        assert_eq!(scaled.pixels.len(), 240 * 150);

        let png = std::fs::read(root.join("assets/icon.png")).unwrap();
        let full = decode("icon.png", &png, Request::Full).unwrap();
        assert!(full.size[0] > 0 && full.size[1] > 0);
        assert_eq!(full.pixels.len(), (full.size[0] * full.size[1]) as usize);
        assert!(full.pixels.iter().any(|&p| (p >> 24) > 0));
    }
}
