//! Windows Imaging Component (WIC) and Direct2D SVG image decoder for vitreo.
#![cfg(windows)]
#![allow(non_snake_case)]

use vitreo_core::codec::{checked_pixels, target_size, Image, Request, MAX_DIM};
use vitreo_core::com::{method, ComPtr as Com, Guid};
use std::cell::RefCell;
use std::ffi::c_void;
use std::io;
use std::path::Path;

#[repr(C)]
struct SizeF {
    width: f32,
    height: f32,
}

#[repr(C)]
struct ColorF {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

#[repr(C)]
struct PixelFormat {
    format: u32,
    alpha_mode: u32,
}

#[repr(C)]
struct RenderTargetProperties {
    target_type: u32,
    pixel_format: PixelFormat,
    dpi_x: f32,
    dpi_y: f32,
    usage: u32,
    min_level: u32,
}

#[repr(C)]
struct Matrix3x2 {
    m11: f32,
    m12: f32,
    m21: f32,
    m22: f32,
    dx: f32,
    dy: f32,
}

const CLSID_WIC_IMAGING_FACTORY: Guid = Guid::new(0xcacaf262, 0x9370, 0x4615, [0xa1, 0x3b, 0x9f, 0x55, 0x39, 0xda, 0x4c, 0x0a]);
const IID_WIC_IMAGING_FACTORY: Guid = Guid::new(0xec5ec8a9, 0xc395, 0x4314, [0x9c, 0x77, 0x54, 0xd7, 0xa9, 0x35, 0xff, 0x70]);
const IID_D2D_FACTORY: Guid = Guid::new(0x06152247, 0x6f50, 0x465a, [0x92, 0x45, 0x11, 0x8b, 0xfd, 0x3b, 0x60, 0x07]);
const IID_D2D_DEVICE_CONTEXT5: Guid = Guid::new(0x7836d248, 0x68cc, 0x4df6, [0xb9, 0xe8, 0xde, 0x99, 0x1b, 0xf6, 0x2e, 0xb7]);
const GUID_WIC_PIXEL_FORMAT_32BPP_PBGRA: Guid = Guid::new(0x6fddc324, 0x4e03, 0x4bfe, [0xb1, 0x85, 0x3d, 0x77, 0x76, 0x8d, 0xc9, 0x10]);

#[link(name = "ole32")]
extern "system" {
    fn CoCreateInstance(
        clsid: *const Guid,
        outer: *mut c_void,
        context: u32,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> i32;
    fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
    fn CoUninitialize();
}

#[link(name = "windowscodecs")]
extern "system" {}

#[link(name = "d2d1")]
extern "system" {
    fn D2D1CreateFactory(
        factory_type: u32,
        iid: *const c_void,
        options: *const c_void,
        out: *mut *mut c_void,
    ) -> i32;
}

#[link(name = "shlwapi")]
extern "system" {
    fn SHCreateMemStream(init: *const u8, size: u32) -> *mut c_void;
}

struct ThreadCom {
    init: bool,
    wic: RefCell<Option<Com>>,
    d2d: RefCell<Option<Com>>,
}

impl Drop for ThreadCom {
    fn drop(&mut self) {
        // Release cached COM factories before tearing down this thread's COM apartment.
        self.d2d.borrow_mut().take();
        self.wic.borrow_mut().take();
        if self.init {
            unsafe { CoUninitialize(); }
        }
    }
}

thread_local! {
    static COM: ThreadCom = ThreadCom {
        init: unsafe { CoInitializeEx(std::ptr::null_mut(), 0) } >= 0,
        wic: RefCell::new(None),
        d2d: RefCell::new(None),
    };
}

fn with_wic<R>(f: impl FnOnce(*mut c_void) -> Option<R>) -> Option<R> {
    COM.with(|com| {
        let mut slot = com.wic.borrow_mut();
        if slot.is_none() {
            let mut ptr = std::ptr::null_mut();
            let hr = unsafe {
                CoCreateInstance(&CLSID_WIC_IMAGING_FACTORY, std::ptr::null_mut(), 1, &IID_WIC_IMAGING_FACTORY, &mut ptr)
            };
            if hr < 0 { return None; }
            *slot = Com::new(ptr);
        }
        f(slot.as_ref()?.as_ptr())
    })
}

fn with_d2d<R>(f: impl FnOnce(*mut c_void) -> Option<R>) -> Option<R> {
    COM.with(|com| {
        let mut slot = com.d2d.borrow_mut();
        if slot.is_none() {
            let mut ptr = std::ptr::null_mut();
            let hr = unsafe {
                D2D1CreateFactory(0, (&IID_D2D_FACTORY as *const Guid).cast(), std::ptr::null(), &mut ptr)
            };
            if hr < 0 { return None; }
            *slot = Com::new(ptr);
        }
        f(slot.as_ref()?.as_ptr())
    })
}

fn copy_bitmap(natural: [u32; 2], width: u32, height: u32, source: *mut c_void) -> Option<Image> {
    let count = checked_pixels(width, height)?;
    let mut pixels = vec![0u32; count];
    let copy: unsafe extern "system" fn(*mut c_void, *const c_void, u32, u32, *mut u8) -> i32 =
        unsafe { method(source, 7) };
    let hr = unsafe {
        copy(
            source,
            std::ptr::null(),
            width.checked_mul(4)?,
            u32::try_from(count.checked_mul(4)?).ok()?,
            pixels.as_mut_ptr() as *mut u8,
        )
    };
    if hr < 0 {
        return None;
    }
    Some(Image {
        natural,
        size: [width, height],
        pixels,
    })
}

fn is_svg(source: &str, bytes: &[u8]) -> bool {
    let clean = source.split(['?', '#']).next().unwrap_or(source);
    if Path::new(clean)
        .extension()
        .and_then(|v| v.to_str())
        .is_some_and(|v| v.eq_ignore_ascii_case("svg"))
    {
        return true;
    }
    let head = &bytes[..bytes.len().min(256)];
    let text = String::from_utf8_lossy(head);
    let trimmed = text.trim_start();
    trimmed.starts_with("<svg") || (trimmed.starts_with("<?xml") && trimmed.contains("<svg"))
}

fn decode_raster(bytes: &[u8], request: Request) -> Option<Image> {
    let len = u32::try_from(bytes.len()).ok()?;
    with_wic(|factory| {
        let stream = Com::new(unsafe { SHCreateMemStream(bytes.as_ptr(), len) })?;
        let mut decoder_ptr = std::ptr::null_mut();
        let create_decoder: unsafe extern "system" fn(
            *mut c_void, *mut c_void, *const Guid, u32, *mut *mut c_void,
        ) -> i32 = unsafe { method(factory, 4) };
        if unsafe { create_decoder(factory, stream.as_ptr(), std::ptr::null(), 0, &mut decoder_ptr) } < 0 {
            return None;
        }
        let decoder = Com::new(decoder_ptr)?;
        let get_frame: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
            unsafe { method(decoder.as_ptr(), 13) };
        let mut frame_ptr = std::ptr::null_mut();
        if unsafe { get_frame(decoder.as_ptr(), 0, &mut frame_ptr) } < 0 {
            return None;
        }
        let frame = Com::new(frame_ptr)?;
        let get_size: unsafe extern "system" fn(*mut c_void, *mut u32, *mut u32) -> i32 =
            unsafe { method(frame.as_ptr(), 3) };
        let (mut width, mut height) = (0, 0);
        if unsafe { get_size(frame.as_ptr(), &mut width, &mut height) } < 0 || width == 0 || height == 0 {
            return None;
        }
        let natural = [width, height];
        if request == Request::Probe {
            return Some(Image::probe(natural));
        }
        let (target_width, target_height) = target_size(natural, request);
        let scaler = if target_width != width || target_height != height {
            let create_scaler: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                unsafe { method(factory, 11) };
            let mut ptr = std::ptr::null_mut();
            if unsafe { create_scaler(factory, &mut ptr) } < 0 {
                return None;
            }
            let scaler = Com::new(ptr)?;
            let initialize: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, u32, u32) -> i32 =
                unsafe { method(scaler.as_ptr(), 8) };
            if unsafe { initialize(scaler.as_ptr(), frame.as_ptr(), target_width, target_height, 3) } < 0 {
                return None;
            }
            Some(scaler)
        } else {
            None
        };
        let source = scaler.as_ref().map_or(frame.as_ptr(), Com::as_ptr);
        let create_converter: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            unsafe { method(factory, 10) };
        let mut converter_ptr = std::ptr::null_mut();
        if unsafe { create_converter(factory, &mut converter_ptr) } < 0 {
            return None;
        }
        let converter = Com::new(converter_ptr)?;
        let initialize: unsafe extern "system" fn(
            *mut c_void, *mut c_void, *const Guid, u32, *mut c_void, f64, u32,
        ) -> i32 = unsafe { method(converter.as_ptr(), 8) };
        if unsafe {
            initialize(
                converter.as_ptr(),
                source,
                &GUID_WIC_PIXEL_FORMAT_32BPP_PBGRA,
                0,
                std::ptr::null_mut(),
                0.0,
                0,
            )
        } < 0
        {
            return None;
        }
        copy_bitmap(natural, target_width, target_height, converter.as_ptr())
    })
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    let name_bytes = name.as_bytes();
    let mut start = 0;
    while start + name_bytes.len() <= bytes.len() {
        let relative = tag[start..].find(name)?;
        let at = start + relative;
        let before_ok = at == 0 || bytes[at - 1].is_ascii_whitespace() || bytes[at - 1] == b'<';
        let mut pos = at + name_bytes.len();
        let after_ok = pos == bytes.len() || bytes[pos].is_ascii_whitespace() || bytes[pos] == b'=';
        if before_ok && after_ok {
            while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if pos < bytes.len() && bytes[pos] == b'=' {
                pos += 1;
                while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                    pos += 1;
                }
                if pos < bytes.len() && (bytes[pos] == b'\'' || bytes[pos] == b'"') {
                    let quote = bytes[pos];
                    pos += 1;
                    let end = tag[pos..].find(quote as char)? + pos;
                    return Some(&tag[pos..end]);
                }
            }
        }
        start = at + name_bytes.len();
    }
    None
}

