//! Shared raw COM & UTF-16 helpers for Windows plugin crates (internal).
use std::ffi::c_void;
use std::ptr::null_mut;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

impl Guid {
    pub const fn new(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> Self {
        Self { data1, data2, data3, data4 }
    }
}

pub const IID_IUNKNOWN: Guid = Guid::new(0x0000_0000, 0x0000, 0x0000, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);

#[inline]
pub unsafe fn method<F: Copy>(object: *mut c_void, slot: usize) -> F {
    let table = *(object as *mut *const *const c_void);
    std::mem::transmute_copy(&*table.add(slot))
}

#[inline]
pub unsafe fn add_ref(object: *mut c_void) -> u32 {
    let f: unsafe extern "system" fn(*mut c_void) -> u32 = method(object, 1);
    f(object)
}

#[inline]
pub unsafe fn release(object: *mut c_void) {
    if !object.is_null() {
        let f: unsafe extern "system" fn(*mut c_void) -> u32 = method(object, 2);
        f(object);
    }
}

pub struct ComPtr(*mut c_void);

impl ComPtr {
    #[inline]
    pub fn new(raw: *mut c_void) -> Option<Self> {
        (!raw.is_null()).then_some(Self(raw))
    }

    #[inline]
    pub fn empty() -> Self {
        Self(null_mut())
    }

    #[inline]
    pub unsafe fn retain(raw: *mut c_void) -> Option<Self> {
        if raw.is_null() {
            return None;
        }
        add_ref(raw);
        Some(Self(raw))
    }

    #[inline]
    pub fn as_ptr(&self) -> *mut c_void {
        self.0
    }

    #[inline]
    pub fn is_null(&self) -> bool {
        self.0.is_null()
    }

    #[inline]
    pub fn clone_ref(&self) -> Self {
        if !self.0.is_null() {
            unsafe { add_ref(self.0) };
        }
        Self(self.0)
    }

    pub unsafe fn query(&self, iid: &Guid) -> Option<Self> {
        if self.0.is_null() {
            return None;
        }
        let mut out = null_mut();
        let qi: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32 = method(self.0, 0);
        if qi(self.0, iid, &mut out) >= 0 { Self::new(out) } else { None }
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        unsafe { release(self.0) };
    }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub unsafe fn from_wide(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0;
    while *ptr.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
}
