use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use vitreo_core::codec::{checked_pixels, target_size, Image, Request, MAX_DIM};

const LARGE_IMAGE_PIXELS: u64 = 1 << 20;

#[derive(Clone)]
pub(crate) struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Arc<Vec<u32>>,
}

struct LoadedImage {
    identity: u64,
    width: u32,
    height: u32,
    base: Option<DecodedImage>,
}

type Key = (String, usize);

fn decoder_id() -> usize {
    DECODER.get().map_or(0, |decode| decode as usize)
}

fn cache_key(path: &str) -> Key {
    (path.to_string(), decoder_id())
}

pub(crate) fn set_decoder(decoder: Option<vitreo_core::codec::Decoder>) {
    DECODER.set(decoder);
}

struct CachedImage {
    image: Rc<RefCell<LoadedImage>>,
    bytes: usize,
    used: u64,
}

#[derive(Default)]
struct MemoryCache {
    // Partitioned by decoder id so per-frame lookups borrow `&str` with zero String allocation.
    images: HashMap<usize, HashMap<String, CachedImage>>,
    bytes: usize,
    clock: u64,
}

impl MemoryCache {
    fn get(&mut self, path: &str, decoder: usize) -> Option<Rc<RefCell<LoadedImage>>> {
        self.clock = self.clock.wrapping_add(1);
        let entry = self.images.get_mut(&decoder)?.get_mut(path)?;
        entry.used = self.clock;
        Some(entry.image.clone())
    }

    fn insert(&mut self, key: Key, image: Rc<RefCell<LoadedImage>>) {
        self.clock = self.clock.wrapping_add(1);
        let bytes = image_bytes(&image.borrow());
        let bucket = self.images.entry(key.1).or_default();
        if let Some(old) = bucket.remove(&key.0) {
            self.bytes = self.bytes.saturating_sub(old.bytes);
        }
        self.bytes = self.bytes.saturating_add(bytes);
        bucket.insert(
            key.0,
            CachedImage {
                image,
                bytes,
                used: self.clock,
            },
        );
        self.trim();
    }

    fn refresh_bytes(&mut self, path: &str, decoder: usize) {
        if let Some(entry) = self.images.get_mut(&decoder).and_then(|b| b.get_mut(path)) {
            let bytes = image_bytes(&entry.image.borrow());
            self.bytes = self.bytes.saturating_sub(entry.bytes).saturating_add(bytes);
            entry.bytes = bytes;
        }
        self.trim();
    }

    fn trim(&mut self) {
        self.trim_to(128 * 1024 * 1024);
    }

    fn trim_to(&mut self, limit: usize) {
        while self.bytes > limit {
            let Some((decoder, path)) = self
                .images
                .iter()
                .flat_map(|(&decoder, bucket)| bucket.iter().map(move |(path, entry)| (decoder, path, entry.used)))
                .min_by_key(|&(_, _, used)| used)
                .map(|(decoder, path, _)| (decoder, path.clone()))
            else {
                break;
            };
            if let Some(bucket) = self.images.get_mut(&decoder) {
                if let Some(entry) = bucket.remove(&path) {
                    self.bytes = self.bytes.saturating_sub(entry.bytes);
                }
                if bucket.is_empty() {
                    self.images.remove(&decoder);
                }
            }
        }
    }
}

enum LoadedData {
    Metadata { width: u32, height: u32 },
    Image { width: u32, height: u32, size: [u32; 2], pixels: Vec<u32> },
}

struct Job {
    key: Key,
    cover: (u32, u32),
    // The size it is drawn at, which the worker makes it as small as; `(0, 0)` keeps it whole.
    drawn: (u32, u32),
    decoder: vitreo_core::codec::Decoder,
}

struct Completion {
    key: Key,
    data: Option<LoadedData>,
}

struct WorkerPool {
    jobs: Sender<Job>,
    completions: Mutex<Receiver<Completion>>,
}

