//! Minimal dynamic `libdbus-1.so.3` loader and message helpers for Linux desktop integration.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::OnceLock;

pub(crate) const BUS_SESSION: c_int = 0;

pub(crate) const MSG_METHOD_CALL: c_int = 1;
pub(crate) const MSG_SIGNAL: c_int = 4;

pub(crate) const TYPE_BYTE: c_int = b'y' as c_int;
pub(crate) const TYPE_BOOLEAN: c_int = b'b' as c_int;
pub(crate) const TYPE_INT32: c_int = b'i' as c_int;
pub(crate) const TYPE_UINT32: c_int = b'u' as c_int;
pub(crate) const TYPE_INT64: c_int = b'x' as c_int;
pub(crate) const TYPE_DOUBLE: c_int = b'd' as c_int;
pub(crate) const TYPE_STRING: c_int = b's' as c_int;
pub(crate) const TYPE_OBJECT_PATH: c_int = b'o' as c_int;
pub(crate) const TYPE_ARRAY: c_int = b'a' as c_int;
pub(crate) const TYPE_VARIANT: c_int = b'v' as c_int;
pub(crate) const TYPE_STRUCT: c_int = b'r' as c_int;
pub(crate) const TYPE_DICT_ENTRY: c_int = b'e' as c_int;

#[repr(C)]
pub(crate) struct RawError([usize; 8]);

#[repr(C)]
pub(crate) struct RawIter([usize; 16]);

pub(crate) struct Dbus {
    error_init: unsafe extern "C" fn(*mut RawError),
    error_free: unsafe extern "C" fn(*mut RawError),
    error_is_set: unsafe extern "C" fn(*const RawError) -> u32,
    bus_get_private: unsafe extern "C" fn(c_int, *mut RawError) -> *mut c_void,
    connection_open_private: unsafe extern "C" fn(*const c_char, *mut RawError) -> *mut c_void,
    bus_register: unsafe extern "C" fn(*mut c_void, *mut RawError) -> u32,
    bus_get_unique_name: unsafe extern "C" fn(*mut c_void) -> *const c_char,
    bus_add_match: unsafe extern "C" fn(*mut c_void, *const c_char, *mut RawError),
    set_exit_on_disconnect: unsafe extern "C" fn(*mut c_void, u32),
    connection_close: unsafe extern "C" fn(*mut c_void),
    connection_unref: unsafe extern "C" fn(*mut c_void),
    connection_flush: unsafe extern "C" fn(*mut c_void),
    connection_send: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut u32) -> u32,
    send_with_reply_and_block: unsafe extern "C" fn(*mut c_void, *mut c_void, c_int, *mut RawError) -> *mut c_void,
    read_write: unsafe extern "C" fn(*mut c_void, c_int) -> u32,
    pop_message: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    get_unix_fd: unsafe extern "C" fn(*mut c_void, *mut c_int) -> u32,
    new_method_call: unsafe extern "C" fn(*const c_char, *const c_char, *const c_char, *const c_char) -> *mut c_void,
    new_method_return: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    new_error: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> *mut c_void,
    new_signal: unsafe extern "C" fn(*const c_char, *const c_char, *const c_char) -> *mut c_void,
    message_unref: unsafe extern "C" fn(*mut c_void),
    message_get_type: unsafe extern "C" fn(*mut c_void) -> c_int,
    message_get_path: unsafe extern "C" fn(*mut c_void) -> *const c_char,
    message_get_interface: unsafe extern "C" fn(*mut c_void) -> *const c_char,
    message_get_member: unsafe extern "C" fn(*mut c_void) -> *const c_char,
    iter_init: unsafe extern "C" fn(*mut c_void, *mut RawIter) -> u32,
    iter_init_append: unsafe extern "C" fn(*mut c_void, *mut RawIter),
    iter_get_arg_type: unsafe extern "C" fn(*mut RawIter) -> c_int,
    iter_next: unsafe extern "C" fn(*mut RawIter) -> u32,
    iter_recurse: unsafe extern "C" fn(*mut RawIter, *mut RawIter),
    iter_get_basic: unsafe extern "C" fn(*mut RawIter, *mut c_void),
    iter_append_basic: unsafe extern "C" fn(*mut RawIter, c_int, *const c_void) -> u32,
    iter_open_container: unsafe extern "C" fn(*mut RawIter, c_int, *const c_char, *mut RawIter) -> u32,
    iter_close_container: unsafe extern "C" fn(*mut RawIter, *mut RawIter) -> u32,
    iter_append_fixed_array: unsafe extern "C" fn(*mut RawIter, c_int, *const c_void, c_int) -> u32,
}

