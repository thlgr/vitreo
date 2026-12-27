//! Opt-in runtime counters (`stats::set_enabled(true)`):
//! UI-thread busy time per dispatch, the slowest dispatch, presented frames and timer
//! ticks. When disabled a probe costs one relaxed load and no clock read.
//! On Windows a harness reads them with `SendMessage(hwnd, STATS_MESSAGE, index, reset)`.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use crate::clock::Instant;

/// Frames handed to the backend's `present`.
pub const PRESENTS: usize = 0;
/// Microseconds the UI thread spent handling messages and frames.
pub const BUSY_US: usize = 1;
/// The longest single dispatch, in microseconds.
pub const MAX_US: usize = 2;
/// Dispatches longer than 16 ms.
pub const SLOW: usize = 3;
/// Timer callbacks run (`after`/`every`).
pub const TIMERS: usize = 4;
/// Dispatches measured.
pub const DISPATCHES: usize = 5;
/// Presented damage, in pixels.
pub const DAMAGE_PX: usize = 6;
const COUNT: usize = 7;
/// Elements in the window's tree, hidden subtrees included (computed on request).
pub const ELEMENTS: usize = 7;
/// Property bindings (reactive style closures) in the window's tree (computed on request).
pub const BINDINGS: usize = 8;
/// `ELEMENTS`, after printing to stderr which subtrees hold them (one line per subtree with
/// at least 1 in 100 of the elements).
pub const CENSUS: usize = 9;

/// The frames since the last such query, after printing what they did to stderr (one `work`
/// line per counter of [`work`]) and zeroing the counters.
pub const WORK: usize = 10;

/// Window message a harness sends to read counter `wparam`; a nonzero `lparam` zeroes it.
pub const STATS_MESSAGE: u32 = 0x8078;

/// Frame work counters and per-phase timers (clocks are read only when `stats::set_enabled(true)`
/// is active). A count costs one unlocked add, whether or not anyone reads it.
pub mod work {
    use std::sync::atomic::{AtomicU64, Ordering};
    use crate::clock::Instant;

    pub const FRAMES: usize = 0;
    pub const RELAYOUTS: usize = 1;
    pub const CHANGES: usize = 2;
    pub const TOLD: usize = 3;
    pub const VISITS: usize = 4;
    pub const RUNS: usize = 5;
    pub const SHOWS: usize = 6;
    pub const BINDS: usize = 7;
    pub const TEXTS: usize = 8;
    pub const ADOPTED: usize = 9;
    pub const LAID: usize = 10;
    pub const KEPT: usize = 11;
    pub const LEAVES: usize = 12;
    pub const MOVED: usize = 13;
    pub const MEASURES: usize = 14;
    pub const SHAPED: usize = 15;
    pub const WRAPS: usize = 16;
    pub const STATES: usize = 17;
    pub const RECTS: usize = 18;
    pub const PAINTED: usize = 19;
    pub const OPS: usize = 20;
    pub const DRAWN: usize = 21;
    pub const PATCHED: usize = 22;
    pub const TOUCHED: usize = 23;
    /// Draw calls a backend issued.
    pub const DRAW_CALLS: usize = 24;
    /// Glyphs drawn from another atlas page than the glyph before them.
    pub const PAGE_SWITCHES: usize = 25;
    /// Scroll steps that moved the picture and drew what the move uncovered.
    pub const SCROLLS_MOVED: usize = 26;
    /// Scroll steps that drew all the scroll container shows again.
    pub const SCROLLS_REDRAWN: usize = 27;
    /// Pixels scroll steps drew again: the whole view for one redrawn, and for one that moved
    /// the picture only the strip that came in and what is painted over the container.
    pub const SCROLL_PX: usize = 28;
    /// Scrolls made by a layout that moved the picture instead of drawing what they carried.
    pub const SLIDES: usize = 29;
    /// Texture copies a backend issued (the previous frame carried forward, scrolls, groups).
    pub const COPIES: usize = 30;
    /// Relayout boundaries laid out alone, where they stand, with nothing above them laid out.
    pub const ALONE: usize = 31;
    /// Scroll plans made by walking from the root, for a step or a slide.
    pub const PLANS_MADE: usize = 32;
    /// Scroll plans a step or a slide found kept from an earlier one.
    pub const PLANS_KEPT: usize = 33;
    /// List rows drawn by being taped (and drawn from the tape).
    pub const ROWS_TAPED: usize = 34;
    /// List rows drawn from a tape made in an earlier frame, moved to where they stand.
    pub const ROWS_REPLAYED: usize = 35;
    /// Pixels scroll steps and slides moved instead of drawing them again.
    pub const SCROLL_COPY_PX: usize = 36;
    /// Render passes a backend began.
    pub const RENDER_PASSES: usize = 37;
    const TIMES: usize = 38;
    pub const T_WAKE: usize = 38;
    pub const T_UPDATE: usize = 39;
    pub const T_COLLECT: usize = 40;
    pub const T_LAYOUT: usize = 41;
    pub const T_SETTLE: usize = 42;
    pub const T_HOVER: usize = 43;
    pub const T_PAINT: usize = 44;
    pub const T_SUBMIT: usize = 45;
    pub const T_PRESENT: usize = 46;
    /// Scroll steps taken outside a pass (wheel, glide, scrollbar drag), their painting included.
    pub const T_SCROLL: usize = 47;
    /// Inside a backend, wherever it happens: issuing draw calls (buffer writes, state, draw).
    pub const T_DRAW: usize = 48;
    /// Inside a backend: texture copies.
    pub const T_COPY: usize = 49;
    /// Inside a backend: the swap chain's present call itself.
    pub const T_FLIP: usize = 50;
    /// Inside a backend: texture creation and uploads.
    pub const T_UPLOAD: usize = 51;
    /// Inside an update pass: leaves updating themselves (an input wrapping its text again).
    pub const T_LEAF_UPDATE: usize = 52;
    /// Inside an update pass: property bindings running their closures (the app's).
    pub const T_BINDINGS: usize = 53;
    const COUNT: usize = 54;