static WORKERS: OnceLock<WorkerPool> = OnceLock::new();
static HAS_COMPLETIONS: AtomicBool = AtomicBool::new(false);
static IMAGE_ID: AtomicU64 = AtomicU64::new(0);

fn next_image_id() -> u64 {
    IMAGE_ID.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
}

thread_local! {
    static DECODER: Cell<Option<vitreo_core::codec::Decoder>> = const { Cell::new(None) };
    static IMAGES: RefCell<MemoryCache> = RefCell::new(MemoryCache::default());
    static IN_FLIGHT: RefCell<HashSet<Key>> = RefCell::new(HashSet::new());
    static FAILED: RefCell<HashMap<Key, Instant>> = RefCell::new(HashMap::new());
}

pub(crate) fn cache_bytes() -> usize {
    IMAGES.with(|images| images.borrow().bytes)
}

fn image_bytes(image: &LoadedImage) -> usize {
    image
        .base
        .as_ref()
        .map_or(0, |base| base.pixels.len().saturating_mul(4))
}

fn worker_pool() -> &'static WorkerPool {
    WORKERS.get_or_init(|| {
        let (job_tx, job_rx) = mpsc::channel::<Job>();
        let job_rx = Arc::new(Mutex::new(job_rx));
        let (done_tx, done_rx) = mpsc::channel::<Completion>();
        for _ in 0..2 {
            let job_rx = job_rx.clone();
            let done_tx = done_tx.clone();
            thread::spawn(move || worker_loop(job_rx, done_tx));
        }
        WorkerPool {
            jobs: job_tx,
            completions: Mutex::new(done_rx),
        }
    })
}

fn worker_loop(jobs: Arc<Mutex<Receiver<Job>>>, completions: mpsc::Sender<Completion>) {
    loop {
        let job = { jobs.lock().unwrap().recv() };
        let Ok(job) = job else { break };
        let data = load_worker(&job.key.0, job.cover, job.decoder).map(|data| reduce(data, job.drawn));
        if completions
            .send(Completion {
                key: job.key,
                data,
            })
            .is_err()
        {
            break;
        }
        HAS_COMPLETIONS.store(true, Ordering::Release);
        vitreo_core::win::wake();
    }
}

// `data` as small as it is drawn: the reduction vitreo makes otherwise when it uploads it.
fn reduce(data: LoadedData, drawn: (u32, u32)) -> LoadedData {
    match data {
        LoadedData::Image { width, height, size, pixels } if drawn != (0, 0) => {
            let small = [size[0].min(drawn.0), size[1].min(drawn.1)];
            if small == size { return LoadedData::Image { width, height, size, pixels }; }
            let pixels = vitreo_core::codec::downscale(&pixels, size, small);
            LoadedData::Image { width, height, size: small, pixels }
        }
        data => data,
    }
}

fn request(path: &str, cover: (u32, u32), drawn: (u32, u32)) {
    let Some(decoder) = DECODER.get() else { return };
    let key = cache_key(path);
    if IN_FLIGHT.with(|pending| !pending.borrow_mut().insert(key.clone())) {
        return;
    }
    FAILED.with(|failed| {
        failed
            .borrow_mut()
            .retain(|_, at| at.elapsed() < Duration::from_secs(60))
    });
    let should_retry = FAILED.with(|failed| {
        failed
            .borrow()
            .get(&key)
            .map(|at| at.elapsed() >= Duration::from_secs(15))
            .unwrap_or(true)
    });
    if !should_retry {
        IN_FLIGHT.with(|pending| {
            pending.borrow_mut().remove(&key);
        });
        return;
    }
    FAILED.with(|failed| {
        failed.borrow_mut().remove(&key);
    });
    if worker_pool()
        .jobs
        .send(Job {
            key: key.clone(),
            cover,
            drawn,
            decoder,
        })
        .is_err()
    {
        IN_FLIGHT.with(|pending| {
            pending.borrow_mut().remove(&key);
        });
        FAILED.with(|failed| {
            failed.borrow_mut().insert(key, Instant::now());
        });
    }
}