fn length(value: &str) -> Option<f32> {
    let value = value.trim();
    let end = value
        .char_indices()
        .take_while(|(_, c)| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'))
        .map(|(i, c)| i + c.len_utf8())
        .last()?;
    let n: f32 = value[..end].parse().ok()?;
    if !n.is_finite() || n <= 0.0 {
        return None;
    }
    match value[end..].trim() {
        "" | "px" => Some(n),
        "pt" => Some(n * 96.0 / 72.0),
        "pc" => Some(n * 16.0),
        "in" => Some(n * 96.0),
        "cm" => Some(n * 96.0 / 2.54),
        "mm" => Some(n * 96.0 / 25.4),
        _ => None,
    }
}

fn svg_size(source: &[u8]) -> (u32, u32) {
    let text = String::from_utf8_lossy(source);
    let Some(start) = text.find("<svg") else { return (300, 150) };
    let tail = &text[start..];
    let mut quote = None;
    let mut end = tail.len();
    for (i, c) in tail.char_indices() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
        } else if c == '\'' || c == '"' {
            quote = Some(c);
        } else if c == '>' {
            end = i;
            break;
        }
    }
    let tag = &tail[..end];
    let view_box = attribute(tag, "viewBox").and_then(|v| {
        let values: Vec<f32> = v
            .split(|c: char| c.is_ascii_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse().ok())
            .collect();
        if values.len() == 4 && values[2] > 0.0 && values[3] > 0.0 {
            Some((values[2], values[3]))
        } else {
            None
        }
    });
    let width = attribute(tag, "width").and_then(length);
    let height = attribute(tag, "height").and_then(length);
    let (vw, vh) = view_box.unwrap_or((300.0, 150.0));
    let (width, height) = match (width, height) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, w * vh / vw),
        (None, Some(h)) => (h * vw / vh, h),
        (None, None) => (vw, vh),
    };
    let width = width.ceil().clamp(1.0, MAX_DIM as f32) as u32;
    let height = height.ceil().clamp(1.0, MAX_DIM as f32) as u32;
    (width, height)
}

