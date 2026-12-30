/// Configuration for one window. Sizes describe the content area.
#[derive(Clone, Debug)]
pub struct Window {
    pub title: String,
    pub size: [u32; 2],
    pub decorations: bool,
    pub custom_titlebar: bool,
    pub resizable: bool,
    pub min_size: Option<[u32; 2]>,
    pub max_size: Option<[u32; 2]>,
    /// See [`Window::companion`].
    pub companion: bool,
    /// See [`Window::control`].
    pub control: Option<WindowControl>,
}

/// A hold on a window from the rest of the app, which may be in another window.
#[derive(Clone, Default)]
pub struct WindowControl(pub(crate) std::rc::Rc<Control>);

#[derive(Default)]
pub(crate) struct Control {
    /// The native window; 0 before it is made and once it is gone.
    pub handle: std::cell::Cell<isize>,
    pub aspect: std::cell::Cell<Option<f32>>,
    /// Closed before it was made.
    pub cancelled: std::cell::Cell<bool>,
    pub on_close: std::cell::RefCell<Option<Box<dyn FnOnce()>>>,
}

impl std::fmt::Debug for WindowControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "WindowControl({:#x})", self.0.handle.get())
    }
}

impl WindowControl {
    /// Told once the window is gone, whoever closed it.
    pub fn on_close(&self, f: impl FnOnce() + 'static) {
        *self.0.on_close.borrow_mut() = Some(Box::new(f));
    }
}

#[cfg(any(target_os = "windows", target_os = "linux", target_arch = "wasm32"))]
impl WindowControl {
    pub fn close(&self) {
        if self.0.handle.get() == 0 {
            self.0.cancelled.set(true);
        } else {
            crate::win::close_window(self.0.handle.get());
        }
    }

    /// Keeps the content's width to its height at `aspect` while the window is resized, and
    /// gives it that shape now with about the area it has. Windows only.
    pub fn set_aspect(&self, aspect: f32) {
        if aspect.is_finite() && aspect > 0.0 && self.0.aspect.replace(Some(aspect)) != Some(aspect) {
            crate::win::fit_window(self.0.handle.get(), aspect);
        }
    }
}

#[cfg_attr(not(any(target_os = "windows", target_os = "linux")), allow(dead_code))]
pub(crate) fn same_area(now: [u32; 2], aspect: f32, min: [u32; 2]) -> [u32; 2] {
    let width = (now[0].max(1) as f32 * now[1].max(1) as f32 * aspect).sqrt();
    let height = width / aspect;
    let scale = (min[0] as f32 / width).max(min[1] as f32 / height).max(1.0);
    [(width * scale).round() as u32, (height * scale).round() as u32]
}

#[cfg(test)]
mod tests {
    use super::same_area;

    #[test]
    fn a_new_aspect_keeps_the_area_and_the_least_size() {
        assert_eq!(same_area([480, 320], 1.5, [240, 160]), [480, 320]);
        assert_eq!(same_area([400, 400], 4.0, [240, 160]), [800, 200]);
        assert_eq!(same_area([240, 160], 0.5, [240, 160]), [240, 480]);
    }
}

impl Default for Window {
    fn default() -> Self {
        Self {
            title: String::new(),
            size: [800, 600],
            decorations: true,
            custom_titlebar: false,
            resizable: true,
            min_size: None,
            max_size: None,
            companion: false,
            control: None,
        }
    }
}

impl Window {
    pub fn new(title: impl Into<String>, size: [u32; 2]) -> Self {
        Self {
            title: title.into(),
            size,
            ..Self::default()
        }
    }

    pub fn decorations(mut self, enabled: bool) -> Self {
        self.decorations = enabled;
        self
    }

    /// Extends client area into the titlebar on Windows so the app draws its own chrome
    /// while keeping native snap, shadow, resize borders, and rounded corners.
    pub fn custom_titlebar(mut self, enabled: bool) -> Self {
        self.custom_titlebar = enabled;
        self
    }

    pub fn resizable(mut self, enabled: bool) -> Self {
        self.resizable = enabled;
        self
    }

    pub fn min_size(mut self, size: [u32; 2]) -> Self {
        self.min_size = Some(size);
        self
    }

