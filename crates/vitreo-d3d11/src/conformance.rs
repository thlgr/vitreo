use super::backend::{create, D3d11Backend};
use super::ffi::{check_hresult, Map, MappedSubresource, Unmap};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use vitreo_conformance::Offscreen;
use vitreo_core::com::{method, wide};
use vitreo_core::render::{Backend, Init, Size};
use vitreo_core::win::NativeWindow;

const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_TOOLWINDOW: u32 = 0x80;
const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
const DXGI_FORMAT_B8G8R8A8_UNORM: i32 = 87;
const D3D11_USAGE_STAGING: u32 = 3;
const D3D11_CPU_ACCESS_READ: u32 = 0x20000;
const D3D11_MAP_READ: u32 = 1;

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateWindowExW(
        ex_style: u32, class: *const u16, name: *const u16, style: u32,
        x: i32, y: i32, w: i32, h: i32,
        parent: isize, menu: isize, instance: isize, param: *const c_void,
    ) -> isize;
    fn DestroyWindow(hwnd: isize) -> i32;
}

#[repr(C)]
struct TextureDesc {
    width: u32,
    height: u32,
    mip_levels: u32,
    array_size: u32,
    format: i32,
    sample_count: u32,
    sample_quality: u32,
    usage: u32,
    bind_flags: u32,
    cpu_access: u32,
    misc_flags: u32,
}

type CreateTexture =
    unsafe extern "system" fn(*mut c_void, *const TextureDesc, *const c_void, *mut *mut c_void) -> i32;
type CopyResource = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void);

struct Window(isize);

impl Drop for Window {
    fn drop(&mut self) {
        unsafe { DestroyWindow(self.0) };
    }
}

// The fields drop in this order: a window outlives its swap chain.
struct Hidden {
    backend: Box<D3d11Backend>,
    _window: Window,
}

impl Offscreen for Hidden {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut *self.backend
    }

    fn read(&mut self) -> Vec<[u8; 4]> {
        self.backend.settle().expect("settle the backend");
        let gpu = self.backend.gpu();
        gpu.device.restore_scene(|_| false);
        gpu.draw.flush(&gpu.device).expect("flush the pending draws");
        gpu.device.unbind();
        let (width, height) = gpu.device.scene_size();
        let desc = TextureDesc {
            width,
            height,
            mip_levels: 1,
            array_size: 1,
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            sample_count: 1,
            sample_quality: 0,
            usage: D3D11_USAGE_STAGING,
            bind_flags: 0,
            cpu_access: D3D11_CPU_ACCESS_READ,
            misc_flags: 0,
        };
        let (device, context) = (gpu.device.raw_device(), gpu.device.raw_context());
        let mut raw = null_mut();
        let hr = unsafe { method::<CreateTexture>(device, 5)(device, &desc, null(), &mut raw) };
        let staging = check_hresult("ID3D11Device::CreateTexture2D", hr, raw).expect("create a staging texture");
        let mut mapped = MappedSubresource { data: null_mut(), row_pitch: 0, depth_pitch: 0 };
        let mut pixels = Vec::with_capacity(width as usize * height as usize);
        // SAFETY: both textures belong to this device and match in size and format, and the rows are
        // read between Map, which waits for the copy, and Unmap.
        unsafe {
            method::<CopyResource>(context, 47)(context, staging.as_ptr(), gpu.device.scene().raw_texture());
            let hr = method::<Map>(context, 14)(context, staging.as_ptr(), 0, D3D11_MAP_READ, 0, &mut mapped);
            assert!(hr >= 0, "ID3D11DeviceContext::Map failed: 0x{:08x}", hr as u32);
            for y in 0..height as usize {
                let row = mapped.data.cast::<u8>().add(y * mapped.row_pitch as usize);
                let row = std::slice::from_raw_parts(row, width as usize * 4);
                pixels.extend(row.chunks_exact(4).map(|bgra| [bgra[2], bgra[1], bgra[0], bgra[3]]));
            }
            method::<Unmap>(context, 15)(context, staging.as_ptr(), 0);
        }
        pixels
    }
}

fn make(size: Size) -> Box<dyn Offscreen> {
    let class = wide("STATIC");
    // Never shown, and off the desktop, out of the taskbar and unable to take the focus if it were.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, class.as_ptr(), null(), WS_POPUP,
            -32_000, -32_000, size[0] as i32, size[1] as i32, 0, 0, 0, null(),
        )
    };
    assert_ne!(hwnd, 0, "create a hidden window");
    let _window = Window(hwnd);
    // SAFETY: a `NativeWindow` is its HWND alone, and has no public constructor.
    let window = unsafe { std::mem::transmute::<isize, NativeWindow>(hwnd) };
    let backend = create(Init { window, size, wake: Arc::new(|| {}) }).expect("create the backend");
    Box::new(Hidden { backend, _window })
}

#[test]
fn the_backend_draws_what_the_contract_says() {
    // On an Intel GPU, blending with two sources swaps two quads of one or two pixels drawn over each
    // other by one call. WARP keeps their order.
    vitreo_conformance::run_without(make, &["a_pixel_repainted_blends_in_order"]);
}
