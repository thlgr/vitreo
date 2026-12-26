use vitreo_core::com::{method as vtable, release as release_raw, ComPtr, Guid};
use vitreo_core::stats::work;
use vitreo_core::Rect;
use std::cell::Cell;
use std::error::Error;
use std::ffi::c_void;
use std::fmt::{Display, Formatter};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

type HResult = i32;

const DXGI_FORMAT_B8G8R8A8_UNORM: i32 = 87;
const DXGI_USAGE_RENDER_TARGET_OUTPUT: u32 = 0x20;
const DXGI_USAGE_SHADER_INPUT: u32 = 0x10;
const DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL: i32 = 3;
const DXGI_ALPHA_MODE_IGNORE: i32 = 3;
const DXGI_SCALING_NONE: i32 = 1;
const DXGI_SWAP_CHAIN_FLAG_WAITABLE: u32 = 0x40;
const DXGI_PRESENT_TEST: u32 = 0x1;
const D3D11_CREATE_DEVICE_DEBUG: u32 = 0x2;
// Latency 2 lets the next frame start while the previous waits for DWM (avoids halving refresh rate).
const FRAME_LATENCY: u32 = 2;
const BUFFER_COUNT: u32 = FRAME_LATENCY + 1;
const D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS: u32 = 0x8;
const D3D11_CREATE_DEVICE_BGRA_SUPPORT: u32 = 0x20;
const D3D11_SDK_VERSION: u32 = 7;
const D3D11_USAGE_DEFAULT: u32 = 0;
const D3D_FEATURE_LEVEL_11_0: u32 = 0xb000;
const D3D_FEATURE_LEVEL_11_1: u32 = 0xb100;
const DRIVER_TYPE_HARDWARE: u32 = 1;
const E_INVALIDARG: HResult = 0x80070057u32 as i32;
const E_OUTOFMEMORY: HResult = 0x8007000eu32 as i32;
const DXGI_ERROR_DEVICE_HUNG: HResult = 0x887a0006u32 as i32;
const DXGI_ERROR_DEVICE_REMOVED: HResult = 0x887a0005u32 as i32;
const DXGI_ERROR_DEVICE_RESET: HResult = 0x887a0007u32 as i32;
const DXGI_ERROR_UNSUPPORTED: HResult = 0x887a0004u32 as i32;
const DXGI_ERROR_WAS_STILL_DRAWING: HResult = 0x887a000au32 as i32;
static NEXT_DEVICE_GENERATION: AtomicU64 = AtomicU64::new(1);

const IID_IDXGI_FACTORY2: Guid = Guid::new(0x50c83a1c, 0xe072, 0x4c48, [0x87, 0xb0, 0x36, 0x30, 0xfa, 0x36, 0xa6, 0xd0]);
const IID_ID3D11_TEXTURE2D: Guid = Guid::new(0x6f15aaf2, 0xd208, 0x4e89, [0x9a, 0xb4, 0x48, 0x95, 0x35, 0xd3, 0x4f, 0x9c]);
const IID_IDXGI_DEVICE3: Guid = Guid::new(0x6007896c, 0x3244, 0x4afd, [0xbf, 0x18, 0xa6, 0xd3, 0xbe, 0xda, 0x50, 0x23]);
const IID_IDXGI_DEVICE: Guid = Guid::new(0x54ec77fa, 0x1377, 0x44e6, [0x8c, 0x32, 0x88, 0xfd, 0x5f, 0x44, 0xc8, 0x4c]);

#[repr(C)]
#[derive(Clone, Copy)]
struct SampleDesc {
    count: u32,
    quality: u32,
}

#[repr(C)]
struct SwapChainDesc1 {
    width: u32,
    height: u32,
    format: i32,
    stereo: i32,
    sample_desc: SampleDesc,
    buffer_usage: u32,
    buffer_count: u32,
    scaling: i32,
    swap_effect: i32,
    alpha_mode: i32,
    flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DxgiRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl DxgiRect {
    fn bounds(&self) -> Rect {
        Rect {
            x: self.left,
            y: self.top,
            w: self.right - self.left,
            h: self.bottom - self.top,
        }
    }
}

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct PresentParameters {
    dirty_rects_count: u32,
    dirty_rects: *const DxgiRect,
    scroll_rect: *const DxgiRect,
    scroll_offset: *const Point,
}

#[repr(C)]
struct Texture2dDesc {
    width: u32,
    height: u32,
    mip_levels: u32,
    array_size: u32,
    format: i32,
    sample_desc: SampleDesc,
    usage: u32,
    bind_flags: u32,
    cpu_access_flags: u32,
    misc_flags: u32,
}

#[repr(C)]
struct SubresourceData {
    sys_mem: *const c_void,
    sys_mem_pitch: u32,
    sys_mem_slice_pitch: u32,
}

#[repr(C)]
struct D3d11Box {
    left: u32,
    top: u32,
    front: u32,
    right: u32,
    bottom: u32,
    back: u32,
}

#[link(name = "d3d11")]
unsafe extern "system" {
    fn D3D11CreateDevice(
        adapter: *mut c_void,
        driver_type: u32,
        software: *mut c_void,
        flags: u32,
        feature_levels: *const u32,
        feature_levels_count: u32,
        sdk_version: u32,
        device: *mut *mut c_void,
        feature_level: *mut u32,
        immediate_context: *mut *mut c_void,
    ) -> HResult;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn WaitForSingleObjectEx(handle: isize, milliseconds: u32, alertable: i32) -> u32;
    fn CloseHandle(handle: isize) -> i32;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Driver {
    Hardware,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DeviceOptions {
    pub driver: Driver,
    pub debug_layer: bool,
}

#[derive(Debug)]
pub(crate) struct DeviceError {
    pub operation: &'static str,
    pub hresult: HResult,
    pub removed_reason: Option<HResult>,
}

impl DeviceError {
    fn new(operation: &'static str, hresult: HResult, device: *mut c_void) -> Self {
        let removed_reason = if matches!(
            hresult,
            DXGI_ERROR_DEVICE_REMOVED | DXGI_ERROR_DEVICE_RESET | DXGI_ERROR_DEVICE_HUNG
        ) && !device.is_null()
        {
            unsafe {
                let get_reason: unsafe extern "system" fn(*mut c_void) -> HResult =
                    vtable(device, 39);
                Some(get_reason(device))
            }
        } else {
            None
        };
        Self {
            operation,
            hresult,
            removed_reason,
        }
    }

    fn invalid_size(operation: &'static str) -> Self {
        Self {
            operation,
            hresult: E_INVALIDARG,
            removed_reason: None,
        }
    }

    pub(crate) fn render_error(&self) -> vitreo_core::render::Error {
        if self.hresult == E_OUTOFMEMORY {
            vitreo_core::render::Error::OutOfMemory
        } else if matches!(
            self.hresult,
            DXGI_ERROR_DEVICE_REMOVED | DXGI_ERROR_DEVICE_RESET | DXGI_ERROR_DEVICE_HUNG
        ) {
            vitreo_core::render::Error::DeviceLost
        } else if self.hresult == DXGI_ERROR_UNSUPPORTED {
            vitreo_core::render::Error::InvalidArgument("unsupported D3D11 resource")
        } else {
            vitreo_core::render::Error::Driver {
                operation: self.operation,
                code: self.removed_reason.unwrap_or(self.hresult) as i64,
            }
        }
    }
}

impl Display for DeviceError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} failed with HRESULT 0x{:08X}",
            self.operation, self.hresult as u32
        )?;
        if let Some(reason) = self.removed_reason {
            write!(f, " (device removed reason 0x{:08X})", reason as u32)?;
        }
        Ok(())
    }
}