unsafe impl Send for Dbus {}
unsafe impl Sync for Dbus {}

static DBUS_LIB: OnceLock<Option<Dbus>> = OnceLock::new();

pub(crate) fn lib() -> Option<&'static Dbus> {
    DBUS_LIB
        .get_or_init(|| unsafe {
            let h = crate::dl::open("libdbus-1.so.3", crate::dl::RTLD_LAZY)?;
            macro_rules! sym { ($n:literal) => { crate::dl::sym(h, $n).ok()? }; }
            let threads_init: unsafe extern "C" fn() -> u32 = sym!("dbus_threads_init_default");
            threads_init();
            Some(Dbus {
                error_init: sym!("dbus_error_init"),
                error_free: sym!("dbus_error_free"),
                error_is_set: sym!("dbus_error_is_set"),
                bus_get_private: sym!("dbus_bus_get_private"),
                connection_open_private: sym!("dbus_connection_open_private"),
                bus_register: sym!("dbus_bus_register"),
                bus_get_unique_name: sym!("dbus_bus_get_unique_name"),
                bus_add_match: sym!("dbus_bus_add_match"),
                set_exit_on_disconnect: sym!("dbus_connection_set_exit_on_disconnect"),
                connection_close: sym!("dbus_connection_close"),
                connection_unref: sym!("dbus_connection_unref"),
                connection_flush: sym!("dbus_connection_flush"),
                connection_send: sym!("dbus_connection_send"),
                send_with_reply_and_block: sym!("dbus_connection_send_with_reply_and_block"),
                read_write: sym!("dbus_connection_read_write"),
                pop_message: sym!("dbus_connection_pop_message"),
                get_unix_fd: sym!("dbus_connection_get_unix_fd"),
                new_method_call: sym!("dbus_message_new_method_call"),
                new_method_return: sym!("dbus_message_new_method_return"),
                new_error: sym!("dbus_message_new_error"),
                new_signal: sym!("dbus_message_new_signal"),
                message_unref: sym!("dbus_message_unref"),
                message_get_type: sym!("dbus_message_get_type"),
                message_get_path: sym!("dbus_message_get_path"),
                message_get_interface: sym!("dbus_message_get_interface"),
                message_get_member: sym!("dbus_message_get_member"),
                iter_init: sym!("dbus_message_iter_init"),
                iter_init_append: sym!("dbus_message_iter_init_append"),
                iter_get_arg_type: sym!("dbus_message_iter_get_arg_type"),
                iter_next: sym!("dbus_message_iter_next"),
                iter_recurse: sym!("dbus_message_iter_recurse"),
                iter_get_basic: sym!("dbus_message_iter_get_basic"),
                iter_append_basic: sym!("dbus_message_iter_append_basic"),
                iter_open_container: sym!("dbus_message_iter_open_container"),
                iter_close_container: sym!("dbus_message_iter_close_container"),
                iter_append_fixed_array: sym!("dbus_message_iter_append_fixed_array"),
            })
        })
        .as_ref()
}

pub(crate) struct Error {
    lib: &'static Dbus,
    raw: RawError,
}

impl Error {
    pub(crate) fn new(lib: &'static Dbus) -> Self {
        let mut raw = RawError([0; 8]);
        unsafe { (lib.error_init)(&mut raw) };
        Self { lib, raw }
    }

    pub(crate) fn is_set(&self) -> bool {
        unsafe { (self.lib.error_is_set)(&self.raw) != 0 }
    }
}

impl Drop for Error {
    fn drop(&mut self) {
        unsafe { (self.lib.error_free)(&mut self.raw) };
    }
}

pub(crate) struct Conn {
    lib: &'static Dbus,
    raw: *mut c_void,
}

impl Conn {
    pub(crate) fn session() -> Option<Self> {
        let lib = lib()?;
        let mut err = Error::new(lib);
        let raw = unsafe { (lib.bus_get_private)(BUS_SESSION, &mut err.raw) };
        if raw.is_null() || err.is_set() {
            if !raw.is_null() {
                unsafe {
                    (lib.connection_close)(raw);
                    (lib.connection_unref)(raw);
                }
            }
            return None;
        }
        unsafe { (lib.set_exit_on_disconnect)(raw, 0) };
        Some(Self { lib, raw })
    }