    const NAMES: [&str; COUNT] = [
        "frames", "relayouts", "signal_changes", "listeners_told", "nodes_visited", "reactive_runs",
        "show_runs", "binding_runs", "text_runs", "nodes_adopted", "containers_laid_out",
        "containers_kept", "leaves_laid_out", "nodes_moved", "text_measures", "texts_shaped",
        "text_wraps", "layout_states", "damage_rects", "elements_painted", "paint_ops",
        "texts_drawn", "containers_patched", "rects_touched", "draw_calls", "page_switches",
        "scrolls_moved", "scrolls_redrawn", "scroll_px", "slides", "copies", "containers_alone",
        "scroll_plans_made", "scroll_plans_kept", "rows_taped", "rows_replayed",
        "scroll_copy_px", "render_passes", "wake_us", "update_us", "collect_us", "layout_us", "settle_us", "hover_us", "paint_us",
        "submit_us", "present_us", "scroll_us", "draw_us", "copy_us", "flip_us", "upload_us",
        "leaf_update_us", "binding_us",
    ];
    static TOTALS: [AtomicU64; COUNT] = [const { AtomicU64::new(0) }; COUNT];

    /// The UI thread is the only writer: a plain add, nothing locked.
    #[inline]
    pub fn add(index: usize, amount: u64) {
        let total = &TOTALS[index];
        total.store(total.load(Ordering::Relaxed).wrapping_add(amount), Ordering::Relaxed);
    }

    pub struct Timed(Option<(usize, Instant)>);

    /// Adds the time until the guard is dropped to counter `index`.
    pub fn time(index: usize) -> Timed {
        Timed(super::enabled().then(|| (index, Instant::now())))
    }

    impl Drop for Timed {
        fn drop(&mut self) {
            if let Some((index, start)) = self.0 {
                add(index, start.elapsed().as_nanos() as u64);
            }
        }
    }

    pub(super) fn report() -> u64 {
        use std::fmt::Write;
        let totals: [u64; COUNT] = std::array::from_fn(|i| TOTALS[i].swap(0, Ordering::Relaxed));
        let frames = totals[FRAMES].max(1) as f64;
        let mut out = String::new();
        for (i, name) in NAMES.iter().enumerate() {
            // Times are kept in nanoseconds and printed in microseconds.
            let total = if i >= TIMES { totals[i] / 1000 } else { totals[i] };
            let _ = writeln!(out, "work {name} {total} {:.2}", total as f64 / frames);
        }
        eprint!("{out}");
        totals[FRAMES]
    }
}

static ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static COUNTERS: [AtomicU64; COUNT] = [const { AtomicU64::new(0) }; COUNT];

thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub(crate) fn count(index: usize) {
    add(index, 1);
}

pub(crate) fn add(index: usize, amount: u64) {
    if enabled() {
        COUNTERS[index].fetch_add(amount, Ordering::Relaxed);
    }
}

/// Reads counter `index`, or walks the current window's tree for `ELEMENTS`/`BINDINGS`
/// (UI thread only); 0 for unknown indices.
#[cfg(any(target_os = "windows", target_os = "linux", target_arch = "wasm32"))]
pub fn query(index: usize, reset: bool) -> u64 {
    match index {
        ELEMENTS => crate::engine::tree_counts().0,
        BINDINGS => crate::engine::tree_counts().1,
        CENSUS => crate::engine::tree_census(),
        WORK => {
            let frames = work::report();
            pace::report();
            frames
        }
        _ => read(index, reset),
    }
}