impl Error for DeviceError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BindFlags(pub u32);

impl BindFlags {
    pub const SHADER_RESOURCE: Self = Self(0x8);
    pub const RENDER_TARGET: Self = Self(0x20);
}

impl std::ops::BitOr for BindFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

// Bumped on texture alloc/free/upload so idle trimming runs once churn settles.
static CHURN: AtomicU64 = AtomicU64::new(0);

pub(crate) fn churn() -> u64 {
    CHURN.load(Ordering::Relaxed)
}

// Per-device counters flushed to UI-thread-only `stats::work::add` in `report()`.
#[derive(Default)]
pub(crate) struct Tally([Cell<u64>; 7]);

impl Tally {
    pub(crate) const DRAW_CALLS: usize = 0;
    pub(crate) const PAGE_SWITCHES: usize = 1;
    pub(crate) const COPIES: usize = 2;
    pub(crate) const T_DRAW: usize = 3;
    pub(crate) const T_COPY: usize = 4;
    pub(crate) const T_FLIP: usize = 5;
    pub(crate) const T_UPLOAD: usize = 6;
    const TOTALS: [usize; 7] = [
        work::DRAW_CALLS,
        work::PAGE_SWITCHES,
        work::COPIES,
        work::T_DRAW,
        work::T_COPY,
        work::T_FLIP,
        work::T_UPLOAD,
    ];

    pub(crate) fn add(&self, index: usize, amount: u64) {
        let count = &self.0[index];
        count.set(count.get().wrapping_add(amount));
    }

    pub(crate) fn time(&self, index: usize) -> Timed<'_> {
        Timed(vitreo_core::stats::enabled().then(|| (self, index, Instant::now())))
    }

    pub(crate) fn report(&self) {
        for (count, total) in self.0.iter().zip(Self::TOTALS) {
            let amount = count.take();
            if amount != 0 {
                work::add(total, amount);
            }
        }
    }
}

pub(crate) struct Timed<'a>(Option<(&'a Tally, usize, Instant)>);

impl Drop for Timed<'_> {
    fn drop(&mut self) {
        if let Some((tally, index, start)) = self.0 {
            tally.add(index, start.elapsed().as_nanos() as u64);
        }
    }
}

pub(crate) struct GpuTexture {
    texture: ComPtr,
    rtv: ComPtr,
    srv: ComPtr,
    width: u32,
    height: u32,
    generation: u64,
}

impl Drop for GpuTexture {
    fn drop(&mut self) {
        CHURN.fetch_add(1, Ordering::Relaxed);
    }
}

impl GpuTexture {
    pub fn raw_texture(&self) -> *mut c_void {
        self.texture.as_ptr()
    }

    pub fn raw_rtv(&self) -> *mut c_void {
        self.rtv.as_ptr()
    }