    pub(crate) fn open_bus(address: &str) -> Option<Self> {
        let lib = lib()?;
        let addr = CString::new(address).ok()?;
        let mut err = Error::new(lib);
        let raw = unsafe { (lib.connection_open_private)(addr.as_ptr(), &mut err.raw) };
        if raw.is_null() || err.is_set() {
            if !raw.is_null() {
                unsafe {
                    (lib.connection_close)(raw);
                    (lib.connection_unref)(raw);
                }
            }
            return None;
        }
        unsafe { (lib.set_exit_on_disconnect)(raw, 0) };
        let conn = Self { lib, raw };
        let mut reg_err = Error::new(lib);
        if unsafe { (lib.bus_register)(conn.raw, &mut reg_err.raw) } == 0 || reg_err.is_set() {
            return None;
        }
        Some(conn)
    }

    pub(crate) fn unix_fd(&self) -> Option<c_int> {
        let mut fd: c_int = -1;
        let ok = unsafe { (self.lib.get_unix_fd)(self.raw, &mut fd) };
        (ok != 0 && fd >= 0).then_some(fd)
    }

    pub(crate) fn unique_name(&self) -> Option<String> {
        let ptr = unsafe { (self.lib.bus_get_unique_name)(self.raw) };
        (!ptr.is_null()).then(|| unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() })
    }

    pub(crate) fn add_match(&self, rule: &str) -> bool {
        let Ok(cstr) = CString::new(rule) else { return false };
        let mut err = Error::new(self.lib);
        unsafe { (self.lib.bus_add_match)(self.raw, cstr.as_ptr(), &mut err.raw) };
        !err.is_set()
    }

    pub(crate) fn send(&self, msg: &Msg) -> bool {
        unsafe { (self.lib.connection_send)(self.raw, msg.raw, std::ptr::null_mut()) != 0 }
    }

    pub(crate) fn flush(&self) {
        unsafe { (self.lib.connection_flush)(self.raw) };
    }

    pub(crate) fn call(&self, msg: &Msg, timeout_ms: i32) -> Option<Msg> {
        let mut err = Error::new(self.lib);
        let reply = unsafe { (self.lib.send_with_reply_and_block)(self.raw, msg.raw, timeout_ms, &mut err.raw) };
        if reply.is_null() || err.is_set() {
            if !reply.is_null() {
                unsafe { (self.lib.message_unref)(reply) };
            }
            return None;
        }
        Some(Msg { lib: self.lib, raw: reply })
    }

    pub(crate) fn read_write(&self, timeout_ms: i32) -> bool {
        unsafe { (self.lib.read_write)(self.raw, timeout_ms) != 0 }
    }

    pub(crate) fn pop_message(&self) -> Option<Msg> {
        let raw = unsafe { (self.lib.pop_message)(self.raw) };
        (!raw.is_null()).then_some(Msg { lib: self.lib, raw })
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        unsafe {
            (self.lib.connection_close)(self.raw);
            (self.lib.connection_unref)(self.raw);
        }
    }
}

pub(crate) struct Msg {
    lib: &'static Dbus,
    raw: *mut c_void,
}

impl Msg {
    pub(crate) fn method_call(dest: &str, path: &str, iface: &str, method: &str) -> Option<Self> {
        let lib = lib()?;
        let (d, p, i, m) = (CString::new(dest).ok()?, CString::new(path).ok()?, CString::new(iface).ok()?, CString::new(method).ok()?);
        let raw = unsafe { (lib.new_method_call)(d.as_ptr(), p.as_ptr(), i.as_ptr(), m.as_ptr()) };
        (!raw.is_null()).then_some(Self { lib, raw })
    }

    pub(crate) fn signal(path: &str, iface: &str, name: &str) -> Option<Self> {
        let lib = lib()?;
        let (p, i, n) = (CString::new(path).ok()?, CString::new(iface).ok()?, CString::new(name).ok()?);
        let raw = unsafe { (lib.new_signal)(p.as_ptr(), i.as_ptr(), n.as_ptr()) };
        (!raw.is_null()).then_some(Self { lib, raw })
    }

    pub(crate) fn method_return(&self) -> Option<Self> {
        let raw = unsafe { (self.lib.new_method_return)(self.raw) };
        (!raw.is_null()).then_some(Self { lib: self.lib, raw })
    }

    pub(crate) fn error(&self, name: &str, text: &str) -> Option<Self> {
        let (n, t) = (CString::new(name).ok()?, CString::new(text).ok()?);
        let raw = unsafe { (self.lib.new_error)(self.raw, n.as_ptr(), t.as_ptr()) };
        (!raw.is_null()).then_some(Self { lib: self.lib, raw })
    }

    pub(crate) fn kind(&self) -> c_int {
        unsafe { (self.lib.message_get_type)(self.raw) }
    }

