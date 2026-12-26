//! Raw Win32 constants, structs, and FFI declarations for the Windows host.
#![allow(non_snake_case)]

use std::os::raw::c_void;

use crate::com::Guid as GUID;

pub(super) type HWND = isize;
pub(super) type HDC = isize;
pub type HCURSOR = isize;
pub(super) type HMODULE = isize;
pub(super) type HBRUSH = isize;
pub(super) type HKEY = isize;
pub(super) type HDROP = isize;

pub(super) const WM_DESTROY: u32 = 0x0002;
pub(super) const WM_SIZE: u32 = 0x0005;
pub(super) const WM_PRINTCLIENT: u32 = 0x0318;
pub(super) const WM_ACTIVATE: u32 = 0x0006;
pub(super) const WM_KILLFOCUS: u32 = 0x0008;
pub(super) const WM_PAINT: u32 = 0x000F;
pub(super) const WM_ERASEBKGND: u32 = 0x0014;
pub(super) const WM_SETCURSOR: u32 = 0x0020;
pub(super) const WM_KEYDOWN: u32 = 0x0100;
pub(super) const WM_KEYUP: u32 = 0x0101;
pub(super) const WM_CHAR: u32 = 0x0102;
pub(super) const WM_SYSCHAR: u32 = 0x0106;
pub(super) const WM_SYSKEYDOWN: u32 = 0x0104;
pub(super) const WM_SYSKEYUP: u32 = 0x0105;
pub(super) const WM_TIMER: u32 = 0x0113;
pub(super) const WM_MOUSEMOVE: u32 = 0x0200;
pub(super) const WM_LBUTTONDOWN: u32 = 0x0201;
pub(super) const WM_LBUTTONUP: u32 = 0x0202;
pub(super) const WM_LBUTTONDBLCLK: u32 = 0x0203;
pub(super) const WM_RBUTTONDOWN: u32 = 0x0204;
pub(super) const WM_MBUTTONDOWN: u32 = 0x0207;
pub(super) const WM_MBUTTONUP: u32 = 0x0208;
pub(super) const WM_MBUTTONDBLCLK: u32 = 0x0209;
pub(super) const WM_XBUTTONDOWN: u32 = 0x020B;
pub(super) const WM_XBUTTONUP: u32 = 0x020C;
pub(super) const WM_XBUTTONDBLCLK: u32 = 0x020D;
pub(super) const WM_MOUSEWHEEL: u32 = 0x020A;
pub(super) const WM_MOUSEHWHEEL: u32 = 0x020E;
pub(super) const WM_DROPFILES: u32 = 0x0233;
pub(super) const WM_MOUSELEAVE: u32 = 0x02A3;
pub(super) const WM_ENTERSIZEMOVE: u32 = 0x0231;
pub(super) const WM_EXITSIZEMOVE: u32 = 0x0232;
pub(super) const WM_FRAME: u32 = 0x8001;
pub(super) const WM_IME_STARTCOMPOSITION: u32 = 0x010D;
pub(super) const WM_IME_COMPOSITION: u32 = 0x010F;
pub(super) const WM_SETTINGCHANGE: u32 = 0x001A;
pub(super) const WM_GETOBJECT: u32 = 0x003D;
pub(super) const HTCLIENT: i32 = 1;