    pub fn raw_srv(&self) -> *mut c_void {
        self.srv.as_ptr()
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
}

pub(crate) struct Device {
    device: ComPtr,
    context: ComPtr,
    context_revision: Cell<u64>,
    // Counts the times the render targets were unbound, so a draw knows its target left.
    outputs_revision: Cell<u64>,
    context_shared: Arc<AtomicBool>,
    swap_chain: ComPtr,
    waitable: isize,
    scene: Option<GpuTexture>,
    back_buffer: Option<ComPtr>,
    restore_regions: Vec<DxgiRect>,
    // Dirty rects from prior flips still missing from the rotated back buffer.
    flipped: std::collections::VecDeque<Vec<DxgiRect>>,
    scene_is_front: Cell<bool>,
    width: u32,
    height: u32,
    logical_w: u32,
    logical_h: u32,
    background_color: u32,
    background: [f32; 4],
    generation: u64,
    needs_full_present: bool,
    stale: bool,
    suspended: bool,
    tally: Tally,
}

impl Device {
    pub fn new(
        hwnd: *mut c_void,
        width: u32,
        height: u32,
        options: DeviceOptions,
    ) -> Result<Self, DeviceError> {
        if hwnd.is_null()
            || width == 0
            || height == 0
            || width > i32::MAX as u32
            || height > i32::MAX as u32
        {
            return Err(DeviceError::invalid_size("D3D11 device dimensions"));
        }

        let (device, context) = create_device(options.driver, options.debug_layer)?;
        #[cfg(feature = "memtrace")]
        vitreo_core::memtrace::report("d3d11 created", None);
        let factory = factory_from_device(device.as_ptr())?;
        let desc = SwapChainDesc1 {
            width,
            height,
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            stereo: 0,
            sample_desc: SampleDesc {
                count: 1,
                quality: 0,
            },
            buffer_usage: DXGI_USAGE_RENDER_TARGET_OUTPUT | DXGI_USAGE_SHADER_INPUT,
            buffer_count: BUFFER_COUNT,
            scaling: DXGI_SCALING_NONE,
            swap_effect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            alpha_mode: DXGI_ALPHA_MODE_IGNORE,
            flags: DXGI_SWAP_CHAIN_FLAG_WAITABLE,
        };
        let mut swap_chain = ptr::null_mut();
        let create_swap_chain: unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            *mut c_void,
            *const SwapChainDesc1,
            *mut c_void,
            *mut c_void,
            *mut *mut c_void,
        ) -> HResult = unsafe { vtable(factory.as_ptr(), 15) };
        let hr = unsafe {
            create_swap_chain(
                factory.as_ptr(),
                device.as_ptr(),
                hwnd,
                &desc,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut swap_chain,
            )
        };
        let swap_chain = com_out("IDXGIFactory2::CreateSwapChainForHwnd", hr, swap_chain, device.as_ptr())?;

        #[cfg(feature = "memtrace")]
        vitreo_core::memtrace::checkpoint("swap chain");
        let make_window_association: unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            u32,
        ) -> HResult = unsafe { vtable(factory.as_ptr(), 8) };
        let hr = unsafe { make_window_association(factory.as_ptr(), hwnd, 0x2) };
        check_hresult("IDXGIFactory::MakeWindowAssociation", hr, device.as_ptr())?;

        // Waitable latency object avoids blocking the UI loop when DXGI's present queue is full.
        let set_latency: unsafe extern "system" fn(*mut c_void, u32) -> HResult =
            unsafe { vtable(swap_chain.as_ptr(), 31) };
        let hr = unsafe { set_latency(swap_chain.as_ptr(), FRAME_LATENCY) };
        check_hresult("IDXGISwapChain2::SetMaximumFrameLatency", hr, device.as_ptr())?;
        let get_waitable: unsafe extern "system" fn(*mut c_void) -> isize =
            unsafe { vtable(swap_chain.as_ptr(), 33) };
        let waitable = unsafe { get_waitable(swap_chain.as_ptr()) };
        if waitable == 0 {
            return Err(DeviceError::new(
                "IDXGISwapChain2::GetFrameLatencyWaitableObject returned null",
                E_INVALIDARG,
                device.as_ptr(),
            ));
        }