pub(crate) fn poll() -> bool {
    if !HAS_COMPLETIONS.load(Ordering::Acquire) {
        return false;
    }
    let Some(pool) = WORKERS.get() else { return false };
    HAS_COMPLETIONS.swap(false, Ordering::AcqRel);
    let mut completed = false;
    let receiver = pool.completions.lock().unwrap();
    while let Ok(completion) = receiver.try_recv() {
        IN_FLIGHT.with(|pending| {
            pending.borrow_mut().remove(&completion.key);
        });
        if let Some(data) = completion.data {
            match data {
                LoadedData::Image {
                    width,
                    height,
                    size,
                    pixels,
                } => {
                    let existing = IMAGES.with(|images| images.borrow_mut().get(&completion.key.0, completion.key.1));
                    let identity = existing
                        .as_ref()
                        .map_or_else(next_image_id, |entry| entry.borrow().identity);
                    let image = LoadedImage {
                        identity,
                        width,
                        height,
                        base: Some(DecodedImage {
                            width: size[0],
                            height: size[1],
                            pixels: Arc::new(pixels),
                        }),
                    };
                    IMAGES.with(|images| {
                        images
                            .borrow_mut()
                            .insert(completion.key.clone(), Rc::new(RefCell::new(image)));
                    });
                }
                LoadedData::Metadata { width, height } => {
                    let existing = IMAGES.with(|images| images.borrow_mut().get(&completion.key.0, completion.key.1));
                    if existing.is_none() {
                        let image = LoadedImage {
                            identity: next_image_id(),
                            width,
                            height,
                            base: None,
                        };
                        IMAGES.with(|images| {
                            images
                                .borrow_mut()
                                .insert(completion.key.clone(), Rc::new(RefCell::new(image)));
                        });
                    }
                }
            }
            FAILED.with(|failed| {
                failed.borrow_mut().remove(&completion.key);
            });
            completed = true;
        } else {
            FAILED.with(|failed| {
                failed.borrow_mut().insert(completion.key, Instant::now());
            });
        }
    }
    completed
}

pub(crate) fn cached_size(path: &str, _max_width: i32) -> Option<(i32, i32)> {
    poll();
    let image = IMAGES.with(|images| images.borrow_mut().get(path, decoder_id()))?;
    let image = image.borrow();
    Some((image.width as i32, image.height as i32))
}

pub(crate) fn gpu_pixels(path: &str, width: i32, height: i32) -> Option<DecodedImage> {
    poll();
    let Some(entry) = IMAGES.with(|images| images.borrow_mut().get(path, decoder_id())) else {
        request(path, (0, 0), (0, 0));
        return None;
    };
    let drawn = (width.max(1) as u32, height.max(1) as u32);
    let large = {
        let image = entry.borrow();
        image.width as u64 * image.height as u64 > LARGE_IMAGE_PIXELS
    };
    let cover = if large {
        (width.max(1) as u32, height.max(1) as u32)
    } else {
        (MAX_DIM, MAX_DIM)
    };
    {
        let image = entry.borrow();
        if let Some(base) = &image.base {
            if covers(base.width, base.height, (image.width, image.height), drawn) {
                return Some(base.clone());
            }
        }
    }
    request(path, cover, drawn);
    None
}

fn covers(width: u32, height: u32, natural: (u32, u32), cover: (u32, u32)) -> bool {
    width + 1 >= cover.0.min(natural.0) && height + 1 >= cover.1.min(natural.1)
}

pub(crate) fn gpu_identity(path: &str) -> Option<(u64, bool)> {
    poll();
    let image = IMAGES.with(|images| images.borrow_mut().get(path, decoder_id()))?;
    let image = image.borrow();
    Some((image.identity, image.base.is_some()))
}

