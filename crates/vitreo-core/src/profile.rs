use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;
use std::sync::Mutex;

pub struct ScrollFrame {
    pub start: Instant,
    pub work_ns: u64,
    pub offset: i32,
    pub stages: [u64; 16],
    pub scroll: [u64; 10],
}

pub const SCROLL_NAMES: [&str; 10] = ["copy_steps", "full_steps", "surface_rejects", "backdrop_rejects", "large_step_rejects", "moved_pixels", "blit_pixels", "framebuffer_copy_ns", "paint_region_pixels", "scroll_routing_ns"];
static SCROLL_TOTALS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];
pub fn scroll_snapshot() -> [u64; 10] { std::array::from_fn(|i| SCROLL_TOTALS[i].load(Ordering::Relaxed)) }
pub(crate) fn scroll_count(index: usize, count: u64) { SCROLL_TOTALS[index].fetch_add(count, Ordering::Relaxed); }

static SCROLL_FRAMES: Mutex<Vec<ScrollFrame>> = Mutex::new(Vec::new());

pub fn take_scroll_frames() -> Vec<ScrollFrame> {
    std::mem::take(&mut *SCROLL_FRAMES.lock().unwrap())
}

pub(crate) fn scroll_frame(start: Instant, offset: i32, old: [u64; 16], old_scroll: [u64; 10]) {
    let work_ns = start.elapsed().as_nanos() as u64;
    let next = snapshot();
    let scroll = scroll_snapshot();
    let mut frames = SCROLL_FRAMES.lock().unwrap();
    if frames.len() < 8192 {
        frames.push(ScrollFrame { start, work_ns, offset, stages: std::array::from_fn(|i| next[i] - old[i]),
            scroll: std::array::from_fn(|i| scroll[i] - old_scroll[i]) });
    }
}

pub const NAMES: [&str; 16] = ["frame", "update", "layout", "prepare", "paint", "blit", "text", "image", "gradient", "alpha", "shadow", "blur", "border", "layer", "cache_hit_pixels", "cache_miss_pixels"];
static FRAMES: AtomicU64 = AtomicU64::new(0);
pub(crate) fn frame_started() -> Option<FrameProbe> {
    FRAMES.fetch_add(1, Ordering::Relaxed);
    RECORD_FRAMES.load(Ordering::Relaxed).then(|| FrameProbe { start: Instant::now(), old: snapshot() })
}
pub fn frame_count() -> u64 { FRAMES.load(Ordering::Relaxed) }

static TOTALS: [AtomicU64; 14] = [const { AtomicU64::new(0) }; 14];
static PIXELS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static LAYERS: AtomicBool = AtomicBool::new(true);

pub fn layers_enabled() -> bool { LAYERS.load(Ordering::Relaxed) }
pub fn set_layers_enabled(enabled: bool) { LAYERS.store(enabled, Ordering::Relaxed); }
pub fn cache_pixels(hit: u64, missed: u64) {
    PIXELS[0].fetch_add(hit, Ordering::Relaxed);
    PIXELS[1].fetch_add(missed, Ordering::Relaxed);
}

pub struct Span {
    stage: usize,
    start: Instant,
}

impl Span {
    pub fn new(stage: usize) -> Self { Self { stage, start: Instant::now() } }
}

impl Drop for Span {
    fn drop(&mut self) {
        TOTALS[self.stage].fetch_add(self.start.elapsed().as_nanos() as u64, Ordering::Relaxed);
    }
}

pub fn snapshot() -> [u64; 16] {
    std::array::from_fn(|i| if i < 14 { TOTALS[i].load(Ordering::Relaxed) } else { PIXELS[i - 14].load(Ordering::Relaxed) })
}

static RECORD_FRAMES: AtomicBool = AtomicBool::new(false);
static FRAME_SAMPLES: Mutex<Vec<FrameSample>> = Mutex::new(Vec::new());

pub struct FrameSample {
    pub work_ns: u64,
    pub stages: [u64; 16],
}

pub fn record_frames(enabled: bool) { RECORD_FRAMES.store(enabled, Ordering::Relaxed); }
pub fn take_frames() -> Vec<FrameSample> { std::mem::take(&mut *FRAME_SAMPLES.lock().unwrap()) }

pub(crate) struct FrameProbe {
    start: Instant,
    old: [u64; 16],
}

impl Drop for FrameProbe {
    fn drop(&mut self) {
        let work_ns = self.start.elapsed().as_nanos() as u64;
        let next = snapshot();
        let mut samples = FRAME_SAMPLES.lock().unwrap();
        if samples.len() < 8192 {
            let mut stages = std::array::from_fn(|i| next[i]-self.old[i]);
            stages[0] = work_ns;
            samples.push(FrameSample { work_ns, stages });
        }
    }
}

pub struct CacheMemory {
    pub paint_bytes: usize,
    pub image_bytes: usize,
}

pub fn cache_memory() -> CacheMemory {
    CacheMemory { paint_bytes: 0, image_bytes: 0 }
}