    /// A small window beside the app's own: it stays over other windows, has no button in the
    /// taskbar, does not take the keyboard when it opens, and goes when the last ordinary
    /// window does. Windows only; elsewhere it is an ordinary window.
    pub fn companion(mut self, enabled: bool) -> Self {
        self.companion = enabled;
        self
    }

    /// Lets the holder of `control` close and shape the window.
    pub fn control(mut self, control: &WindowControl) -> Self {
        self.control = Some(control.clone());
        self
    }

    pub fn max_size(mut self, size: [u32; 2]) -> Self {
        self.max_size = Some(size);
        self
    }
}

#[cfg(any(target_os = "windows", target_os = "linux", target_arch = "wasm32"))]
pub(crate) use scoped::*;

#[cfg(any(target_os = "windows", target_os = "linux", target_arch = "wasm32"))]
mod scoped {
    use std::cell::{Cell, RefCell};
    use std::rc::{Rc, Weak};

    #[derive(Default)]
    pub(crate) struct State {
        pub engine: crate::engine::WindowState,
        pub input: crate::element::WindowState,
        pub motion: crate::motion::WindowState,
        pub look: crate::look::WindowState,
        pub widget: crate::widget::WindowState,
        pub host: crate::win::WindowState,
        pub external: crate::win::external::WindowState,
        pub record: crate::render::record::WindowState,
        pub select: crate::select::WindowState,
        pub dnd: crate::dnd::WindowState,
        pub popup: crate::popup::WindowState,
        pub watch: crate::watch::WindowState,
        #[cfg(any(windows, target_os = "linux"))]
        pub access: crate::win::AccessState,
    }

    thread_local! {
        // The window whose state is in scope. `enter` borrows the `Rc` for as long as it is
        // set, so the pointer is always live; every scoped read then costs one load, not an
        // `Rc` clone.
        static CURRENT: Cell<*const State> = const { Cell::new(std::ptr::null()) };
        static DEFAULT: State = State::default();
    }

    pub(crate) fn current() -> Option<Weak<State>> {
        let state = CURRENT.get();
        if state.is_null() { return None; }
        // SAFETY: `state` came from a live `Rc<State>` borrowed by the `enter` that set it.
        unsafe {
            Rc::increment_strong_count(state);
            Some(Rc::downgrade(&Rc::from_raw(state)))
        }
    }

    pub(crate) fn enter<R>(state: &Rc<State>, f: impl FnOnce() -> R) -> R {
        struct Restore(*const State);
        impl Drop for Restore {
            fn drop(&mut self) {
                CURRENT.set(self.0);
            }
        }
        let _restore = Restore(CURRENT.replace(Rc::as_ptr(state)));
        f()
    }

    pub(crate) struct Scoped<T>(fn(&State) -> &T);

    impl<T> Scoped<T> {
        pub(crate) const fn new(select: fn(&State) -> &T) -> Self {
            Self(select)
        }

        pub(crate) fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
            let state = CURRENT.get();
            if state.is_null() {
                return DEFAULT.with(|state| f((self.0)(state)));
            }
            // SAFETY: see `CURRENT`; the `enter` that set it outlives this call.
            f((self.0)(unsafe { &*state }))
        }
    }

    impl<T> Scoped<Cell<T>> {
        pub(crate) fn get(&self) -> T
        where
            T: Copy,
        {
            self.with(Cell::get)
        }

        pub(crate) fn set(&self, value: T) {
            self.with(|cell| cell.set(value));
        }

        pub(crate) fn replace(&self, value: T) -> T {
            self.with(|cell| cell.replace(value))
        }

        pub(crate) fn take(&self) -> T
        where
            T: Default,
        {
            self.with(Cell::take)
        }
    }

    impl<T> Scoped<RefCell<T>> {
        pub(crate) fn set(&self, value: T) {
            self.with(|cell| *cell.borrow_mut() = value);
        }

        pub(crate) fn take(&self) -> T
        where
            T: Default,
        {
            self.with(RefCell::take)
        }

        pub(crate) fn replace(&self, value: T) -> T {
            self.with(|cell| cell.replace(value))
        }
    }
}