pub(crate) fn release_gpu_pixels(path: &str, identity: u64) {
    let decoder = decoder_id();
    IMAGES.with(|images| {
        let mut images = images.borrow_mut();
        if let Some(entry) = images.images.get(&decoder).and_then(|b| b.get(path)) {
            let mut image = entry.image.borrow_mut();
            if image.identity != identity || image.base.take().is_none() {
                return;
            }
        }
        images.refresh_bytes(path, decoder);
    });
}

/// The last try to read this image did not work.
pub(crate) fn failed(path: &str) -> bool {
    poll();
    let key = cache_key(path);
    FAILED.with(|failed| failed.borrow().contains_key(&key))
}

/// Reads the whole image now, as straight RGBA.
pub(crate) fn rgba(path: &str) -> Option<(u32, u32, Vec<u8>)> {
    let image = decode_image(path, Request::Full, DECODER.get()?)?;
    let straight = |c: u32, a: u32| if a == 0 { 0 } else { ((c * 255 + a / 2) / a).min(255) as u8 };
    let pixels = image.pixels.iter().flat_map(|px| {
        let a = px >> 24;
        [straight(px >> 16 & 255, a), straight(px >> 8 & 255, a), straight(px & 255, a), a as u8]
    });
    Some((image.size[0], image.size[1], pixels.collect()))
}

pub(crate) fn request_size(path: &str, max_width: i32) -> Option<(i32, i32)> {
    if let Some(size) = cached_size(path, max_width) {
        return Some(size);
    }
    request(path, (0, 0), (0, 0));
    None
}

pub(crate) fn size(path: &str, max_width: i32) -> Option<(i32, i32)> {
    request_size(path, max_width)
}

fn decode_image(path: &str, request: Request, decode: vitreo_core::codec::Decoder) -> Option<Image> {
    let decoded = match vitreo_core::embedded(path) {
        Some(bytes) => decode(path, bytes, request).ok()?,
        None => {
            let bytes = std::fs::read(path).ok()?;
            decode(path, &bytes, request).ok()?
        }
    };
    if decoded.natural[0] == 0 || decoded.natural[1] == 0 {
        return None;
    }
    if decoded.pixels.is_empty() {
        return (request == Request::Probe).then_some(decoded);
    }
    let [width, height] = decoded.size;
    if checked_pixels(width, height)? != decoded.pixels.len() {
        return None;
    }
    Some(decoded)
}

fn load_worker(path: &str, cover: (u32, u32), decode: vitreo_core::codec::Decoder) -> Option<LoadedData> {
    let cache = (cover != (0, 0))
        .then(|| decoded_cache_path(path, cover))
        .flatten();
    if let Some(cached) = cache.as_deref().and_then(read_decoded) {
        return Some(cached);
    }
    let req = if cover == (0, 0) {
        Request::Probe
    } else if cover.0 >= MAX_DIM && cover.1 >= MAX_DIM {
        Request::Full
    } else {
        Request::Cover([cover.0, cover.1])
    };
    let decoded = decode_image(path, req, decode)?;
    let [width, height] = decoded.natural;
    let large = width as u64 * height as u64 > LARGE_IMAGE_PIXELS;
    if cover == (0, 0) {
        if decoded.pixels.is_empty() || large {
            return Some(LoadedData::Metadata { width, height });
        }
        return Some(LoadedData::Image {
            width,
            height,
            size: decoded.size,
            pixels: decoded.pixels,
        });
    }
    let (tw, th) = target_size([width, height], Request::Cover([cover.0, cover.1]));
    let (size, pixels) = if (decoded.size[0], decoded.size[1]) == (tw, th) {
        (decoded.size, decoded.pixels)
    } else if decoded.size[0] > tw && decoded.size[1] > th {
        ([tw, th], resize_pixels(&decoded.pixels, decoded.size, [tw, th])?)
    } else {
        (decoded.size, decoded.pixels)
    };
    if let Some(cache) = cache.filter(|_| large) {
        write_decoded(&cache, width, height, size, &pixels);
    }
    Some(LoadedData::Image {
        width,
        height,
        size,
        pixels,
    })
}