pub(super) const WS_CAPTION: u32 = 0x00C0_0000;
pub(super) const WS_SYSMENU: u32 = 0x0008_0000;
pub(super) const WS_MINIMIZEBOX: u32 = 0x0002_0000;
pub(super) const CW_USEDEFAULT: i32 = 0x8000_0000u32 as i32;
pub(super) const IDC_ARROW: HCURSOR = 32512;
pub(super) const IDC_IBEAM: HCURSOR = 32513;
pub(super) const IDC_HAND: HCURSOR = 32649;
pub(super) const TME_LEAVE: u32 = 2;
pub(super) const CF_UNICODETEXT: u32 = 13;
pub(super) const LOCALE_USER_DEFAULT: u32 = 0x0400;
pub(super) const LOCALE_ITIME: u32 = 0x0000_0023;
pub(super) const HKEY_CURRENT_USER: HKEY = 0x8000_0001u32 as isize;
pub(super) const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
pub(super) const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
pub(super) const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
pub(super) const OFN_EXPLORER: u32 = 0x0008_0000;
pub(super) const BIF_RETURNONLYFSDIRS: u32 = 0x0000_0001;
pub(super) const BIF_NEWDIALOGSTYLE: u32 = 0x0000_0040;
pub(super) const SW_SHOWNORMAL: i32 = 1;
pub(super) const SW_MINIMIZE: i32 = 6;
pub(super) const SW_MAXIMIZE: i32 = 3;
pub(super) const SW_RESTORE: i32 = 9;
pub(super) const WM_NCLBUTTONDOWN: u32 = 0x00A1;
pub(super) const HTCAPTION: usize = 2;
pub(super) const SWP_NOSIZE: u32 = 0x0001;
pub(super) const SWP_NOMOVE: u32 = 0x0002;
pub(super) const SWP_NOZORDER: u32 = 0x0004;
pub(super) const SWP_NOACTIVATE: u32 = 0x0010;
pub(super) const SWP_FRAMECHANGED: u32 = 0x0020;
pub(super) const MONITOR_DEFAULTTONEAREST: u32 = 2;

pub(super) const CLSID_FILE_OPEN_DIALOG: GUID = GUID::new(0xDC1C5A9C, 0xE88A, 0x4DDE, [0xA5, 0xA1, 0x60, 0xF8, 0x2A, 0x20, 0xAE, 0xF7]);
pub(super) const CLSID_FILE_SAVE_DIALOG: GUID = GUID::new(0xC0B4E2F3, 0xBA21, 0x4773, [0x8D, 0xBA, 0x33, 0x5E, 0xC9, 0x46, 0xEB, 0x8B]);
pub(super) const IID_IFILE_OPEN_DIALOG: GUID = GUID::new(0xD57C7288, 0xD4AD, 0x4768, [0xBE, 0x02, 0x9D, 0x96, 0x95, 0x32, 0xD9, 0x60]);
pub(super) const IID_IFILE_SAVE_DIALOG: GUID = GUID::new(0x84BCCD23, 0x5FDE, 0x4CDB, [0xAE, 0xA4, 0xAF, 0x64, 0xB8, 0x3D, 0x78, 0xAB]);
pub(super) const IID_ISHELL_ITEM: GUID = GUID::new(0x43826D1E, 0xE718, 0x42EE, [0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE]);
pub(super) const CLSCTX_INPROC_SERVER: u32 = 1;
pub(super) const FOS_OVERWRITEPROMPT: u32 = 0x2;
pub(super) const FOS_PICKFOLDERS: u32 = 0x20;
pub(super) const FOS_FORCEFILESYSTEM: u32 = 0x40;
pub(super) const FOS_ALLOWMULTISELECT: u32 = 0x200;
pub(super) const FOS_FILEMUSTEXIST: u32 = 0x1000;
pub(super) const SIGDN_FILESYSPATH: u32 = 0x8005_8000;
pub(super) const CF_DIB: u32 = 8;
pub(crate) const CF_HDROP: u32 = 15;

#[repr(C)]
pub(super) struct WNDCLASSEXW {
    pub cbSize: u32,
    pub style: u32,
    pub lpfnWndProc: Option<unsafe extern "system" fn(HWND, u32, usize, isize) -> isize>,
    pub cbClsExtra: i32,
    pub cbWndExtra: i32,
    pub hInstance: HMODULE,
    pub hIcon: isize,
    pub hCursor: HCURSOR,
    pub hbrBackground: HBRUSH,
    pub lpszMenuName: *const u16,
    pub lpszClassName: *const u16,
    pub hIconSm: isize,
}