    pub(crate) fn path(&self) -> Option<String> {
        let ptr = unsafe { (self.lib.message_get_path)(self.raw) };
        (!ptr.is_null()).then(|| unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() })
    }

    pub(crate) fn interface(&self) -> Option<String> {
        let ptr = unsafe { (self.lib.message_get_interface)(self.raw) };
        (!ptr.is_null()).then(|| unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() })
    }

    pub(crate) fn member(&self) -> Option<String> {
        let ptr = unsafe { (self.lib.message_get_member)(self.raw) };
        (!ptr.is_null()).then(|| unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() })
    }

    pub(crate) fn write(&mut self) -> Writer {
        let mut iter = RawIter([0; 16]);
        unsafe { (self.lib.iter_init_append)(self.raw, &mut iter) };
        Writer { lib: self.lib, iter }
    }

    pub(crate) fn read(&self) -> Option<Reader> {
        let mut iter = RawIter([0; 16]);
        if unsafe { (self.lib.iter_init)(self.raw, &mut iter) } == 0 {
            return None;
        }
        Some(Reader { lib: self.lib, iter })
    }
}

impl Drop for Msg {
    fn drop(&mut self) {
        unsafe { (self.lib.message_unref)(self.raw) };
    }
}

pub(crate) struct Writer {
    lib: &'static Dbus,
    iter: RawIter,
}

impl Writer {
    pub(crate) fn str(&mut self, value: &str) {
        let Ok(cstr) = CString::new(value) else { return };
        let ptr = cstr.as_ptr();
        unsafe { (self.lib.iter_append_basic)(&mut self.iter, TYPE_STRING, (&ptr as *const *const c_char).cast()) };
    }

    pub(crate) fn object_path(&mut self, value: &str) {
        let Ok(cstr) = CString::new(value) else { return };
        let ptr = cstr.as_ptr();
        unsafe { (self.lib.iter_append_basic)(&mut self.iter, TYPE_OBJECT_PATH, (&ptr as *const *const c_char).cast()) };
    }

    pub(crate) fn bool(&mut self, value: bool) {
        let val: u32 = u32::from(value);
        unsafe { (self.lib.iter_append_basic)(&mut self.iter, TYPE_BOOLEAN, (&val as *const u32).cast()) };
    }

    pub(crate) fn i32(&mut self, value: i32) {
        unsafe { (self.lib.iter_append_basic)(&mut self.iter, TYPE_INT32, (&value as *const i32).cast()) };
    }

    pub(crate) fn u32(&mut self, value: u32) {
        unsafe { (self.lib.iter_append_basic)(&mut self.iter, TYPE_UINT32, (&value as *const u32).cast()) };
    }

    pub(crate) fn i64(&mut self, value: i64) {
        unsafe { (self.lib.iter_append_basic)(&mut self.iter, TYPE_INT64, (&value as *const i64).cast()) };
    }

    pub(crate) fn f64(&mut self, value: f64) {
        unsafe { (self.lib.iter_append_basic)(&mut self.iter, TYPE_DOUBLE, (&value as *const f64).cast()) };
    }

    pub(crate) fn u32_array(&mut self, values: &[u32]) {
        self.container(TYPE_ARRAY, Some("u"), |arr| {
            let ptr = values.as_ptr();
            unsafe {
                (arr.lib.iter_append_fixed_array)(
                    &mut arr.iter,
                    TYPE_UINT32,
                    (&ptr as *const *const u32).cast(),
                    values.len() as c_int,
                );
            }
        });
    }

    pub(crate) fn container(&mut self, kind: c_int, sig: Option<&str>, f: impl FnOnce(&mut Writer)) {
        let c_sig = sig.and_then(|s| CString::new(s).ok());
        let ptr = c_sig.as_ref().map_or(std::ptr::null(), |s| s.as_ptr());
        let mut sub = Writer { lib: self.lib, iter: RawIter([0; 16]) };
        if unsafe { (self.lib.iter_open_container)(&mut self.iter, kind, ptr, &mut sub.iter) } != 0 {
            f(&mut sub);
            unsafe { (self.lib.iter_close_container)(&mut self.iter, &mut sub.iter) };
        }
    }

    pub(crate) fn byte_array(&mut self, bytes: &[u8]) {
        self.container(TYPE_ARRAY, Some("y"), |arr| {
            let ptr = bytes.as_ptr();
            unsafe {
                (arr.lib.iter_append_fixed_array)(
                    &mut arr.iter,
                    TYPE_BYTE,
                    (&ptr as *const *const u8).cast(),
                    bytes.len() as c_int,
                );
            }
        });
    }