        let mut result = Self {
            device,
            context,
            context_revision: Cell::new(0),
            outputs_revision: Cell::new(0),
            context_shared: Arc::new(AtomicBool::new(false)),
            swap_chain,
            waitable,
            scene: None,
            back_buffer: None,
            restore_regions: Vec::new(),
            flipped: std::collections::VecDeque::new(),
            scene_is_front: Cell::new(false),
            width,
            height,
            logical_w: width,
            logical_h: height,
            background_color: 0,
            background: [0.0, 0.0, 0.0, 1.0],
            generation: NEXT_DEVICE_GENERATION.fetch_add(1, Ordering::Relaxed),
            needs_full_present: true,
            stale: false,
            suspended: false,
            tally: Tally::default(),
        };
        result.recreate_scene()?;
        #[cfg(feature = "memtrace")]
        vitreo_core::memtrace::report("scene", None);
        Ok(result)
    }

    pub fn raw_device(&self) -> *mut c_void {
        self.device.as_ptr()
    }

    pub(crate) fn native(&self) -> Native {
        Native {
            device: self.device.clone_ref(),
            context: self.context.clone_ref(),
            context_shared: self.context_shared.clone(),
            generation: self.generation,
        }
    }

    pub fn raw_context(&self) -> *mut c_void {
        self.context.as_ptr()
    }

    pub fn scene(&self) -> &GpuTexture {
        self.scene.as_ref().expect("scene target is unavailable")
    }

    pub fn scene_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn logical_size(&self) -> (u32, u32) {
        (self.logical_w, self.logical_h)
    }

    pub fn set_background(&mut self, color: u32) -> Result<(), DeviceError> {
        if color == self.background_color {
            return Ok(());
        }
        self.background_color = color;
        self.background = [
            ((color >> 16) & 0xff) as f32 / 255.0,
            ((color >> 8) & 0xff) as f32 / 255.0,
            (color & 0xff) as f32 / 255.0,
            1.0,
        ];
        let set_background: unsafe extern "system" fn(*mut c_void, *const [f32; 4]) -> HResult =
            unsafe { vtable(self.swap_chain.as_ptr(), 25) };
        let hr = unsafe { set_background(self.swap_chain.as_ptr(), &self.background) };
        check_hresult("IDXGISwapChain1::SetBackgroundColor", hr, self.device.as_ptr())?;
        self.needs_full_present = true;
        Ok(())
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn present_handle(&self) -> isize {
        self.waitable
    }

    pub(crate) fn context_shared(&self) -> Arc<AtomicBool> {
        self.context_shared.clone()
    }

    pub(crate) fn tally(&self) -> &Tally {
        &self.tally
    }

    pub(crate) fn take_stale(&mut self) -> bool {
        std::mem::take(&mut self.stale)
    }

    pub fn owes_full_present(&self) -> bool {
        self.needs_full_present
    }

    pub fn unbind(&self) {
        self.unbind_outputs();
        let null_views = [ptr::null_mut(); 2];
        let set_resources: unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void) =
            unsafe { vtable(self.context.as_ptr(), 8) };
        unsafe { set_resources(self.context.as_ptr(), 0, null_views.len() as u32, null_views.as_ptr()) };
    }

    pub fn create_texture(&self, width: u32, height: u32, bind_flags: BindFlags) -> Result<GpuTexture, DeviceError> {
        let _timed = self.tally.time(Tally::T_UPLOAD);
        create_texture_on(&self.device, self.generation, width, height, bind_flags.0, ptr::null())
    }

    // Passing initial data avoids UpdateSubresource's pooled driver staging copy.
    pub(crate) fn create_texture_from_bgra(
        &self,
        width: u32,
        height: u32,
        pixels: &[u8],
        pitch: u32,
    ) -> Result<GpuTexture, DeviceError> {
        let needed = (pitch as usize)
            .checked_mul(height.saturating_sub(1) as usize)
            .and_then(|n| n.checked_add(width as usize * 4))
            .ok_or_else(|| DeviceError::invalid_size("D3D11 texture upload size"))?;
        if (pitch as u64) < width as u64 * 4 || pixels.len() < needed {
            return Err(DeviceError::invalid_size("D3D11 texture upload data"));
        }
        let data = SubresourceData { sys_mem: pixels.as_ptr().cast(), sys_mem_pitch: pitch, sys_mem_slice_pitch: 0 };
        let _timed = self.tally.time(Tally::T_UPLOAD);
        create_texture_on(&self.device, self.generation, width, height, BindFlags::SHADER_RESOURCE.0, &data)
    }

    pub(crate) fn update_region(&self, texture: &GpuTexture, x: u32, y: u32, w: u32, h: u32, pixels: &[u32]) -> Result<(), DeviceError> {
        let bytes = unsafe { std::slice::from_raw_parts(pixels.as_ptr().cast::<u8>(), std::mem::size_of_val(pixels)) };
        self.update_region_bytes(texture, x, y, w, h, bytes, w as usize * 4)
    }

    pub(crate) fn update_region_bytes(&self, texture: &GpuTexture, x: u32, y: u32, w: u32, h: u32, bytes: &[u8], pitch: usize) -> Result<(), DeviceError> {
        let needed = (h as usize).saturating_sub(1).saturating_mul(pitch).saturating_add(w as usize * 4);
        if h == 0 || w == 0 || pitch < w as usize * 4 || bytes.len() < needed || x + w > texture.width() || y + h > texture.height() {
            return Err(DeviceError::invalid_size("D3D11 region update"));
        }
        let region = D3d11Box { left: x, top: y, front: 0, right: x + w, bottom: y + h, back: 1 };
        let update: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *const D3d11Box, *const c_void, u32, u32) =
            unsafe { vtable(self.context.as_ptr(), 48) };
        let _timed = self.tally.time(Tally::T_UPLOAD);
        unsafe { update(self.context.as_ptr(), texture.raw_texture(), 0, &region, bytes.as_ptr().cast(), pitch as u32, 0) };
        CHURN.fetch_add(1, Ordering::Relaxed);
        self.check_device_status("updating a texture region")
    }

    pub(crate) fn occluded(&self) -> Result<bool, DeviceError> {
        let present1: unsafe extern "system" fn(*mut c_void, u32, u32, *const PresentParameters) -> HResult =
            unsafe { vtable(self.swap_chain.as_ptr(), 22) };
        let params = PresentParameters {
            dirty_rects_count: 0,
            dirty_rects: ptr::null(),
            scroll_rect: ptr::null(),
            scroll_offset: ptr::null(),
        };
        let hr = unsafe { present1(self.swap_chain.as_ptr(), 0, DXGI_PRESENT_TEST, &params) };
        check_hresult("IDXGISwapChain1::Present1(TEST)", hr, self.device.as_ptr())?;
        Ok(hr != 0)
    }

    pub fn copy_region(
        &self,
        src: &GpuTexture,
        src_rect: Rect,
        dst: &GpuTexture,
        dst_x: i32,
        dst_y: i32,
    ) -> Result<(), DeviceError> {
        let right = src_rect.x.checked_add(src_rect.w);
        let bottom = src_rect.y.checked_add(src_rect.h);
        if src.generation != self.generation
            || dst.generation != self.generation
            || dst_x < 0
            || dst_y < 0
            || src_rect.x < 0
            || src_rect.y < 0
            || src_rect.w <= 0
            || src_rect.h <= 0
            || right.is_none()
            || bottom.is_none()
        {
            return Err(DeviceError::invalid_size(
                "D3D11 CopySubresourceRegion rectangle",
            ));
        }
        let (right, bottom) = (right.unwrap() as u32, bottom.unwrap() as u32);
        if right > src.width
            || bottom > src.height
            || (dst_x as u32)
                .checked_add(src_rect.w as u32)
                .is_none_or(|x| x > dst.width)
            || (dst_y as u32)
                .checked_add(src_rect.h as u32)
                .is_none_or(|y| y > dst.height)
        {
            return Err(DeviceError::invalid_size(
                "D3D11 CopySubresourceRegion bounds",
            ));
        }
        self.unbind();
        let region = D3d11Box {
            left: src_rect.x as u32,
            top: src_rect.y as u32,
            front: 0,
            right,
            bottom,
            back: 1,
        };
        self.copy_raw(
            src.raw_texture(),
            &region,
            dst.raw_texture(),
            dst_x as u32,
            dst_y as u32,
        );
        Ok(())
    }

    pub fn resize(&mut self, width: u32, height: u32, live_resize: bool) -> Result<bool, DeviceError> {
        if width == 0 || height == 0 {
            self.suspended = true;
            return Ok(false);
        }
        if width > i32::MAX as u32 || height > i32::MAX as u32 {
            return Err(DeviceError::invalid_size("D3D11 resize dimensions"));
        }
        // Live resize keeps a bucketed high-water mark (DXGI_SCALING_NONE crops excess) to skip ResizeBuffers.
        let (surface_w, surface_h) = if live_resize {
            (bucket(width).max(self.width), bucket(height).max(self.height))
        } else {
            (width, height)
        };
        if (width, height) == (self.logical_w, self.logical_h)
            && (surface_w, surface_h) == (self.width, self.height)
            && !self.suspended
        {
            return Ok(false);
        }
        let mut reallocated = false;
        if surface_w != self.width || surface_h != self.height || self.suspended {
            self.suspended = true;
            self.clear_context();
            self.restore_regions.clear();
            self.flipped.clear();
            self.back_buffer = None;
            self.scene = None;
            let resize_buffers: unsafe extern "system" fn(
                *mut c_void,
                u32,
                u32,
                u32,
                i32,
                u32,
            ) -> HResult = unsafe { vtable(self.swap_chain.as_ptr(), 13) };
            let hr = unsafe {
                resize_buffers(
                    self.swap_chain.as_ptr(),
                    BUFFER_COUNT,
                    surface_w,
                    surface_h,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_SWAP_CHAIN_FLAG_WAITABLE,
                )
            };
            check_hresult("IDXGISwapChain::ResizeBuffers", hr, self.device.as_ptr())?;
            self.width = surface_w;
            self.height = surface_h;
            // Keep a frame-latency token taken before the resize: ResizeBuffers does not
            // signal the waitable again, so dropping it stalls every later frame.
            let set_latency: unsafe extern "system" fn(*mut c_void, u32) -> HResult =
                unsafe { vtable(self.swap_chain.as_ptr(), 31) };
            let hr = unsafe { set_latency(self.swap_chain.as_ptr(), FRAME_LATENCY) };
            check_hresult("IDXGISwapChain2::SetMaximumFrameLatency", hr, self.device.as_ptr())?;
            self.recreate_scene()?;
            reallocated = true;
        }
        self.logical_w = width;
        self.logical_h = height;
        self.needs_full_present = true;
        if !reallocated {
            self.clear_scene();
        }
        self.suspended = false;
        Ok(reallocated)
    }

    pub(crate) fn present(&mut self, dirty_rects: &[Rect]) -> Result<Option<bool>, DeviceError> {
        if self.suspended || (dirty_rects.is_empty() && !self.needs_full_present) {
            return Ok(None);
        }
        debug_assert!(self.restore_regions.is_empty());
        if !self.needs_full_present {
            clip_rects(dirty_rects, self.width, self.height, &mut self.restore_regions);
            if self.restore_regions.is_empty() {
                return Ok(None);
            }
        }

        self.unbind();

        let present1: unsafe extern "system" fn(
            *mut c_void,
            u32,
            u32,
            *const PresentParameters,
        ) -> HResult = unsafe { vtable(self.swap_chain.as_ptr(), 22) };
        // A zero dirty-rectangle count presents the full buffer.
        let dxgi_rects = &self.restore_regions;
        let params = PresentParameters {
            dirty_rects_count: dxgi_rects.len() as u32,
            dirty_rects: if dxgi_rects.is_empty() {
                ptr::null()
            } else {
                dxgi_rects.as_ptr()
            },
            scroll_rect: ptr::null(),
            scroll_offset: ptr::null(),
        };
        let started = Instant::now();
        let hr = {
            let _timed = self.tally.time(Tally::T_FLIP);
            unsafe { present1(self.swap_chain.as_ptr(), 1, 0, &params) }
        };
        vitreo_core::stats::pace::mark(vitreo_core::stats::pace::PRESENT1, started.elapsed().as_micros() as i64);
        self.note_shown();
        self.scene_is_front.set(false);
        self.presented(hr).map(Some)
    }

    fn note_shown(&self) {
        if !vitreo_core::stats::enabled() {
            return;
        }
        #[repr(C)]
        struct FrameStatistics {
            present_count: u32,
            present_refresh_count: u32,
            sync_refresh_count: u32,
            sync_qpc_time: i64,
            sync_gpu_time: i64,
        }
        let get: unsafe extern "system" fn(*mut c_void, *mut FrameStatistics) -> HResult =
            unsafe { vtable(self.swap_chain.as_ptr(), 16) };
        let mut stats = FrameStatistics { present_count: 0, present_refresh_count: 0, sync_refresh_count: 0, sync_qpc_time: 0, sync_gpu_time: 0 };
        let hr = unsafe { get(self.swap_chain.as_ptr(), &mut stats) };
        use vitreo_core::stats::pace;
        if hr != 0 {
            pace::mark(pace::SHOWN, i64::from(hr));
            return;
        }
        pace::mark(pace::SHOWN, (i64::from(stats.present_count) << 32) | i64::from(stats.present_refresh_count));
        pace::mark(pace::VBLANK, i64::from(stats.sync_refresh_count));
    }

    fn presented(&mut self, hr: HResult) -> Result<bool, DeviceError> {
        if hr != 0 {
            self.restore_regions.clear();
        }
        if hr == DXGI_ERROR_WAS_STILL_DRAWING {
            return Ok(false);
        }
        check_hresult("IDXGISwapChain1::Present1", hr, self.device.as_ptr())?;
        if hr == 0 {
            if self.needs_full_present {
                self.restore_regions.clear();
                self.restore_regions.push(DxgiRect {
                    left: 0, top: 0, right: self.width as i32, bottom: self.height as i32,
                });
            }
            // Next back buffer lags by FRAME_LATENCY flips, so union prior flip rects into restore_regions.
            let this = self.restore_regions.clone();
            for before in &self.flipped {
                self.restore_regions.extend_from_slice(before);
            }
            let mut kept = 0;
            for i in 0..self.restore_regions.len() {
                let region = self.restore_regions[i];
                if !self.restore_regions[..kept].iter().any(|other| other.bounds().contains_rect(region.bounds())) {
                    self.restore_regions[kept] = region;
                    kept += 1;
                }
            }
            self.restore_regions.truncate(kept);
            self.flipped.push_front(this);
            self.flipped.truncate(FRAME_LATENCY as usize - 1);
        } else {
            // DXGI_STATUS_OCCLUDED: flip may be dropped, so mark stale and force full repaint once visible.
            self.stale = true;
            self.flipped.clear();
        }
        self.needs_full_present = hr != 0;
        Ok(hr >= 0)
    }

    // Flip-sequential rotates buffers; restore changed pixels unless unconditionally overwritten.
    pub(crate) fn restore_scene(&mut self, mut overwritten: impl FnMut(Rect) -> bool) {
        if self.restore_regions.is_empty() {
            return;
        }
        let scene = self.scene().raw_texture();
        let front = self.back_buffer.as_ref().unwrap().as_ptr();
        let mut whole = true;
        for region in &self.restore_regions {
            let rect = region.bounds();
            if overwritten(rect) {
                whole = false;
            } else {
                self.copy_front_region(front, scene, rect, rect.y);
            }
        }
        self.restore_regions.clear();
        self.scene_is_front.set(whole);
    }

    pub(crate) fn scroll_from_front(&mut self, viewport: Rect, dy: i32) -> Result<bool, DeviceError> {
        if self.restore_regions.is_empty() && !self.scene_is_front.get() {
            return Ok(false);
        }
        let source = Rect {
            y: viewport.y + (-dy).max(0),
            h: viewport.h - dy.abs(),
            ..viewport
        };
        let destination = Rect { y: source.y + dy, ..source };
        let scene = self.scene().raw_texture();
        let front = self.back_buffer.as_ref().unwrap().as_ptr();
        self.copy_front_region(front, scene, source, destination.y);
        for region in &self.restore_regions {
            region.bounds().difference(destination, |piece| {
                self.copy_front_region(front, scene, piece, piece.y);
            });
        }
        self.restore_regions.clear();
        self.check_device_status("copying the scrolled front buffer")?;
        Ok(true)
    }

    fn copy_front_region(&self, front: *mut c_void, scene: *mut c_void, rect: Rect, dst_y: i32) {
        let region = D3d11Box {
            left: rect.x as u32,
            top: rect.y as u32,
            front: 0,
            right: (rect.x + rect.w) as u32,
            bottom: (rect.y + rect.h) as u32,
            back: 1,
        };
        self.copy_raw(front, &region, scene, region.left, dst_y as u32);
    }

    fn acquire_back_buffer(&self, index: u32) -> Result<ComPtr, DeviceError> {
        let get_buffer: unsafe extern "system" fn(
            *mut c_void,
            u32,
            *const Guid,
            *mut *mut c_void,
        ) -> HResult = unsafe { vtable(self.swap_chain.as_ptr(), 9) };
        let mut back_buffer = ptr::null_mut();
        let hr = unsafe { get_buffer(self.swap_chain.as_ptr(), index, &IID_ID3D11_TEXTURE2D, &mut back_buffer) };
        com_out("IDXGISwapChain::GetBuffer", hr, back_buffer, self.device.as_ptr())
    }

    // Buffer 0 is the rotated back buffer; BUFFER_COUNT - 1 is the read-only last-flipped front buffer.
    fn recreate_scene(&mut self) -> Result<(), DeviceError> {
        let back = self.acquire_back_buffer(0)?;
        self.back_buffer = Some(self.acquire_back_buffer(BUFFER_COUNT - 1)?);
        let mut scene = GpuTexture {
            texture: back,
            rtv: ComPtr::empty(),
            srv: ComPtr::empty(),
            width: self.width,
            height: self.height,
            generation: self.generation,
        };
        attach_views_on(&self.device, &mut scene, (BindFlags::RENDER_TARGET | BindFlags::SHADER_RESOURCE).0)?;
        self.scene = Some(scene);
        self.clear_scene();
        Ok(())
    }

    pub(crate) fn note_draw(&self, target: *mut c_void) {
        if self.scene.as_ref().is_some_and(|scene| scene.raw_rtv() == target) {
            self.scene_is_front.set(false);
        }
    }

    fn clear_scene(&mut self) {
        self.scene_is_front.set(false);
        let Some(scene) = self.scene.as_ref() else { return };
        let clear: unsafe extern "system" fn(*mut c_void, *mut c_void, *const f32) =
            unsafe { vtable(self.context.as_ptr(), 50) };
        unsafe { clear(self.context.as_ptr(), scene.raw_rtv(), self.background.as_ptr()) };
    }

    fn copy_raw(
        &self,
        src: *mut c_void,
        src_box: *const D3d11Box,
        dst: *mut c_void,
        x: u32,
        y: u32,
    ) {
        let copy: unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            u32,
            u32,
            u32,
            u32,
            *mut c_void,
            u32,
            *const D3d11Box,
        ) = unsafe { vtable(self.context.as_ptr(), 46) };
        if self.scene.as_ref().is_some_and(|scene| scene.raw_texture() == dst) {
            self.scene_is_front.set(false);
        }
        let _timed = self.tally.time(Tally::T_COPY);
        self.tally.add(Tally::COPIES, 1);
        unsafe { copy(self.context.as_ptr(), dst, 0, x, y, 0, src, 0, src_box) };
    }

    pub(crate) fn outputs_revision(&self) -> u64 {
        self.outputs_revision.get()
    }

    fn unbind_outputs(&self) {
        self.outputs_revision.set(self.outputs_revision.get().wrapping_add(1));
        let set_targets: unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void, *mut c_void) =
            unsafe { vtable(self.context.as_ptr(), 33) };
        unsafe { set_targets(self.context.as_ptr(), 0, ptr::null(), ptr::null_mut()) };
    }

    pub(crate) fn flush(&self) {
        let flush: unsafe extern "system" fn(*mut c_void) = unsafe { vtable(self.context.as_ptr(), 111) };
        unsafe { flush(self.context.as_ptr()) };
    }

    pub(crate) fn trim(&self) {
        let Some(dxgi) = (unsafe { self.device.query(&IID_IDXGI_DEVICE3) }) else { return };
        self.clear_context();
        self.flush();
        let trim: unsafe extern "system" fn(*mut c_void) = unsafe { vtable(dxgi.as_ptr(), 17) };
        unsafe { trim(dxgi.as_ptr()) };
    }

    pub(crate) fn context_revision(&self) -> Option<u64> {
        (!self.context_shared.load(Ordering::Acquire)).then(|| self.context_revision.get())
    }

    fn clear_context(&self) {
        self.context_revision.set(self.context_revision.get().wrapping_add(1));
        let clear_state: unsafe extern "system" fn(*mut c_void) = unsafe { vtable(self.context.as_ptr(), 110) };
        unsafe { clear_state(self.context.as_ptr()) };
    }

    fn check_device_status(&self, operation: &'static str) -> Result<(), DeviceError> {
        let get_reason: unsafe extern "system" fn(*mut c_void) -> HResult =
            unsafe { vtable(self.device.as_ptr(), 39) };
        let hr = unsafe { get_reason(self.device.as_ptr()) };
        check_hresult(operation, hr, self.device.as_ptr())
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        self.clear_context();
        self.restore_regions.clear();
        self.back_buffer = None;
        self.scene = None;
        // DXGI allows one flip swap chain per HWND: wait for in-flight flip and flush deferred
        // destruction before releasing, or recreating a swap chain on this window fails.
        if self.waitable != 0 {
            unsafe { WaitForSingleObjectEx(self.waitable, 100, 0) };
        }
        drop(std::mem::replace(&mut self.swap_chain, ComPtr::empty()));
        self.flush();
        if self.waitable != 0 {
            unsafe { CloseHandle(self.waitable) };
            self.waitable = 0;
        }
    }
}