fn decode_svg(source: &[u8], request: Request) -> Option<Image> {
    let len = u32::try_from(source.len()).ok()?;
    let (viewport_width, viewport_height) = svg_size(source);
    let natural = [viewport_width, viewport_height];
    if request == Request::Probe {
        return Some(Image::probe(natural));
    }
    let (width, height) = target_size(natural, request);
    checked_pixels(width, height)?;
    let bitmap = with_wic(|wic| {
        let create_bitmap: unsafe extern "system" fn(
            *mut c_void, u32, u32, *const Guid, u32, *mut *mut c_void,
        ) -> i32 = unsafe { method(wic, 17) };
        let mut bitmap_ptr = std::ptr::null_mut();
        if unsafe { create_bitmap(wic, width, height, &GUID_WIC_PIXEL_FORMAT_32BPP_PBGRA, 2, &mut bitmap_ptr) } < 0 {
            return None;
        }
        Com::new(bitmap_ptr)
    })?;
    with_d2d(|factory| {
        let props = RenderTargetProperties {
            target_type: 1,
            pixel_format: PixelFormat { format: 87, alpha_mode: 1 },
            dpi_x: 96.0,
            dpi_y: 96.0,
            usage: 0,
            min_level: 0,
        };
        let create_target: unsafe extern "system" fn(
            *mut c_void, *mut c_void, *const RenderTargetProperties, *mut *mut c_void,
        ) -> i32 = unsafe { method(factory, 13) };
        let mut target_ptr = std::ptr::null_mut();
        if unsafe { create_target(factory, bitmap.as_ptr(), &props, &mut target_ptr) } < 0 {
            return None;
        }
        let target = Com::new(target_ptr)?;
        let context = unsafe { target.query(&IID_D2D_DEVICE_CONTEXT5) }?;
        let stream = Com::new(unsafe { SHCreateMemStream(source.as_ptr(), len) })?;
        let create_svg: unsafe extern "system" fn(
            *mut c_void, *mut c_void, SizeF, *mut *mut c_void,
        ) -> i32 = unsafe { method(context.as_ptr(), 115) };
        let mut svg_ptr = std::ptr::null_mut();
        if unsafe {
            create_svg(
                context.as_ptr(),
                stream.as_ptr(),
                SizeF { width: viewport_width as f32, height: viewport_height as f32 },
                &mut svg_ptr,
            )
        } < 0
        {
            return None;
        }
        let svg = Com::new(svg_ptr)?;
        let set_transform: unsafe extern "system" fn(*mut c_void, *const Matrix3x2) =
            unsafe { method(target.as_ptr(), 30) };
        let begin_draw: unsafe extern "system" fn(*mut c_void) = unsafe { method(target.as_ptr(), 48) };
        let clear: unsafe extern "system" fn(*mut c_void, *const ColorF) =
            unsafe { method(target.as_ptr(), 47) };
        let draw_svg: unsafe extern "system" fn(*mut c_void, *mut c_void) =
            unsafe { method(context.as_ptr(), 116) };
        let end_draw: unsafe extern "system" fn(*mut c_void, *mut u64, *mut u64) -> i32 =
            unsafe { method(target.as_ptr(), 49) };
        unsafe {
            begin_draw(target.as_ptr());
            clear(target.as_ptr(), &ColorF { r: 0.0, g: 0.0, b: 0.0, a: 0.0 });
            set_transform(
                target.as_ptr(),
                &Matrix3x2 {
                    m11: width as f32 / viewport_width.max(1) as f32,
                    m12: 0.0,
                    m21: 0.0,
                    m22: height as f32 / viewport_height.max(1) as f32,
                    dx: 0.0,
                    dy: 0.0,
                },
            );
            draw_svg(context.as_ptr(), svg.as_ptr());
        }
        if unsafe { end_draw(target.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut()) } < 0 {
            return None;
        }
        copy_bitmap(natural, width, height, bitmap.as_ptr())
    })
}

