#![cfg(any(target_os = "windows", target_os = "linux"))]

mod loader;

use std::cell::Cell;
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use vitreo_core::leaf::{leaf, Leaf, UpdateCtx};
use vitreo_core::style::BoxStyle;
use vitreo_core::{Element, Property, Rect};

const INVERT_MASK: u128 = vitreo_core::own_key(31);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ImageFit {
    Contain,
    Cover,
    Fill,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageSource {
    path: PathBuf,
}

impl ImageSource {
    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

macro_rules! from_image_source {
    ($($ty:ty),* $(,)?) => {
        $(impl From<$ty> for ImageSource {
            fn from(path: $ty) -> Self { Self::file(path) }
        })*
    };
}

from_image_source!(&str, String, &String, PathBuf, &PathBuf, &Path);

impl From<Arc<Path>> for ImageSource {
    fn from(path: Arc<Path>) -> Self {
        Self::file(path.as_ref())
    }
}

impl From<Arc<str>> for ImageSource {
    fn from(path: Arc<str>) -> Self {
        Self::file(path.as_ref())
    }
}

pub struct ImageNode {
    pub path: String,
    pub aspect: Cell<f32>,
    pub ow: Cell<i32>,
    pub oh: Cell<i32>,
    pub image_max_w: i32,
    pub max_w_full: Cell<bool>,
    pub rendered_size: Cell<(i32, i32)>,
    pub fit: Cell<ImageFit>,
    pub invert: Cell<f32>,
    pub mask: Cell<bool>,
}

/// Registers the image decoder used by `vitreo-image` workers on this UI thread.
pub fn set_decoder(decoder: vitreo_core::codec::Decoder) {
    loader::set_decoder(Some(decoder));
}

/// Clears the active image decoder on this UI thread.
pub fn clear_decoder() {
    loader::set_decoder(None);
}

/// Bytes currently held in the CPU-side decoded image cache.
pub fn cache_bytes() -> usize {
    loader::cache_bytes()
}

/// Returns cached dimensions, or queues background probing and returns `None`.
pub fn size(path: &str) -> Option<(i32, i32)> {
    loader::size(path, 0)
}

/// Returns cached dimensions, or queues background probing and returns `None`.
pub fn size_scaled(path: &str, max_width: i32) -> Option<(i32, i32)> {
    loader::size(path, max_width)
}

/// Whether the image could not be read the last time it was asked for.
pub fn failed(path: &str) -> bool {
    loader::failed(path)
}

/// Reads the whole image on this thread: width, height and straight RGBA pixels.
pub fn rgba(path: &str) -> Option<(u32, u32, Vec<u8>)> {
    loader::rgba(path)
}

/// Draws a decoded image into `rect`, queuing background decode on cache miss.
pub fn draw(path: &str, rect: Rect) {
    draw_tinted(path, rect, None, 0.0);
}

/// Draws a decoded image with optional tint and invert amount into `rect`.
pub fn draw_tinted(path: &str, rect: Rect, tint: Option<u32>, invert: f32) {
    let Some((identity, _)) = loader::gpu_identity(path) else {
        loader::gpu_pixels(path, vitreo_core::win::screen_px(rect.w), vitreo_core::win::screen_px(rect.h));
        return;
    };
    let uploaded = vitreo_core::win::draw_cached_image(identity, rect, tint, invert, || {
        let decoded = loader::gpu_pixels(path, vitreo_core::win::screen_px(rect.w), vitreo_core::win::screen_px(rect.h))?;
        Some(([decoded.width, decoded.height], decoded.pixels))
    });
    if uploaded {
        loader::release_gpu_pixels(path, identity);
    }
}

fn image_from_source(source: ImageSource, max_w: i32) -> Element {
    let path = source.path.to_string_lossy().into_owned();
    let dimensions = loader::cached_size(&path, max_w);
    let (iw, ih) = dimensions.unwrap_or((0, 0));
    let aspect = if ih > 0 { iw as f32 / ih as f32 } else { 1.0 };
    leaf(ImageNode {
        path,
        image_max_w: max_w,
        max_w_full: Cell::new(false),
        aspect: Cell::new(aspect),
        ow: Cell::new(iw),
        oh: Cell::new(ih),
        rendered_size: Cell::new((0, 0)),
        fit: Cell::new(ImageFit::Fill),
        invert: Cell::new(0.0),
        mask: Cell::new(false),
    })
}

pub fn img(source: impl Into<ImageSource>) -> Element {
    image_from_source(source.into(), 0)
}

pub fn image(path: &str, max_w: i32) -> Element {
    image_from_source(path.into(), max_w)
}

pub trait ImageExt {
    fn max_w_full(self) -> Element;
    fn mask_image(self) -> Element;
    fn invert(self, value: impl Into<Property<f32>>) -> Element;
    fn object_fit(self, value: ImageFit) -> Element;
}

impl ImageExt for Element {
    fn max_w_full(self) -> Element {
        self.with_leaf::<ImageNode, _>(|_, node| node.max_w_full.set(true))
            .expect("max_w_full() requires an image");
        self
    }

    fn mask_image(self) -> Element {
        self.with_leaf::<ImageNode, _>(|_, node| node.mask.set(true))
            .expect("mask_image() requires an image");
        self
    }

    fn invert(self, value: impl Into<Property<f32>>) -> Element {
        self.bind_property(value, INVERT_MASK, false, |el, value| {
            el.with_leaf::<ImageNode, _>(|_, node| node.invert.set(value.clamp(0.0, 1.0)))
                .expect("invert() requires an image");
        })
    }

    fn object_fit(self, value: ImageFit) -> Element {
        self.with_leaf::<ImageNode, _>(|_, node| node.fit.set(value))
            .expect("object_fit() requires an image");
        self
    }
}

impl ImageNode {
    fn image_size(&self, box_: &BoxStyle) -> (i32, i32) {
        if self.ow.get() == 0 && (box_.w.get().is_none() || box_.h.get().is_none()) {
            loader::request_size(&self.path, self.image_max_w);
        }
        let (px, py) = (box_.pad_h(), box_.pad_v());
        let (w, h) = match (box_.w.get(), box_.h.get()) {
            (Some(w), Some(h)) => ((w - px).max(0), (h - py).max(0)),
            (Some(w), None) => {
                let w = (w - px).max(0);
                (w, (w as f32 / self.aspect.get().max(0.01)) as i32)
            }
            (None, Some(h)) => {
                let h = (h - py).max(0);
                ((h as f32 * self.aspect.get()) as i32, h)
            }
            _ => {
                let w = if self.image_max_w > 0 {
                    self.ow.get().min(self.image_max_w)
                } else {
                    self.ow.get()
                };
                (
                    w,
                    if self.ow.get() > 0 {
                        self.oh.get() * w / self.ow.get()
                    } else {
                        self.oh.get()
                    },
                )
            }
        };
        (w + px, h + py)
    }

    fn draw_rect(&self, box_: &BoxStyle) -> Rect {
        let r = box_.content_rect();
        match self.fit.get() {
            ImageFit::Fill => r,
            ImageFit::Contain | ImageFit::Cover if self.ow.get() > 0 && self.oh.get() > 0 => {
                let sx = r.w as f32 / self.ow.get() as f32;
                let sy = r.h as f32 / self.oh.get() as f32;
                let scale = if self.fit.get() == ImageFit::Cover {
                    sx.max(sy)
                } else {
                    sx.min(sy)
                };
                let w = (self.ow.get() as f32 * scale).round() as i32;
                let h = (self.oh.get() as f32 * scale).round() as i32;
                Rect {
                    x: r.x + (r.w - w) / 2,
                    y: r.y + (r.h - h) / 2,
                    w,
                    h,
                }
            }
            _ => r,
        }
    }

    /// What `rendered_size` is once all the loader has by now is on screen. `known`: whether it
    /// has the picture's own size.
    fn standing(&self, box_: &BoxStyle, known: bool) -> (i32, i32) {
        let r = box_.content_rect();
        match self.ready(box_) {
            true => (r.w, r.h),
            false if known => (-1, -1),
            false => (0, 0),
        }
    }

    fn ready(&self, box_: &BoxStyle) -> bool {
        let r = self.draw_rect(box_);
        r.w > 0
            && r.h > 0
            && loader::gpu_identity(&self.path).is_some_and(|(identity, decoded)| {
                decoded || vitreo_core::win::has_cached_image(identity, [r.w as u32, r.h as u32])
            })
    }
}

impl Leaf for ImageNode {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn natural_width(&self, box_: &BoxStyle) -> i32 {
        self.image_size(box_).0
    }

    fn layout_height(&self, box_: &BoxStyle, width: i32, offered_h: Option<i32>) -> i32 {
        let natural = if box_.h.get().is_some() {
            self.image_size(box_).1
        } else {
            ((width - box_.pad_h()).max(0) as f32 / self.aspect.get().max(0.01)) as i32 + box_.pad_v()
        };
        box_.h.get().or(offered_h).unwrap_or(natural).max(0)
    }

    fn caps_to_parent(&self) -> bool {
        self.max_w_full.get()
    }

    fn fingerprint(&self, mut hash: &mut dyn std::hash::Hasher) -> bool {
        (
            &self.path,
            self.image_max_w,
            self.ow.get(),
            self.oh.get(),
            self.rendered_size.get(),
            self.fit.get() as u8,
            self.invert.get().to_bits(),
            self.mask.get(),
        )
            .hash(&mut hash);
        true
    }

    fn paint(&self, box_: &BoxStyle, fg: u32) {
        let r = box_.content_rect();
        let draw_r = self.draw_rect(box_);
        vitreo_core::win::with_raster_clip(r, || {
            draw_tinted(&self.path, draw_r, self.mask.get().then_some(fg), self.invert.get());
        });
        if self.ready(box_) {
            self.rendered_size.set((r.w, r.h));
        }
    }

    fn polls(&self) -> bool {
        true
    }

    fn poll_due(&self, box_: &BoxStyle) -> bool {
        let size = loader::cached_size(&self.path, self.image_max_w);
        size.is_some_and(|size| size != (self.ow.get(), self.oh.get()))
            || self.rendered_size.get() != self.standing(box_, size.is_some())
    }

    fn update(&self, box_: &BoxStyle, _el: &Element, ctx: &mut UpdateCtx<'_>) -> bool {
        loader::poll();
        let mut dirty = false;
        let source_size = loader::cached_size(&self.path, self.image_max_w);
        if let Some((width, height)) = source_size {
            if self.ow.get() != width || self.oh.get() != height {
                let old = box_.rect.get();
                self.ow.set(width);
                self.oh.set(height);
                self.aspect.set(if height > 0 {
                    width as f32 / height as f32
                } else {
                    1.0
                });
                ctx.damage(old.inflate(1));
                ctx.relayout();
                dirty = true;
            }
        }
        let r = box_.content_rect();
        let standing = self.standing(box_, source_size.is_some());
        if self.rendered_size.replace(standing) != standing {
            ctx.damage(r.inflate(1));
            dirty |= standing == (r.w, r.h);
        }
        dirty
    }
}
