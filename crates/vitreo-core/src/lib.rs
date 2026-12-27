macro_rules! desktop_only {
    ($($item:item)*) => {
        $(#[cfg(any(target_os = "windows", target_os = "linux", target_arch = "wasm32"))] $item)*
    };
}

pub(crate) mod clock;

mod geometry;
pub mod idhash;
pub mod key;
pub mod render;
pub mod signal;
// Without a host nothing in the crate counts or reads the counters, only backends do.
#[cfg_attr(not(any(target_os = "windows", target_os = "linux", target_arch = "wasm32")), allow(dead_code))]
pub mod stats;
pub mod text;
mod window;

pub use geometry::Rect;
pub use signal::{local, signal, untracked, Item, Signal};
pub use text::Face;
pub use window::{Window, WindowControl};

#[cfg(windows)]
#[doc(hidden)]
pub mod com;
#[cfg(target_os = "linux")]
#[doc(hidden)]
pub mod dl;

desktop_only! {
    mod access;
    mod assets;
    pub mod codec;
    pub(crate) mod damage;
    pub mod dnd;
    pub mod element;
    pub mod engine;
    mod fault;
    mod find;
    pub(crate) mod layout;
    pub mod leaf;
    #[doc(hidden)]
    pub mod look;
    pub mod motion;
    mod overlays;
    mod paints;
    pub mod popup;
    pub mod raster;
    pub mod rich;
    mod scroll;
    pub mod select;
    pub mod style;
    mod styled;
    pub mod svg;
    mod vector;
    mod watch;
    mod widget;
    pub mod win;

    pub use access::Role;
    pub use element::{
        button, canvas, checkbox, column, css, grid, input, label, once, px, reactive, row, slider,
        switch, table, tabs, tbody, td, text, th, thead, tr, AuxButton, Cursor, Element, Ellipsis, GridTracks, Inline,
        IntoCell, ScrollTo, ScrollX, TextAlign, TextWrap, Track, WhiteSpace,
    };
    pub use engine::{click_count, pointer};
    pub use fault::{guarded, on_panic};
    pub use find::{active_match_rect, matches_in, reading_rect, set_find, set_reading, Find, Reading};
    pub use leaf::{leaf, leaf_cyclic, leaf_with_box, Leaf, LeafNode, PointerResult, UpdateCtx};
    pub use overlays::{dialog, item, menu, separator, set_menu_style};
    pub use motion::{animate, animate_bool, animate_bool_for, animate_for, cycle, Animated, Easing};
    pub use paints::{paints, Paint};
    pub use popup::{event_rect, set_tooltip_line, set_tooltip_style, tooltip_at, Align, Placement, Side};
    pub use rich::{rich, rich_text, Span};
    pub use select::{
        clear_selection, selected_plain_text, selected_text, selection_changes, selection_rects,
        set_on_copy, CopyLeaf, CopyPart,
    };
    pub use style::{
        own_key, BackgroundAttachment, BorderStyle, ColorStop, EdgeFade, LinearGradient, Property,
        RadialGradient, Shadow, Shadows, Transform,
    };
    pub use styled::{InputBlock, InputRun, InputStyle, RunLook, RunShow};
    pub use svg::{svg, Svg};
    pub use vector::{VectorCanvas, VectorPath};
    pub use watch::{settle, watch, watch_any, Timer, Watch};
    pub use widget::{widget, PixelSurface, Widget, WidgetPlacement};
    pub use win::{color_scheme, ColorScheme, Plugins};

    /// The bytes the `embed-assets` feature embedded for `path`, if any.
    pub fn embedded(path: &str) -> Option<&'static [u8]> {
        assets::find(path)
    }

    /// Runs the UI event loop and opens its first window using the supplied plugins.
    pub fn run_with(
        window: Window,
        plugins: Plugins,
        build: impl FnOnce() -> Element + 'static,
    ) -> std::io::Result<()> {
        win::run_windows(window, plugins, Box::new(build))
    }

    /// Queues an additional window on the running UI loop.
    pub fn open(window: Window, build: impl FnOnce() -> Element + 'static) -> std::io::Result<()> {
        win::open(window, Box::new(build))
    }

    /// Queues a close for the window that owns the current UI callback.
    pub fn close() {
        win::close();
    }
}

#[cfg(all(any(target_os = "windows", target_os = "linux"), feature = "profile"))]
pub mod profile;

#[cfg(all(any(target_os = "windows", target_os = "linux"), feature = "memtrace"))]
pub mod memtrace;
#[cfg(all(any(target_os = "windows", target_os = "linux"), feature = "memtrace"))]
#[global_allocator]
static ALLOC: memtrace::Counting = memtrace::Counting;

/// Names who allocates inside `f` in the `memtrace` report (the innermost name wins). Costs
/// nothing in a build without that feature.
#[inline]
pub fn memtag<R>(name: &'static str, f: impl FnOnce() -> R) -> R {
    #[cfg(all(any(target_os = "windows", target_os = "linux"), feature = "memtrace"))]
    return memtrace::tag(name, f);
    #[cfg(not(all(any(target_os = "windows", target_os = "linux"), feature = "memtrace")))]
    {
        let _ = name;
        f()
    }
}
