//! Shared dynamic library loading helpers for Linux crates (internal).
use std::ffi::{c_char, c_int, c_void, CString};

pub const RTLD_LAZY: c_int = 1;
pub const RTLD_NOW: c_int = 2;

extern "C" {
    pub fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
    pub fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

pub fn open(name: &str, flags: c_int) -> Option<*mut c_void> {
    let name = CString::new(name).ok()?;
    let handle = unsafe { dlopen(name.as_ptr(), flags) };
    (!handle.is_null()).then_some(handle)
}

pub fn open_first(names: &[&str], flags: c_int) -> Option<*mut c_void> {
    names.iter().find_map(|name| open(name, flags))
}

pub unsafe fn sym<T: Copy>(handle: *mut c_void, name: &str) -> Result<T, String> {
    let cname = CString::new(name).unwrap();
    let ptr = dlsym(handle, cname.as_ptr());
    if ptr.is_null() {
        return Err(format!("missing symbol {name}"));
    }
    Ok(std::mem::transmute_copy(&ptr))
}