fn create_texture_on(
    device: &ComPtr,
    generation: u64,
    width: u32,
    height: u32,
    bind_flags: u32,
    initial: *const SubresourceData,
) -> Result<GpuTexture, DeviceError> {
    if width == 0 || height == 0 || width > i32::MAX as u32 || height > i32::MAX as u32 {
        return Err(DeviceError::invalid_size("D3D11 texture dimensions"));
    }
    let desc = Texture2dDesc {
        width,
        height,
        mip_levels: 1,
        array_size: 1,
        format: DXGI_FORMAT_B8G8R8A8_UNORM,
        sample_desc: SampleDesc { count: 1, quality: 0 },
        usage: D3D11_USAGE_DEFAULT,
        bind_flags,
        cpu_access_flags: 0,
        misc_flags: 0,
    };
    let create_texture: unsafe extern "system" fn(
        *mut c_void,
        *const Texture2dDesc,
        *const SubresourceData,
        *mut *mut c_void,
    ) -> HResult = unsafe { vtable(device.as_ptr(), 5) };
    let mut raw_texture = ptr::null_mut();
    let hr = unsafe { create_texture(device.as_ptr(), &desc, initial, &mut raw_texture) };
    let texture = com_out("ID3D11Device::CreateTexture2D", hr, raw_texture, device.as_ptr())?;
    CHURN.fetch_add(1, Ordering::Relaxed);
    let mut result = GpuTexture {
        texture,
        rtv: ComPtr::empty(),
        srv: ComPtr::empty(),
        width,
        height,
        generation,
    };
    attach_views_on(device, &mut result, bind_flags)?;
    Ok(result)
}

