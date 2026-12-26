#![allow(non_snake_case)]

use vitreo_core::com::{method, release, ComPtr};
use std::ffi::c_void;
use std::ptr::{null, null_mut};

#[repr(C)]
#[derive(PartialEq, Eq)]
pub(super) struct ScissorRect {
    pub(super) left: i32,
    pub(super) top: i32,
    pub(super) right: i32,
    pub(super) bottom: i32,
}

#[repr(C)]
pub(super) struct BufferDesc {
    pub(super) byte_width: u32,
    pub(super) usage: u32,
    pub(super) bind_flags: u32,
    pub(super) cpu_access: u32,
    pub(super) misc_flags: u32,
    pub(super) stride: u32,
}

#[repr(C)]
pub(super) struct InputElementDesc {
    pub(super) semantic_name: *const i8,
    pub(super) semantic_index: u32,
    pub(super) format: u32,
    pub(super) input_slot: u32,
    pub(super) aligned_byte_offset: u32,
    pub(super) input_slot_class: u32,
    instance_step_rate: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct RenderTargetBlendDesc {
    pub(super) blend_enable: i32,
    pub(super) src_blend: u32,
    pub(super) dest_blend: u32,
    pub(super) blend_op: u32,
    pub(super) src_blend_alpha: u32,
    pub(super) dest_blend_alpha: u32,
    pub(super) blend_op_alpha: u32,
    write_mask: u8,
    padding: [u8; 3],
}

#[repr(C)]
pub(super) struct BlendDesc {
    alpha_to_coverage: i32,
    independent: i32,
    targets: [RenderTargetBlendDesc; 8],
}

#[repr(C)]
pub(super) struct RasterizerDesc {
    pub(super) fill_mode: u32,
    pub(super) cull_mode: u32,
    front_ccw: i32,
    pub(super) depth_bias: i32,
    pub(super) depth_bias_clamp: f32,
    pub(super) slope_scaled_depth_bias: f32,
    pub(super) depth_clip_enable: i32,
    pub(super) scissor_enable: i32,
    pub(super) multisample_enable: i32,
    pub(super) antialiased_line_enable: i32,
}

#[repr(C)]
pub(super) struct SamplerDesc {
    pub(super) filter: u32,
    pub(super) address_u: u32,
    pub(super) address_v: u32,
    pub(super) address_w: u32,
    pub(super) mip_lod_bias: f32,
    pub(super) max_anisotropy: u32,
    pub(super) comparison_func: u32,
    pub(super) border_color: [f32; 4],
    pub(super) min_lod: f32,
    pub(super) max_lod: f32,
}

#[repr(C)]
pub(super) struct Viewport {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) min_depth: f32,
    pub(super) max_depth: f32,
}

#[repr(C)]
pub(super) struct MappedSubresource {
    pub(super) data: *mut c_void,
    pub(super) row_pitch: u32,
    pub(super) depth_pitch: u32,
}

pub(super) type CreateBuffer = unsafe extern "system" fn(
    *mut c_void,
    *const BufferDesc,
    *const c_void,
    *mut *mut c_void,
) -> i32;
pub(super) type CreateShader = unsafe extern "system" fn(
    *mut c_void,
    *const c_void,
    usize,
    *mut c_void,
    *mut *mut c_void,
) -> i32;
pub(super) type CreateInputLayout = unsafe extern "system" fn(
    *mut c_void,
    *const InputElementDesc,
    u32,
    *const c_void,
    usize,
    *mut *mut c_void,
) -> i32;
pub(super) type CreateBlendState =
    unsafe extern "system" fn(*mut c_void, *const BlendDesc, *mut *mut c_void) -> i32;
pub(super) type CreateRasterizerState =
    unsafe extern "system" fn(*mut c_void, *const RasterizerDesc, *mut *mut c_void) -> i32;
pub(super) type CreateSamplerState =
    unsafe extern "system" fn(*mut c_void, *const SamplerDesc, *mut *mut c_void) -> i32;
pub(super) type Map = unsafe extern "system" fn(
    *mut c_void,
    *mut c_void,
    u32,
    u32,
    u32,
    *mut MappedSubresource,
) -> i32;
pub(super) type Unmap = unsafe extern "system" fn(*mut c_void, *mut c_void, u32);
pub(super) type UpdateSubresource = unsafe extern "system" fn(
    *mut c_void,
    *mut c_void,
    u32,
    *const c_void,
    *const c_void,
    u32,
    u32,
);
pub(super) type ClearRenderTarget = unsafe extern "system" fn(*mut c_void, *mut c_void, *const f32);
pub(super) type OMSetRenderTargets =
    unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void, *mut c_void);
pub(super) type RSSetViewports = unsafe extern "system" fn(*mut c_void, u32, *const Viewport);
pub(super) type RSSetScissorRects = unsafe extern "system" fn(*mut c_void, u32, *const ScissorRect);
pub(super) type RSSetState = unsafe extern "system" fn(*mut c_void, *mut c_void);
pub(super) type OMSetBlendState = unsafe extern "system" fn(*mut c_void, *mut c_void, *const f32, u32);
pub(super) type IASetInputLayout = unsafe extern "system" fn(*mut c_void, *mut c_void);
pub(super) type IASetVertexBuffers =
    unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32);
