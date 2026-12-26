/// What a caller wants from a [`Decoder`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Read natural dimensions only; `pixels` may be empty.
    Probe,
    /// Decode at natural dimensions (clamped to decoder limits).
    Full,
    /// Decode covering at least `[width, height]`; `Image::natural` still holds the original size.
    Cover([u32; 2]),
}

/// Decoded pixels in premultiplied 0xAARRGGBB order, one row after the next.
pub struct Image {
    /// Natural (unscaled) dimensions of the source image.
    pub natural: [u32; 2],
    /// Dimensions of `pixels` (`[0, 0]` when responding to `Request::Probe` with empty pixels).
    pub size: [u32; 2],
    pub pixels: Vec<u32>,
}

/// Maximum single dimension accepted by image decoders and loaders.
pub const MAX_DIM: u32 = 16_384;
/// Maximum total pixel count accepted by image decoders and loaders (64 MiB at 4 B/px).
pub const MAX_PIXELS: usize = 16 * 1024 * 1024;

/// Returns `width * height` when non-zero and within decoder limits.
pub fn checked_pixels(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 || width > MAX_DIM || height > MAX_DIM {
        return None;
    }
    let pixels = (width as usize).checked_mul(height as usize)?;
    (pixels <= MAX_PIXELS).then_some(pixels)
}

/// `pixels` (premultiplied) of `src` made as small as `size`, each the mean of what it covers.
pub fn downscale(pixels: &[u32], src: [u32; 2], size: [u32; 2]) -> Vec<u32> {
    crate::render::record::downscale(pixels, src, size)
}

/// Target decode size for `natural` under `request`, clamped to [`MAX_DIM`] and [`MAX_PIXELS`].
pub fn target_size(natural: [u32; 2], request: Request) -> (u32, u32) {
    let [nw, nh] = [natural[0].max(1), natural[1].max(1)];
    let scale = match request {
        Request::Cover([cw, ch]) => (cw.max(1) as f64 / nw as f64)
            .max(ch.max(1) as f64 / nh as f64)
            .min(1.0),
        Request::Full | Request::Probe => 1.0,
    };
    let w = (nw as f64 * scale).round().max(1.0) as u32;
    let h = (nh as f64 * scale).round().max(1.0) as u32;
    if checked_pixels(w, h).is_some() {
        return (w, h);
    }
    let clamp = (MAX_PIXELS as f64 / (w as f64 * h as f64))
        .sqrt()
        .min(MAX_DIM as f64 / w.max(h) as f64)
        .min(1.0);
    (
        (w as f64 * clamp).floor().max(1.0) as u32,
        (h as f64 * clamp).floor().max(1.0) as u32,
    )
}

impl Image {
    pub fn probe(natural: [u32; 2]) -> Self {
        Self { natural, size: [0, 0], pixels: Vec::new() }
    }
}

/// Decodes an encoded image. Invoked on image worker threads, which may run concurrently.
pub type Decoder = fn(source: &str, bytes: &[u8], request: Request) -> std::io::Result<Image>;