fn decoded_cache_path(path: &str, cover: (u32, u32)) -> Option<std::path::PathBuf> {
    use std::hash::{Hash, Hasher};
    if vitreo_core::embedded(path).is_some() {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos();
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    (path, meta.len(), modified, cover).hash(&mut hash);
    Some(
        std::env::temp_dir()
            .join("vitreo-decoded")
            .join(format!("{:016x}.bgra", hash.finish())),
    )
}

fn read_decoded(path: &Path) -> Option<LoadedData> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; 16];
    file.read_exact(&mut header).ok()?;
    let field = |i: usize| u32::from_le_bytes(header[i * 4..i * 4 + 4].try_into().unwrap());
    let (natural_w, natural_h, w, h) = (field(0), field(1), field(2), field(3));
    let count = checked_pixels(w, h)?;
    if file.metadata().ok()?.len() != 16 + count as u64 * 4 {
        return None;
    }
    let mut pixels = vec![0u32; count];
    let bytes =
        unsafe { std::slice::from_raw_parts_mut(pixels.as_mut_ptr().cast::<u8>(), count * 4) };
    file.read_exact(bytes).ok()?;
    let _ = filetime_touch(path);
    Some(LoadedData::Image {
        width: natural_w,
        height: natural_h,
        size: [w, h],
        pixels,
    })
}

fn write_decoded(path: &Path, natural_w: u32, natural_h: u32, size: [u32; 2], pixels: &[u32]) {
    use std::io::Write;
    let Some(dir) = path.parent() else { return };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    if let Ok(entries) = std::fs::read_dir(dir) {
        let mut files: Vec<_> = entries
            .flatten()
            .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
            .collect();
        if files.len() >= 16 {
            files.sort();
            for (_, old) in &files[..files.len() - 15] {
                let _ = std::fs::remove_file(old);
            }
        }
    }
    let temp = path.with_extension(format!("tmp{}", std::process::id()));
    let written = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&temp)?;
        for v in [natural_w, natural_h, size[0], size[1]] {
            file.write_all(&v.to_le_bytes())?;
        }
        let bytes = unsafe {
            std::slice::from_raw_parts(pixels.as_ptr().cast::<u8>(), pixels.len() * 4)
        };
        file.write_all(bytes)
    })();
    if written.is_err() || std::fs::rename(&temp, path).is_err() {
        let _ = std::fs::remove_file(&temp);
    }
}

fn filetime_touch(path: &Path) -> std::io::Result<()> {
    std::fs::File::options()
        .append(true)
        .open(path)?
        .set_modified(SystemTime::now())
}