fn attach_views_on(device: &ComPtr, result: &mut GpuTexture, bind_flags: u32) -> Result<(), DeviceError> {
    type CreateView = unsafe extern "system" fn(*mut c_void, *mut c_void, *const c_void, *mut *mut c_void) -> HResult;
    let tex = result.raw_texture();
    let make = |slot, op| {
        let mut raw = ptr::null_mut();
        let hr = unsafe { vtable::<CreateView>(device.as_ptr(), slot)(device.as_ptr(), tex, ptr::null(), &mut raw) };
        com_out(op, hr, raw, device.as_ptr())
    };
    if bind_flags & BindFlags::RENDER_TARGET.0 != 0 {
        result.rtv = make(9, "ID3D11Device::CreateRenderTargetView")?;
    }
    if bind_flags & BindFlags::SHADER_RESOURCE.0 != 0 {
        result.srv = make(7, "ID3D11Device::CreateShaderResourceView")?;
    }
    Ok(())
}

pub(crate) struct Native {
    device: ComPtr,
    context: ComPtr,
    context_shared: Arc<AtomicBool>,
    generation: u64,
}

impl Native {
    pub(crate) fn raw_device(&self) -> *mut c_void {
        self.context_shared.store(true, Ordering::Release);
        self.device.as_ptr()
    }