    pub(crate) fn dict_variant(&mut self, key: &str, sig: &str, f: impl FnOnce(&mut Writer)) {
        self.container(TYPE_DICT_ENTRY, None, |entry| {
            entry.str(key);
            entry.container(TYPE_VARIANT, Some(sig), f);
        });
    }
}

pub(crate) struct Reader {
    lib: &'static Dbus,
    iter: RawIter,
}

impl Reader {
    pub(crate) fn arg_type(&mut self) -> c_int {
        unsafe { (self.lib.iter_get_arg_type)(&mut self.iter) }
    }

    pub(crate) fn next(&mut self) -> bool {
        unsafe { (self.lib.iter_next)(&mut self.iter) != 0 }
    }

    pub(crate) fn recurse(&mut self) -> Reader {
        let mut sub = RawIter([0; 16]);
        unsafe { (self.lib.iter_recurse)(&mut self.iter, &mut sub) };
        Reader { lib: self.lib, iter: sub }
    }

    pub(crate) fn bool(&mut self) -> Option<bool> {
        if self.arg_type() != TYPE_BOOLEAN {
            return None;
        }
        let mut val = 0u32;
        unsafe { (self.lib.iter_get_basic)(&mut self.iter, (&mut val as *mut u32).cast()) };
        Some(val != 0)
    }

    pub(crate) fn i32(&mut self) -> Option<i32> {
        if self.arg_type() != TYPE_INT32 {
            return None;
        }
        let mut val = 0i32;
        unsafe { (self.lib.iter_get_basic)(&mut self.iter, (&mut val as *mut i32).cast()) };
        Some(val)
    }

    pub(crate) fn u32(&mut self) -> Option<u32> {
        if self.arg_type() != TYPE_UINT32 {
            return None;
        }
        let mut val = 0u32;
        unsafe { (self.lib.iter_get_basic)(&mut self.iter, (&mut val as *mut u32).cast()) };
        Some(val)
    }

    pub(crate) fn f64(&mut self) -> Option<f64> {
        if self.arg_type() != TYPE_DOUBLE {
            return None;
        }
        let mut val = 0.0f64;
        unsafe { (self.lib.iter_get_basic)(&mut self.iter, (&mut val as *mut f64).cast()) };
        Some(val)
    }

    pub(crate) fn string(&mut self) -> Option<String> {
        if !matches!(self.arg_type(), TYPE_STRING | TYPE_OBJECT_PATH) {
            return None;
        }
        let mut ptr: *const c_char = std::ptr::null();
        unsafe { (self.lib.iter_get_basic)(&mut self.iter, (&mut ptr as *mut *const c_char).cast()) };
        (!ptr.is_null()).then(|| unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dbus_message_round_trips_primitives_and_dicts() {
        let Some(mut msg) = Msg::signal("/org/vitreo/test", "org.vitreo.Test", "Ping") else {
            return;
        };
        {
            let mut w = msg.write();
            w.u32(42);
            w.str("hello");
            w.container(TYPE_ARRAY, Some("{sv}"), |dict| {
                dict.dict_variant("count", "u", |v| v.u32(7));
                dict.dict_variant("uris", "as", |v| {
                    v.container(TYPE_ARRAY, Some("s"), |arr| {
                        arr.str("file:///tmp/a.txt");
                    });
                });
            });
        }
        assert_eq!(msg.kind(), MSG_SIGNAL);
        assert_eq!(msg.path().as_deref(), Some("/org/vitreo/test"));
        assert_eq!(msg.interface().as_deref(), Some("org.vitreo.Test"));
        assert_eq!(msg.member().as_deref(), Some("Ping"));
        let mut r = msg.read().expect("readable message");
        assert_eq!(r.u32(), Some(42));
        assert!(r.next());
        assert_eq!(r.string().as_deref(), Some("hello"));
        assert!(r.next());
        assert_eq!(r.arg_type(), TYPE_ARRAY);
        let mut dict = r.recurse();
        let mut seen = Vec::new();
        while dict.arg_type() == TYPE_DICT_ENTRY {
            let mut entry = dict.recurse();
            let key = entry.string().unwrap();
            assert!(entry.next());
            assert_eq!(entry.arg_type(), TYPE_VARIANT);
            let mut var = entry.recurse();
            if key == "count" {
                assert_eq!(var.u32(), Some(7));
            } else if key == "uris" {
                let mut arr = var.recurse();
                assert_eq!(arr.string().as_deref(), Some("file:///tmp/a.txt"));
            }
            seen.push(key);
            if !dict.next() {
                break;
            }
        }
        assert_eq!(seen, ["count", "uris"]);
    }
}