#[repr(C)]
pub(super) struct MSG {
    pub hwnd: HWND,
    pub message: u32,
    pub wParam: usize,
    pub lParam: isize,
    pub time: u32,
    pub pt: POINT,
    pub lPrivate: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct POINT {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
pub(super) struct PAINTSTRUCT {
    pub hdc: HDC,
    pub fErase: i32,
    pub rcPaint: RECT,
    pub fRestore: i32,
    pub fIncUpdate: i32,
    pub rgbReserved: [u8; 32],
}

#[repr(C)]
pub(super) struct TRACKMOUSEEVENT {
    pub cbSize: u32,
    pub dwFlags: u32,
    pub hwndTrack: HWND,
    pub dwHoverTime: u32,
}

#[repr(C)]
pub(super) struct SYSTEMTIME {
    pub year: u16,
    pub month: u16,
    pub day_of_week: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub ms: u16,
}

#[repr(C)]
pub(super) struct FILETIME {
    pub low: u32,
    pub high: u32,
}

#[repr(C)]
pub(super) struct OPENFILENAMEW {
    pub lStructSize: u32,
    pub hwndOwner: HWND,
    pub hInstance: isize,
    pub lpstrFilter: *const u16,
    pub lpstrCustomFilter: *mut u16,
    pub nMaxCustFilter: u32,
    pub nFilterIndex: u32,
    pub lpstrFile: *mut u16,
    pub nMaxFile: u32,
    pub lpstrFileTitle: *mut u16,
    pub nMaxFileTitle: u32,
    pub lpstrInitialDir: *const u16,
    pub lpstrTitle: *const u16,
    pub Flags: u32,
    pub nFileOffset: u16,
    pub nFileExtension: u16,
    pub lpstrDefExt: *const u16,
    pub lCustData: isize,
    pub lpfnHook: usize,
    pub lpTemplateName: *const u16,
    pub pvReserved: *mut c_void,
    pub dwReserved: u32,
    pub FlagsEx: u32,
}

#[repr(C)]
pub(super) struct BROWSEINFOW {
    pub hwndOwner: HWND,
    pub pidlRoot: *const c_void,
    pub pszDisplayName: *mut u16,
    pub lpszTitle: *const u16,
    pub ulFlags: u32,
    pub lpfn: usize,
    pub lParam: isize,
    pub iImage: i32,
}

#[repr(C)]
pub(super) struct FLASHWINFO {
    pub cbSize: u32,
    pub hwnd: HWND,
    pub dwFlags: u32,
    pub uCount: u32,
    pub dwTimeout: u32,
}

#[repr(C)]
pub(super) struct FilterSpec {
    pub name: *const u16,
    pub spec: *const u16,
}

#[repr(C)]
pub(crate) struct FORMATETC {
    pub cf: u16,
    pub ptd: *mut c_void,
    pub aspect: u32,
    pub lindex: i32,
    pub tymed: u32,
}

#[repr(C)]
pub(crate) struct STGMEDIUM {
    pub tymed: u32,
    pub handle: isize,
    pub release: *mut c_void,
}

#[repr(C, packed)]
pub(super) struct DwmTiming {
    pub cbSize: u32,
    pub rateRefresh: [u32; 2],
    pub qpcRefreshPeriod: u64,
    pub rateCompose: [u32; 2],
    pub qpcVBlank: u64,
    pub cRefresh: u64,
    pub cDXRefresh: u32,
    pub qpcCompose: u64,
    pub cFrame: u64,
    pub cDXPresent: u32,
    pub cRefreshFrame: u64,
    pub cFrameSubmitted: u64,
    pub cDXPresentSubmitted: u32,
    pub cFrameConfirmed: u64,
    pub cDXPresentConfirmed: u32,
    pub cRefreshConfirmed: u64,
    pub cDXRefreshConfirmed: u32,
    pub cFramesLate: u64,
    pub cFramesOutstanding: u32,
    pub cFrameDisplayed: u64,
    pub qpcFrameDisplayed: u64,
    pub cRefreshFrameDisplayed: u64,
    pub cFrameComplete: u64,
    pub qpcFrameComplete: u64,
    pub cFramePending: u64,
    pub qpcFramePending: u64,
    pub cFramesDisplayed: u64,
    pub cFramesComplete: u64,
    pub cFramesPending: u64,
    pub cFramesAvailable: u64,
    pub cFramesDropped: u64,
    pub cFramesMissed: u64,
    pub cRefreshNextDisplayed: u64,
    pub cRefreshNextPresented: u64,
    pub cRefreshesDisplayed: u64,
    pub cRefreshesPresented: u64,
    pub cRefreshStarted: u64,
    pub cPixelsReceived: u64,
    pub cPixelsDrawn: u64,
    pub cBuffersEmpty: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct MARGINS {
    pub left: i32,
    pub right: i32,
    pub top: i32,
    pub bottom: i32,
}

#[repr(C)]
pub(super) struct MONITORINFO {
    pub cbSize: u32,
    pub rcMonitor: RECT,
    pub rcWork: RECT,
    pub dwFlags: u32,
}

#[repr(C)]
pub(super) struct NCCALCSIZE_PARAMS {
    pub rgrc: [RECT; 3],
    pub lppos: *mut c_void,
}

#[repr(C)]
pub(super) struct CompositionForm {
    pub style: u32,
    pub at: POINT,
    pub area: RECT,
}

#[repr(C)]
pub(super) struct CandidateForm {
    pub index: u32,
    pub style: u32,
    pub at: POINT,
    pub area: RECT,
}

#[link(name = "user32")]
extern "system" {
    pub(super) fn RegisterClassExW(lpwcx: *const WNDCLASSEXW) -> u16;
    pub(super) fn CreateWindowExW(
        dwExStyle: u32,
        lpClassName: *const u16,
        lpWindowName: *const u16,
        dwStyle: u32,
        x: i32,
        y: i32,
        nWidth: i32,
        nHeight: i32,
        hWndParent: HWND,
        hMenu: isize,
        hInstance: HMODULE,
        lpParam: *mut c_void,
    ) -> HWND;
    pub(super) fn DefWindowProcW(hwnd: HWND, msg: u32, wParam: usize, lParam: isize) -> isize;
    pub(super) fn PeekMessageW(msg: *mut MSG, hwnd: HWND, min: u32, max: u32, remove: u32) -> i32;
    pub(super) fn PostMessageW(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> i32;
    pub(super) fn MsgWaitForMultipleObjectsEx(count: u32, handles: *const isize, ms: u32, mask: u32, flags: u32) -> u32;
    pub(super) fn SystemParametersInfoW(action: u32, param: u32, value: *mut c_void, flags: u32) -> i32;
    pub(super) fn TranslateMessage(lpMsg: *const MSG) -> i32;
    pub(super) fn DispatchMessageW(lpMsg: *const MSG) -> isize;
    pub(super) fn PostQuitMessage(nCode: i32);
    pub(super) fn BeginPaint(hwnd: HWND, lpPaint: *mut PAINTSTRUCT) -> HDC;
    pub(super) fn EndPaint(hwnd: HWND, lpPaint: *const PAINTSTRUCT) -> i32;
    pub(super) fn LoadCursorW(hInstance: HMODULE, lpCursorName: HCURSOR) -> HCURSOR;
    pub(super) fn SetCursor(hCursor: HCURSOR) -> HCURSOR;
    pub(super) fn GetCursor() -> HCURSOR;
    pub(super) fn SetCapture(hwnd: HWND) -> HWND;
    pub(super) fn GetDoubleClickTime() -> u32;
    pub(super) fn GetFocus() -> HWND;
    pub(super) fn SetFocus(hwnd: HWND) -> HWND;
    pub(super) fn IsChild(parent: HWND, child: HWND) -> i32;
    pub(super) fn ReleaseCapture() -> i32;
    pub(super) fn TrackMouseEvent(lpEventTrack: *mut TRACKMOUSEEVENT) -> i32;
    pub(super) fn GetCursorPos(at: *mut POINT) -> i32;
    pub(super) fn WindowFromPoint(at: POINT) -> HWND;
    pub(super) fn SetWindowTextW(hwnd: HWND, lpString: *const u16) -> i32;
    pub(super) fn GetModuleHandleW(lpModuleName: *const u16) -> HMODULE;
    pub(super) fn AdjustWindowRect(lpRect: *mut RECT, dwStyle: u32, bMenu: i32) -> i32;
    pub(super) fn GetDC(hwnd: HWND) -> HDC;
    pub(super) fn GetClientRect(hwnd: HWND, rect: *mut RECT) -> i32;
    pub(super) fn DestroyWindow(hwnd: HWND) -> i32;
    pub(super) fn ReleaseDC(hwnd: HWND, hdc: HDC) -> i32;
    pub(super) fn SetTimer(hwnd: HWND, id: usize, elapse: u32, proc: Option<unsafe extern "system" fn(HWND, u32, usize, u32)>) -> usize;
    pub(super) fn KillTimer(hwnd: HWND, id: usize) -> i32;
    pub(super) fn OpenClipboard(hwnd: HWND) -> i32;
    pub(super) fn CloseClipboard() -> i32;
    pub(super) fn EmptyClipboard() -> i32;
    pub(super) fn SetClipboardData(format: u32, h: isize) -> isize;
    pub(super) fn RegisterClipboardFormatW(name: *const u16) -> u32;
    pub(super) fn GetClipboardData(format: u32) -> isize;
    pub(super) fn IsClipboardFormatAvailable(format: u32) -> i32;
    pub(super) fn GetKeyState(vk: i32) -> i16;
    pub(super) fn MapVirtualKeyW(code: u32, kind: u32) -> u32;
    pub(super) fn GetKeyboardLayout(thread: u32) -> isize;
    pub(super) fn ToUnicodeEx(vk: u32, scan: u32, state: *const u8, out: *mut u16, size: i32, flags: u32, layout: isize) -> i32;
    pub(super) fn ScreenToClient(hwnd: HWND, lppoint: *mut POINT) -> i32;
    #[link_name = "GetUserDefaultLocaleName"]
    pub(super) fn GetUserDefaultLocaleName(lpLocaleName: *mut u16, cchLocaleName: i32) -> i32;
    pub(super) fn GetLocaleInfoW(locale: u32, lc_type: u32, buf: *mut u16, cch: i32) -> i32;
    pub(super) fn FlashWindowEx(info: *const FLASHWINFO) -> i32;
    pub(super) fn IsIconic(hwnd: HWND) -> i32;
    pub(super) fn SetForegroundWindow(hwnd: HWND) -> i32;
    pub(super) fn AllowSetForegroundWindow(process: u32) -> i32;
    pub(super) fn GetForegroundWindow() -> HWND;
    pub(super) fn SendMessageW(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize;
    pub(super) fn SetWindowPos(hwnd: HWND, after: HWND, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
    pub(super) fn IsZoomed(hwnd: HWND) -> i32;
    pub(super) fn MonitorFromWindow(hwnd: HWND, flags: u32) -> isize;
    pub(super) fn GetMonitorInfoW(monitor: isize, info: *mut MONITORINFO) -> i32;
    pub(super) fn ShowWindow(hwnd: HWND, show: i32) -> i32;
    pub(super) fn GetWindowRect(hwnd: HWND, rect: *mut RECT) -> i32;
}

#[link(name = "gdi32")]
extern "system" {
    pub(super) fn GetDeviceCaps(hdc: HDC, index: i32) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    pub(super) fn QueryPerformanceCounter(value: *mut i64) -> i32;
    pub(super) fn QueryPerformanceFrequency(value: *mut i64) -> i32;
    pub(super) fn GlobalLock(h: isize) -> *mut c_void;
    pub(super) fn GlobalUnlock(h: isize) -> i32;
    pub(super) fn GlobalAlloc(flags: u32, bytes: usize) -> isize;
    pub(super) fn GlobalSize(h: isize) -> usize;
    pub(super) fn Beep(freq: u32, dur: u32) -> i32;
    pub(super) fn FileTimeToLocalFileTime(ft: *const FILETIME, out: *mut FILETIME) -> i32;
    pub(super) fn FileTimeToSystemTime(ft: *const FILETIME, out: *mut SYSTEMTIME) -> i32;
    pub(super) fn GetDateFormatW(locale: u32, flags: u32, date: *const SYSTEMTIME, format: *const u16, buf: *mut u16, cch: i32) -> i32;
    pub(super) fn CreateWaitableTimerExW(attributes: *const c_void, name: *const u16, flags: u32, access: u32) -> isize;
    pub(super) fn SetWaitableTimer(timer: isize, due: *const i64, period: i32, routine: *const c_void, context: *const c_void, resume: i32) -> i32;
    pub(super) fn CloseHandle(handle: isize) -> i32;
}

#[link(name = "ole32")]
extern "system" {
    pub(super) fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
    pub(super) fn CoUninitialize();
    pub(super) fn CoTaskMemFree(pv: *mut c_void);
    pub(super) fn CoCreateInstance(clsid: *const GUID, outer: *mut c_void, context: u32, iid: *const GUID, out: *mut *mut c_void) -> i32;
    pub(super) fn OleInitialize(reserved: *mut c_void) -> i32;
    pub(super) fn OleUninitialize();
    pub(super) fn RegisterDragDrop(hwnd: HWND, target: *mut c_void) -> i32;
    pub(super) fn RevokeDragDrop(hwnd: HWND) -> i32;
    pub(super) fn ReleaseStgMedium(medium: *mut STGMEDIUM);
}

#[link(name = "shell32")]
extern "system" {
    pub(super) fn ShellExecuteW(hwnd: HWND, op: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: i32) -> isize;
    pub(super) fn SHBrowseForFolderW(lpbi: *mut BROWSEINFOW) -> *mut c_void;
    pub(super) fn SHGetPathFromIDListW(pidl: *const c_void, pszPath: *mut u16) -> i32;
    pub(super) fn DragAcceptFiles(hwnd: HWND, fAccept: i32);
    pub(super) fn DragQueryFileW(hDrop: HDROP, iFile: u32, lpszFile: *mut u16, cch: u32) -> u32;
    pub(super) fn DragQueryPoint(hDrop: HDROP, point: *mut POINT) -> i32;
    pub(super) fn DragFinish(hDrop: HDROP);
    pub(super) fn SHCreateItemFromParsingName(path: *const u16, ctx: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> i32;
}

#[link(name = "comdlg32")]
extern "system" {
    pub(super) fn GetOpenFileNameW(ofn: *mut OPENFILENAMEW) -> i32;
}

#[link(name = "advapi32")]
extern "system" {
    pub(super) fn RegGetValueW(hkey: HKEY, subkey: *const u16, value: *const u16, flags: u32, typ: *mut u32, data: *mut c_void, len: *mut u32) -> i32;
}

#[link(name = "dwmapi")]
extern "system" {
    pub(super) fn DwmGetCompositionTimingInfo(hwnd: HWND, timing: *mut DwmTiming) -> i32;
    pub(super) fn DwmExtendFrameIntoClientArea(hwnd: HWND, margins: *const MARGINS) -> i32;
    pub(super) fn DwmSetWindowAttribute(hwnd: HWND, attr: u32, val: *const c_void, size: u32) -> i32;
}

#[link(name = "imm32")]
extern "system" {
    pub(super) fn ImmGetContext(hwnd: HWND) -> isize;
    pub(super) fn ImmReleaseContext(hwnd: HWND, context: isize) -> i32;
    pub(super) fn ImmSetCompositionWindow(context: isize, form: *const CompositionForm) -> i32;
    pub(super) fn ImmSetCandidateWindow(context: isize, form: *const CandidateForm) -> i32;
}