    pub(crate) fn create_texture(&self, width: u32, height: u32) -> Result<GpuTexture, DeviceError> {
        let _timed = work::time(work::T_UPLOAD);
        create_texture_on(&self.device, self.generation, width, height, BindFlags::SHADER_RESOURCE.0, ptr::null())
    }

    /// # Safety
    /// `source` must be a live single-sampled BGRA8 texture of exactly `width`x`height`
    /// on this device.
    pub(crate) unsafe fn view(&self, source: *mut c_void, width: u32, height: u32) -> Result<GpuTexture, DeviceError> {
        let texture = ComPtr::retain(source).ok_or_else(|| DeviceError::invalid_size("D3D11 texture view"))?;
        let mut view = GpuTexture {
            texture,
            rtv: ComPtr::empty(),
            srv: ComPtr::empty(),
            width,
            height,
            generation: self.generation,
        };
        attach_views_on(&self.device, &mut view, BindFlags::SHADER_RESOURCE.0)?;
        Ok(view)
    }

    /// # Safety
    /// `source` must be a live single-sampled BGRA8 texture on this device, at least as large as `target`.
    pub(crate) unsafe fn copy_level0(&self, target: &GpuTexture, source: *mut c_void) {
        let copy: unsafe extern "system" fn(
            *mut c_void, *mut c_void, u32, u32, u32, u32, *mut c_void, u32, *const D3d11Box,
        ) = vtable(self.context.as_ptr(), 46);
        copy(self.context.as_ptr(), target.raw_texture(), 0, 0, 0, 0, source, 0, ptr::null());
    }
}