pub(super) type IASetPrimitiveTopology = unsafe extern "system" fn(*mut c_void, u32);
pub(super) type VSSetShader = unsafe extern "system" fn(*mut c_void, *mut c_void, *const *mut c_void, u32);
pub(super) type VSSetConstantBuffers = unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void);
pub(super) type PSSetShader = unsafe extern "system" fn(*mut c_void, *mut c_void, *const *mut c_void, u32);
pub(super) type PSSetShaderResources = unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void);
pub(super) type PSSetSamplers = unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void);
pub(super) type DrawInstanced = unsafe extern "system" fn(*mut c_void, u32, u32, u32, u32);

pub(super) fn create_buffer(
    device: *mut c_void,
    byte_width: u32,
    bind_flags: u32,
    usage: u32,
    cpu_access: u32,
) -> Result<ComPtr, String> {
    let desc = BufferDesc {
        byte_width,
        usage,
        bind_flags,
        cpu_access,
        misc_flags: 0,
        stride: 0,
    };
    let mut raw = null_mut();
    let hr = unsafe { method::<CreateBuffer>(device, 3)(device, &desc, null(), &mut raw) };
    check_hresult("ID3D11Device::CreateBuffer", hr, raw)
}

pub(super) fn create_shader(device: *mut c_void, slot: usize, bytes: &[u8]) -> Result<ComPtr, String> {
    let mut raw = null_mut();
    let hr = unsafe {
        method::<CreateShader>(device, slot)(
            device,
            bytes.as_ptr() as *const c_void,
            bytes.len(),
            null_mut(),
            &mut raw,
        )
    };
    check_hresult("ID3D11Device::CreateShader", hr, raw)
}

pub(super) fn create_input_layout(device: *mut c_void, bytecode: &[u8]) -> Result<ComPtr, String> {
    const SPECS: [(&[u8], u32, u32); 8] = [
        (b"RECT\0", 0, 2),
        (b"COLOR\0", 16, 2),
        (b"PARAM_A\0", 32, 2),
        (b"PARAM_B\0", 48, 2),
        (b"PARAM_C\0", 64, 2),
        (b"KIND\0", 80, 42),
        (b"CLIP\0", 84, 12),
        (b"PAGE\0", 92, 42),
    ];
    let elements = SPECS.map(|(name, offset, format)| InputElementDesc {
        semantic_name: name.as_ptr() as *const i8,
        semantic_index: 0,
        format,
        input_slot: 0,
        aligned_byte_offset: offset,
        input_slot_class: 1,
        instance_step_rate: 1,
    });
    let mut raw = null_mut();
    let hr = unsafe {
        method::<CreateInputLayout>(device, 11)(
            device,
            elements.as_ptr(),
            elements.len() as u32,
            bytecode.as_ptr() as *const c_void,
            bytecode.len(),
            &mut raw,
        )
    };
    check_hresult("ID3D11Device::CreateInputLayout", hr, raw)
}

// Dual-source premultiplied over: text writes per-channel ClearType coverage to SV_Target1,
// every other kind writes its alpha there.
pub(super) fn create_blend_state(device: *mut c_void, enabled: bool, dual_source: bool) -> Result<ComPtr, String> {
    let target = RenderTargetBlendDesc {
        blend_enable: i32::from(enabled),
        src_blend: 2,
        dest_blend: if dual_source { 17 } else { 6 },
        blend_op: 1,
        src_blend_alpha: 2,
        dest_blend_alpha: if dual_source { 19 } else { 6 },
        blend_op_alpha: 1,
        write_mask: 0x0f,
        padding: [0; 3],
    };
    let desc = BlendDesc { alpha_to_coverage: 0, independent: 0, targets: [target; 8] };
    let mut raw = null_mut();
    let hr = unsafe { method::<CreateBlendState>(device, 20)(device, &desc, &mut raw) };
    check_hresult("ID3D11Device::CreateBlendState", hr, raw)
}

pub(super) fn create_rasterizer_state(device: *mut c_void) -> Result<ComPtr, String> {
    let desc = RasterizerDesc {
        fill_mode: 3,
        cull_mode: 1,
        front_ccw: 0,
        depth_bias: 0,
        depth_bias_clamp: 0.0,
        slope_scaled_depth_bias: 0.0,
        depth_clip_enable: 1,
        scissor_enable: 1,
        multisample_enable: 0,
        antialiased_line_enable: 0,
    };
    let mut raw = null_mut();
    let hr = unsafe { method::<CreateRasterizerState>(device, 22)(device, &desc, &mut raw) };
    check_hresult("ID3D11Device::CreateRasterizerState", hr, raw)
}

pub(super) fn create_sampler(device: *mut c_void, address: u32, filter: u32) -> Result<ComPtr, String> {
    let desc = SamplerDesc {
        filter,
        address_u: address,
        address_v: address,
        address_w: address,
        mip_lod_bias: 0.0,
        max_anisotropy: 1,
        comparison_func: 1,
        border_color: [0.0; 4],
        min_lod: 0.0,
        max_lod: f32::MAX,
    };
    let mut raw = null_mut();
    let hr = unsafe { method::<CreateSamplerState>(device, 23)(device, &desc, &mut raw) };
    check_hresult("ID3D11Device::CreateSamplerState", hr, raw)
}

pub(super) fn check_hresult(name: &str, hr: i32, raw: *mut c_void) -> Result<ComPtr, String> {
    if hr < 0 {
        unsafe { release(raw) };
        return Err(format!("{name} failed: 0x{:08x}", hr as u32));
    }
    ComPtr::new(raw).ok_or_else(|| "Direct3D returned a null interface".into())
}