fn resize_pixels(source: &[u32], src: [u32; 2], dst: [u32; 2]) -> Option<Vec<u32>> {
    let [sw, sh] = [src[0] as usize, src[1] as usize];
    let [dw, dh] = [dst[0] as usize, dst[1] as usize];
    let count = checked_pixels(dst[0], dst[1])?;
    if sw == 0 || sh == 0 || sw.checked_mul(sh) != Some(source.len()) {
        return None;
    }
    let mut pixels = vec![0u32; count];
    let channels = [0, 8, 16, 24];
    for y in 0..dh {
        let sy = (((y as f32 + 0.5) * sh as f32 / dh as f32) - 0.5).clamp(0.0, sh as f32 - 1.0);
        let iy = sy.floor() as usize;
        let ny = (iy + 1).min(sh - 1);
        let fy = sy - iy as f32;
        for x in 0..dw {
            let sx =
                (((x as f32 + 0.5) * sw as f32 / dw as f32) - 0.5).clamp(0.0, sw as f32 - 1.0);
            let ix = sx.floor() as usize;
            let nx = (ix + 1).min(sw - 1);
            let fx = sx - ix as f32;
            let a = source[iy * sw + ix];
            let b = source[iy * sw + nx];
            let c = source[ny * sw + ix];
            let d = source[ny * sw + nx];
            let mut pixel = 0u32;
            for shift in channels {
                let top =
                    ((a >> shift) & 0xFF) as f32 * (1.0 - fx) + ((b >> shift) & 0xFF) as f32 * fx;
                let bottom =
                    ((c >> shift) & 0xFF) as f32 * (1.0 - fx) + ((d >> shift) & 0xFF) as f32 * fx;
                let value = (top * (1.0 - fy) + bottom * fy + 0.5) as u32;
                pixel |= value << shift;
            }
            pixels[y * dw + x] = pixel;
        }
    }
    Some(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_decoder(
        _source: &str,
        bytes: &[u8],
        request: vitreo_core::codec::Request,
    ) -> std::io::Result<vitreo_core::codec::Image> {
        if bytes.len() < 8 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "short",
            ));
        }
        let w = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        let h = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        if request == Request::Probe {
            return Ok(Image::probe([w, h]));
        }
        let color = if bytes.len() >= 12 {
            u32::from_le_bytes(bytes[8..12].try_into().unwrap())
        } else {
            0xffff0000
        };
        Ok(vitreo_core::codec::Image {
            natural: [w, h],
            size: [w, h],
            pixels: vec![color; (w as usize) * (h as usize)],
        })
    }

    fn settle(max: Duration) {
        let deadline = Instant::now() + max;
        loop {
            poll();
            if IN_FLIGHT.with(|p| p.borrow().is_empty()) {
                return;
            }
            if Instant::now() >= deadline {
                panic!("image settle timed out");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn image_accounting_tracks_released_sources_and_eviction() {
        let key = ("test-image".into(), 0);
        let pixels = Arc::new(vec![0xff204060; 64]);
        let weak = Arc::downgrade(&pixels);
        let image = Rc::new(RefCell::new(LoadedImage {
            identity: next_image_id(),
            width: 8,
            height: 8,
            base: Some(DecodedImage {
                width: 8,
                height: 8,
                pixels,
            }),
        }));
        let mut cache = MemoryCache::default();
        cache.insert(key.clone(), image.clone());
        assert_eq!(cache.bytes, 256);
        image.borrow_mut().base.take();
        cache.refresh_bytes(&key.0, key.1);
        assert_eq!(cache.bytes, 0);
        assert!(weak.upgrade().is_none());
        cache.insert(
            key.clone(),
            Rc::new(RefCell::new(LoadedImage {
                identity: next_image_id(),
                width: 4,
                height: 4,
                base: Some(DecodedImage {
                    width: 4,
                    height: 4,
                    pixels: Arc::new(vec![0xff204060; 16]),
                }),
            })),
        );
        assert_eq!(cache.bytes, 64);
        cache.trim_to(32);
        assert_eq!(cache.bytes, 0);
        assert!(cache.images.is_empty());
    }

    #[test]
    fn async_decoder_loads_and_resizes_through_plugin() {
        let path =
            std::env::temp_dir().join(format!("vitreo-image-plugin-{}.raw", std::process::id()));
        let mut data = Vec::new();
        data.extend_from_slice(&4u32.to_le_bytes());
        data.extend_from_slice(&2u32.to_le_bytes());
        data.extend_from_slice(&0xff112233u32.to_le_bytes());
        std::fs::write(&path, data).unwrap();
        let path_str = path.to_str().unwrap();

        set_decoder(Some(test_decoder));
        assert_eq!(size(path_str, 0), None);
        settle(Duration::from_secs(5));
        assert_eq!(size(path_str, 0), Some((4, 2)));
        assert!(gpu_pixels(path_str, 4, 2).is_none());
        settle(Duration::from_secs(5));
        let bmp = gpu_pixels(path_str, 4, 2).expect("image decoded after probe");
        assert_eq!((bmp.width, bmp.height), (4, 2));
        assert!(bmp.pixels.iter().all(|&p| p == 0xff112233));
        set_decoder(None);
        std::fs::remove_file(path).unwrap();
    }
}