fn create_device(driver: Driver, debug: bool) -> Result<(ComPtr, ComPtr), DeviceError> {
    let driver_type = match driver {
        Driver::Hardware => DRIVER_TYPE_HARDWARE,
    };
    if debug {
        if let Ok(pair) = try_create_device(driver_type, true) {
            return Ok(pair);
        }
    }
    try_create_device(driver_type, false)
}

fn try_create_device(driver_type: u32, debug: bool) -> Result<(ComPtr, ComPtr), DeviceError> {
    // The runtime's driver-threading path preallocates command memory for a worker
    // thread (about 19 MiB on Intel); vitreo records from a single thread.
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT
        | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS
        | if debug { D3D11_CREATE_DEVICE_DEBUG } else { 0 };
    let (mut device, mut context, mut feature_level, mut hr) = (ptr::null_mut(), ptr::null_mut(), 0, 0);
    for levels in [&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0][..], &[D3D_FEATURE_LEVEL_11_0][..]] {
        hr = unsafe {
            D3D11CreateDevice(
                ptr::null_mut(), driver_type, ptr::null_mut(), flags,
                levels.as_ptr(), levels.len() as u32, D3D11_SDK_VERSION,
                &mut device, &mut feature_level, &mut context,
            )
        };
        if hr != E_INVALIDARG {
            break;
        }
        unsafe {
            release_raw(device);
            release_raw(context);
        }
        (device, context, feature_level) = (ptr::null_mut(), ptr::null_mut(), 0);
    }
    if hr < 0 {
        unsafe {
            release_raw(device);
            release_raw(context);
        }
        return Err(DeviceError::new("D3D11CreateDevice", hr, ptr::null_mut()));
    }
    let device = com_out("D3D11CreateDevice device", 0, device, ptr::null_mut())?;
    let context = com_out("D3D11CreateDevice context", 0, context, device.as_ptr())?;
    if feature_level < D3D_FEATURE_LEVEL_11_0 {
        return Err(DeviceError::new("D3D feature level 11_0 required", DXGI_ERROR_UNSUPPORTED, device.as_ptr()));
    }
    Ok((device, context))
}

fn factory_from_device(device: *mut c_void) -> Result<ComPtr, DeviceError> {
    let query: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HResult =
        unsafe { vtable(device, 0) };
    let mut raw = ptr::null_mut();
    let hr = unsafe { query(device, &IID_IDXGI_DEVICE, &mut raw) };
    let dxgi_device = com_out("ID3D11Device::QueryInterface(IDXGIDevice)", hr, raw, device)?;

    let get_adapter: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HResult =
        unsafe { vtable(dxgi_device.as_ptr(), 7) };
    let mut raw = ptr::null_mut();
    let hr = unsafe { get_adapter(dxgi_device.as_ptr(), &mut raw) };
    let adapter = com_out("IDXGIDevice::GetAdapter", hr, raw, device)?;

    let get_parent: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HResult =
        unsafe { vtable(adapter.as_ptr(), 6) };
    let mut raw = ptr::null_mut();
    let hr = unsafe { get_parent(adapter.as_ptr(), &IID_IDXGI_FACTORY2, &mut raw) };
    com_out("IDXGIAdapter::GetParent(IDXGIFactory2)", hr, raw, device)
}

fn bucket(dim: u32) -> u32 {
    dim.div_ceil(256).saturating_mul(256).min(16_384)
}

fn clip_rects(rects: &[Rect], width: u32, height: u32, clipped: &mut Vec<DxgiRect>) {
    for rect in rects {
        let left = rect.x.max(0).min(width as i32);
        let top = rect.y.max(0).min(height as i32);
        let right = rect.x.saturating_add(rect.w).max(0).min(width as i32);
        let bottom = rect.y.saturating_add(rect.h).max(0).min(height as i32);
        if right <= left || bottom <= top {
            continue;
        }
        clipped.push(DxgiRect { left, top, right, bottom });
    }
}

fn com_out(op: &'static str, hr: HResult, raw: *mut c_void, device: *mut c_void) -> Result<ComPtr, DeviceError> {
    if let Err(error) = check_hresult(op, hr, device) {
        unsafe { release_raw(raw) };
        return Err(error);
    }
    ComPtr::new(raw).ok_or_else(|| DeviceError::new(op, E_INVALIDARG, device))
}

fn check_hresult(operation: &'static str, hr: HResult, device: *mut c_void) -> Result<(), DeviceError> {
    if hr < 0 {
        Err(DeviceError::new(operation, hr, device))
    } else {
        Ok(())
    }
}
