//! What the desktop shows and says for the app outside its windows: a mark on the taskbar entry
//! and announcements to screen readers.

use std::ffi::c_void;

use super::super::Badge;
use super::uia::{provider, release, uia};
use super::{handle, CoCreateInstance, CLSCTX_INPROC_SERVER, HWND};
use crate::com::{method, wide, ComPtr, Guid};

#[repr(C)]
struct IconInfo {
    icon: i32,
    x: u32,
    y: u32,
    mask: isize,
    color: isize,
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateBitmap(w: i32, h: i32, planes: u32, bits: u32, data: *const c_void) -> isize;
    fn DeleteObject(object: isize) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn CreateIconIndirect(info: *const IconInfo) -> isize;
    fn DestroyIcon(icon: isize) -> i32;
}

const CLSID_TASKBAR_LIST: Guid = Guid::new(0x56FDF344, 0xFD6D, 0x11D0, [0x95, 0x8A, 0x00, 0x60, 0x97, 0xC9, 0xA0, 0x90]);
const IID_ITASKBAR_LIST3: Guid = Guid::new(0xEA1AFB91, 0x9E28, 0x4B86, [0x90, 0xE9, 0x9E, 0x9F, 0x8A, 0x5E, 0xEF, 0xAF]);

unsafe fn icon(px: &[u32], side: i32) -> isize {
    // Straight alpha, as icons have it.
    let bgra: Vec<u32> = px.iter().map(|&p| {
        let a = p >> 24;
        let up = |c: u32| if a == 0 { 0 } else { ((c & 0xFF) * 255 / a).min(255) };
        a << 24 | up(p >> 16) << 16 | up(p >> 8) << 8 | up(p)
    }).collect();
    let blank = vec![0u8; (side * side / 8) as usize];
    let color = CreateBitmap(side, side, 1, 32, bgra.as_ptr().cast());
    let mask = CreateBitmap(side, side, 1, 1, blank.as_ptr().cast());
    let icon = CreateIconIndirect(&IconInfo { icon: 1, x: 0, y: 0, mask, color });
    DeleteObject(color);
    DeleteObject(mask);
    icon
}

/// Puts a small round mark with a short text over the taskbar entry of every window of the app,
/// or takes it away.
pub fn set_badge(badge: Option<Badge<'_>>) {
    let windows = super::windows::all_windows();
    if windows.is_empty() {
        return;
    }
    unsafe {
        let mut raw = std::ptr::null_mut();
        if CoCreateInstance(&CLSID_TASKBAR_LIST, std::ptr::null_mut(), CLSCTX_INPROC_SERVER, &IID_ITASKBAR_LIST3, &mut raw) < 0 {
            return;
        }
        let Some(list) = ComPtr::new(raw) else { return };
        let init: unsafe extern "system" fn(*mut c_void) -> i32 = method(list.as_ptr(), 3);
        if init(list.as_ptr()) < 0 {
            return;
        }
        let mark = badge.as_ref().map_or(0, |badge| icon(&super::super::badge_pixels(badge), super::super::BADGE_SIDE));
        let says = wide(badge.map_or("", |badge| badge.description));
        let set: unsafe extern "system" fn(*mut c_void, HWND, isize, *const u16) -> i32 = method(list.as_ptr(), 18);
        for hwnd in windows {
            set(list.as_ptr(), hwnd, mark, says.as_ptr());
        }
        if mark != 0 {
            DestroyIcon(mark);
        }
    }
}

/// Has a screen reader say `text` (an ARIA live region): after what it is saying when `polite`,
/// else before anything that waits. Nothing is loaded or done while none is running.
pub fn announce(text: &str, polite: bool) {
    const OTHER: i32 = 4;
    const IMPORTANT_MOST_RECENT: i32 = 1;
    const ALL: i32 = 2;
    let hwnd = handle();
    if hwnd == 0 || text.trim().is_empty() || !reader_running() {
        return;
    }
    let Some(uia) = uia() else { return };
    unsafe {
        if (uia.listening)() == 0 {
            return;
        }
        let made = provider(uia, hwnd, 0);
        let says = (uia.text)(wide(text).as_ptr());
        let kind = (uia.text)(wide(if polite { "polite" } else { "assertive" }).as_ptr());
        (uia.notify)(made.cast(), OTHER, if polite { ALL } else { IMPORTANT_MOST_RECENT }, says, kind);
        (uia.free)(says);
        (uia.free)(kind);
        release::<0>(made.cast());
    }
}

/// Whether anything that reads the screen could be listening: `uiautomationcore.dll` is only in
/// the process once a client asked a window of it for its elements.
fn reader_running() -> bool {
    let mut on = 0i32;
    const SPI_GETSCREENREADER: u32 = 0x46;
    unsafe {
        super::SystemParametersInfoW(SPI_GETSCREENREADER, 0, (&mut on as *mut i32).cast(), 0);
        on != 0 || super::GetModuleHandleW(wide("uiautomationcore.dll").as_ptr()) != 0
    }
}