/// Decodes a raster image (PNG, JPEG, BMP, GIF, WebP, etc.) via WIC or an SVG via Direct2D.
pub fn decode(source: &str, bytes: &[u8], request: Request) -> io::Result<Image> {
    let decoded = if is_svg(source, bytes) {
        decode_svg(bytes, request)
    } else {
        decode_raster(bytes, request)
    };
    decoded.ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, format!("cannot decode {source}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_bmp_and_svg_fixtures() {
        let mut bmp = vec![0u8; 70];
        bmp[0..2].copy_from_slice(b"BM");
        bmp[2..6].copy_from_slice(&70u32.to_le_bytes());
        bmp[10..14].copy_from_slice(&54u32.to_le_bytes());
        bmp[14..18].copy_from_slice(&40u32.to_le_bytes());
        bmp[18..22].copy_from_slice(&2i32.to_le_bytes());
        bmp[22..26].copy_from_slice(&2i32.to_le_bytes());
        bmp[26..28].copy_from_slice(&1u16.to_le_bytes());
        bmp[28..30].copy_from_slice(&24u16.to_le_bytes());
        bmp[54..].copy_from_slice(&[0, 0, 255, 0, 0, 255, 0, 0, 0, 0, 255, 0, 0, 255, 0, 0]);
        let probe = decode("fixture.bmp", &bmp, Request::Probe).expect("BMP probe");
        assert_eq!(probe.natural, [2, 2]);
        assert!(probe.pixels.is_empty());
        let raster = decode("fixture.bmp", &bmp, Request::Full).expect("BMP decode");
        assert_eq!(raster.size, [2, 2]);
        assert!(raster.pixels.iter().all(|&p| p == 0xffff0000));

        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><path fill="red" d="M0 0H4V4H0Z"/></svg>"#;
        let svg_probe = decode("fixture.svg", svg, Request::Probe).expect("SVG probe");
        assert_eq!(svg_probe.natural, [4, 4]);
        assert!(svg_probe.pixels.is_empty());
        let vector = decode("fixture.svg", svg, Request::Full).expect("SVG decode");
        assert_eq!(vector.size, [4, 4]);
        assert!(vector.pixels.iter().all(|&p| p == 0xffff0000));
    }

    #[test]
    fn decodes_and_scales_png_jpeg_and_svg_assets() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let png = std::fs::read(root.join("assets/icon.png")).unwrap();
        let img = decode("icon.png", &png, Request::Full).expect("PNG decode");
        assert!(img.size[0] > 0 && img.size[1] > 0);
        assert_eq!(img.pixels.len(), img.size[0] as usize * img.size[1] as usize);

        let jpg = std::fs::read(root.join("assets/hills.jpg")).unwrap();
        let probe = decode("hills.jpg", &jpg, Request::Probe).expect("JPEG probe");
        assert_eq!(probe.natural, [960, 600]);
        assert!(probe.pixels.is_empty());
        let scaled = decode("hills.jpg", &jpg, Request::Cover([360, 225])).expect("JPEG scaled decode");
        assert_eq!(scaled.natural, [960, 600]);
        assert_eq!(scaled.size, [360, 225]);
        assert_eq!(scaled.pixels.len(), 360 * 225);

        let svg = std::fs::read(root.join("assets/chevron.svg")).unwrap();
        let icon = decode("chevron.svg", &svg, Request::Full).expect("SVG decode");
        assert!(icon.size[0] > 0 && icon.size[1] > 0);

        // Verify cached COM factories clean up cleanly when worker threads exit.
        let handle = std::thread::spawn(move || {
            let img = decode("icon.png", &png, Request::Full).unwrap();
            let vec = decode("chevron.svg", &svg, Request::Full).unwrap();
            (img.size, vec.size)
        });
        let (img_size, vec_size) = handle.join().unwrap();
        assert!(img_size[0] > 0 && vec_size[0] > 0);
    }
}