/// When each frame happened and what it waited for, from any thread: `pace <µs> <event> <value>`
/// lines printed with the `work` report, times from the first event.
pub mod pace {
    use std::sync::{Mutex, OnceLock};
    use crate::clock::Instant;

    /// The animation ran; value: the vblank it was sampled for.
    pub const TICK: u8 = 0;
    /// A due tick waited for the frame before it; value: its vblank.
    pub const SKIP: u8 = 1;
    /// The loop waits; value: 1 on the frame handle, 0 on the timer alone.
    pub const WAIT: u8 = 2;
    /// The wait ended; value: the index of the handle, or the number of handles for a message.
    pub const WOKE: u8 = 3;
    /// No frame to draw into; value: 1 when the backend said so, 0 while one is owed a signal.
    pub const PENDING: u8 = 4;
    /// A frame was presented; value: 1 when its flip waits for the one before.
    pub const PRESENT: u8 = 5;
    /// A waiting flip was issued; value: 1 when it still waits.
    pub const FLIP: u8 = 6;
    /// The swap chain's present call returned; value: how long it took, µs.
    pub const PRESENT1: u8 = 7;
    /// The host's wait took the frame handle's signal.
    pub const SIGNALED: u8 = 8;
    /// What the backend last showed; value: its present count << 32 | the vblank it showed on, or
    /// a negative error.
    pub const SHOWN: u8 = 9;
    /// The display's vblank count as the backend last read it.
    pub const VBLANK: u8 = 10;
    const NAMES: [&str; 11] = [
        "tick", "skip", "wait", "woke", "pending", "present", "flip", "present1", "signaled", "shown", "vblank",
    ];
    const LIMIT: usize = 1 << 16;

    static EVENTS: Mutex<Vec<(Instant, u8, i64)>> = Mutex::new(Vec::new());
    static EPOCH: OnceLock<Instant> = OnceLock::new();

    pub fn mark(event: u8, value: i64) {
        if !super::enabled() {
            return;
        }
        EPOCH.get_or_init(Instant::now);
        let mut events = EVENTS.lock().unwrap();
        if events.len() < LIMIT {
            events.push((Instant::now(), event, value));
        }
    }

    /// `at` as an event value: µs from the first event.
    pub fn micros(at: Instant) -> i64 {
        let epoch = *EPOCH.get_or_init(Instant::now);
        match at.checked_duration_since(epoch) {
            Some(after) => after.as_micros() as i64,
            None => -(epoch.duration_since(at).as_micros() as i64),
        }
    }

    pub(super) fn report() {
        use std::fmt::Write;
        let events = std::mem::take(&mut *EVENTS.lock().unwrap());
        let mut out = String::new();
        for (at, event, value) in events {
            let _ = writeln!(out, "pace {} {} {value}", micros(at), NAMES[event as usize]);
        }
        eprint!("{out}");
    }
}

/// Reads counter `index` (0 for unknown indices); `reset` zeroes it afterwards.
pub fn read(index: usize, reset: bool) -> u64 {
    let Some(counter) = COUNTERS.get(index) else { return 0 };
    if reset { counter.swap(0, Ordering::Relaxed) } else { counter.load(Ordering::Relaxed) }
}

/// Measures the outermost dispatch on this thread; nested probes are ignored.
pub(crate) struct Busy(Option<Instant>);

pub(crate) fn busy() -> Busy {
    if !enabled() {
        return Busy(None);
    }
    let outer = DEPTH.with(|d| d.replace(d.get() + 1)) == 0;
    Busy(outer.then(Instant::now))
}

impl Drop for Busy {
    fn drop(&mut self) {
        if !enabled() {
            return;
        }
        DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
        let Some(start) = self.0 else { return };
        let us = start.elapsed().as_micros() as u64;
        COUNTERS[BUSY_US].fetch_add(us, Ordering::Relaxed);
        COUNTERS[MAX_US].fetch_max(us, Ordering::Relaxed);
        COUNTERS[DISPATCHES].fetch_add(1, Ordering::Relaxed);
        if us > 16_000 {
            COUNTERS[SLOW].fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_probes_count_once() {
        set_enabled(true);
        let before = read(DISPATCHES, false);
        {
            let _outer = busy();
            let _inner = busy();
        }
        assert_eq!(read(DISPATCHES, false), before + 1);
        assert_eq!(DEPTH.with(Cell::get), 0);
        set_enabled(false);
    }
}
