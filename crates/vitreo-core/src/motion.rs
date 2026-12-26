use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;
use crate::clock::Instant;

use crate::window::Scoped;

#[derive(Default)]
pub(crate) struct WindowState {
    active: RefCell<Vec<&'static Motion>>,
}

const ACTIVE: Scoped<RefCell<Vec<&'static Motion>>> = Scoped::new(|window| &window.motion.active);

use crate::signal::{signal, tracked, Listener, Signal};
use crate::win;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Easing {
    Linear,
    Ease,
    EaseIn,
    EaseOut,
    EaseInOut,
    CubicBezier(f32, f32, f32, f32),
}

impl Easing {
    pub fn sample(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0) as f64;
        let value = match self {
            Self::Linear => t,
            Self::Ease => bezier(t, 0.25, 0.1, 0.25, 1.0),
            Self::EaseIn => bezier(t, 0.42, 0.0, 1.0, 1.0),
            Self::EaseOut => bezier(t, 0.0, 0.0, 0.58, 1.0),
            Self::EaseInOut => bezier(t, 0.42, 0.0, 0.58, 1.0),
            Self::CubicBezier(x1, y1, x2, y2) => {
                bezier(t, x1 as f64, y1 as f64, x2 as f64, y2 as f64)
            }
        };
        value as f32
    }
}

pub(crate) fn cubic(u: f64, a: f64, b: f64) -> f64 {
    let v = 1.0 - u;
    3.0 * v * v * u * a + 3.0 * v * u * u * b + u * u * u
}

pub(crate) fn invert_cubic(t: f64, x1: f64, x2: f64) -> f64 {
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..24 {
        let u = (lo + hi) * 0.5;
        if cubic(u, x1, x2) < t { lo = u; } else { hi = u; }
    }
    (lo + hi) * 0.5
}

fn bezier(t: f64, x1: f64, y1: f64, x2: f64, y2: f64) -> f64 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    cubic(invert_cubic(t, x1, x2), y1, y2).clamp(0.0, 1.0)
}

struct Motion {
    value: Signal<f32>,
    target: RefCell<Box<dyn FnMut() -> f32>>,
    listener: RefCell<Option<Listener>>,
    from: Cell<f32>,
    to: Cell<f32>,
    start: Cell<Instant>,
    clock: Cell<Clock>,
    // Seconds, of the transition under way.
    duration: Cell<f64>,
    // Asked as each transition sets off, in ms.
    lasts: Box<dyn Fn() -> u64>,
    easing: Easing,
    active: Cell<bool>,
    queued: Cell<bool>,
}

/// Startup phase: `Starting(last_tick, remaining_slow_frames)` absorbs initial frame stalls.
#[derive(Clone, Copy)]
enum Clock {
    Unseen,
    Starting(Instant, u8),
    Running,
}

#[derive(Clone, Copy)]
pub struct Animated(&'static Motion);

impl Animated {
    pub fn get(&self) -> f32 {
        self.0.value.get()
    }

    pub fn get_untracked(&self) -> f32 {
        self.0.value.get_untracked()
    }

    pub fn signal(&self) -> Signal<f32> {
        self.0.value
    }

    pub fn animating(&self) -> bool {
        self.0.active.get()
    }

    /// Whether the value is non-zero or heading away from zero. Gate an element with
    /// `.visible(move || anim.present())` so its exit transition plays before it unmounts.
    pub fn present(&self) -> bool {
        self.0.value.get() > 0.0 || self.0.to.get() > 0.0
    }
}

pub fn animate(
    target: impl FnMut() -> f32 + 'static,
    duration_ms: u64,
    easing: Easing,
) -> Animated {
    animate_for(target, move || duration_ms, easing)
}

/// `animate` whose duration is read as each transition sets off; one under way keeps its own.
/// With 0 the value changes at once.
pub fn animate_for(
    target: impl FnMut() -> f32 + 'static,
    duration_ms: impl Fn() -> u64 + 'static,
    easing: Easing,
) -> Animated {
    fn one(mut target: Box<dyn FnMut() -> f32>, lasts: Box<dyn Fn() -> u64>, easing: Easing) -> Animated {
        let value = signal(0.0);
        let motion: &'static Motion = Box::leak(Box::new(Motion {
            value,
            target: RefCell::new(Box::new(move || target())),
            listener: RefCell::new(None),
            from: Cell::new(0.0),
            to: Cell::new(0.0),
            start: Cell::new(Instant::now()),
            clock: Cell::new(Clock::Running),
            duration: Cell::new(0.0),
            lasts,
            easing,
            active: Cell::new(false),
            queued: Cell::new(false),
        }));
        let listener = crate::signal::listener(move || {
            let Some(listener) = motion.listener.borrow().clone() else { return };
            let to = tracked(&listener, || (motion.target.borrow_mut())());
            retarget(motion, Instant::now(), to);
        });
        *motion.listener.borrow_mut() = Some(listener.clone());
        let initial = tracked(&listener, || (motion.target.borrow_mut())());
        motion.value.set(initial);
        motion.from.set(initial);
        motion.to.set(initial);
        Animated(motion)
    }
    one(Box::new(target), Box::new(duration_ms), easing)
}

pub fn animate_bool(target: impl FnMut() -> bool + 'static, duration_ms: u64, easing: Easing) -> Animated {
    animate_bool_for(target, move || duration_ms, easing)
}

/// `animate_bool` with the duration of `animate_for`.
pub fn animate_bool_for(
    mut target: impl FnMut() -> bool + 'static, duration_ms: impl Fn() -> u64 + 'static, easing: Easing,
) -> Animated {
    animate_for(move || if target() { 1.0 } else { 0.0 }, duration_ms, easing)
}

/// A looping indicator value, like CSS `animation: <period> steps(<steps>) infinite`.
/// While `running()` holds, a timer advances the phase `steps` times per `period_ms`
/// and publishes `frame(phase)` (phase in `[0, 1)`); otherwise it rests at `frame(0.0)`.
/// The signal only changes when the frame value does, so long holds cost no repaints
/// and nothing ticks while idle. Call once at mount and share it: loops stay in sync.
pub fn cycle(
    period_ms: u32,
    steps: u32,
    running: impl FnMut() -> bool + 'static,
    frame: impl Fn(f32) -> f32 + 'static,
) -> Signal<f32> {
    fn one(period_ms: u32, steps: u32, running: Box<dyn FnMut() -> bool>, frame: Box<dyn Fn(f32) -> f32>) -> Signal<f32> {
        let period = period_ms.max(1);
        let steps = steps.clamp(1, period);
        let frame = Rc::new(frame);
        let value = signal(frame(0.0));
        let running = RefCell::new(running);
        let timer = Cell::new(None);
        let slot: Rc<RefCell<Option<Listener>>> = Rc::new(RefCell::new(None));
        let weak = Rc::downgrade(&slot);
        let listener = crate::signal::listener(move || {
            let Some(slot) = weak.upgrade() else { return };
            let Some(listener) = slot.borrow().clone() else { return };
            let on = tracked(&listener, || (running.borrow_mut())());
            match (on, timer.get()) {
                (true, None) => {
                    let (start, frame) = (Instant::now(), frame.clone());
                    timer.set(Some(win::every(period / steps, move || {
                        let turns = start.elapsed().as_secs_f64() * 1000.0 / period as f64;
                        value.set(frame((turns.fract() * steps as f64).floor() as f32 / steps as f32));
                    })));
                }
                (false, Some(id)) => {
                    win::stop(id);
                    timer.set(None);
                    value.set(frame(0.0));
                }
                _ => {}
            }
        });
        *slot.borrow_mut() = Some(listener.clone());
        listener.notify();
        // Like signal storage, a cycle lives for the app's lifetime.
        std::mem::forget(slot);
        value
    }
    one(period_ms, steps, Box::new(running), Box::new(frame))
}

// Initial frames whose stall time delays start rather than jumping the animation.
const SLOW_FRAMES: u8 = 3;

thread_local! {
    // The time between frames, as the last tick had it: a motion's first step.
    static STEP: Cell<Duration> = const { Cell::new(Duration::from_nanos(16_666_667)) };
}

pub(crate) fn step() -> Duration {
    STEP.get()
}

fn retarget(motion: &'static Motion, now: Instant, to: f32) {
    let current = motion.value.get_untracked();
    if motion.active.get() {
        if (to - motion.to.get()).abs() < 1e-6 {
            return;
        }
    } else if (to - current).abs() < 1e-6 {
        motion.to.set(to);
        return;
    }
    motion.from.set(current);
    motion.to.set(to);
    motion.start.set(now);
    motion.clock.set(Clock::Unseen);
    // Not a reader of what the duration comes from: a change of it alone moves nothing.
    let quiet = crate::signal::listener(|| {});
    motion.duration.set(tracked(&quiet, || (motion.lasts)()) as f64 / 1000.0);
    if motion.duration.get() <= 0.0 {
        motion.value.set(to);
        motion.active.set(false);
        return;
    }
    motion.active.set(true);
    enqueue(motion);
    // Take one frame step immediately so the triggering paint already shows motion rather than rest.
    let step = STEP.get();
    motion.start.set(now.checked_sub(step).unwrap_or(now));
    let eased = motion.easing.sample((step.as_secs_f64() / motion.duration.get()) as f32);
    motion.value.set(current + (to - current) * eased);
    win::request_frame();
}

fn enqueue(motion: &'static Motion) {
    if motion.queued.replace(true) {
        return;
    }
    ACTIVE.with(|active| active.borrow_mut().push(motion));
}

pub(crate) fn active() -> bool {
    ACTIVE.with(|active| !active.borrow().is_empty())
}

/// Advances active motions to `now`; excess time during `SLOW_FRAMES` delays start instead of skipping.
pub(crate) fn tick(now: Instant, step: Duration) {
    STEP.set(step);
    let mut pending = ACTIVE.take();
    pending.retain(|&motion| {
        if !motion.active.get() {
            motion.queued.set(false);
            return false;
        }
        match motion.clock.get() {
            Clock::Unseen => motion.clock.set(Clock::Starting(now, SLOW_FRAMES)),
            Clock::Starting(last, more) => {
                let late = now.saturating_duration_since(last).saturating_sub(step);
                motion.start.set(motion.start.get() + late);
                motion.clock.set(if more > 1 { Clock::Starting(now, more - 1) } else { Clock::Running });
            }
            Clock::Running => {}
        }
        let elapsed = now.saturating_duration_since(motion.start.get()).as_secs_f64();
        let t = if motion.duration.get() <= 0.0 { 1.0 } else { elapsed / motion.duration.get() };
        if t >= 1.0 {
            motion.value.set(motion.to.get());
            motion.active.set(false);
            motion.queued.set(false);
            false
        } else {
            let eased = motion.easing.sample(t as f32);
            let value = motion.from.get() + (motion.to.get() - motion.from.get()) * eased;
            motion.value.set(value);
            true
        }
    });
    ACTIVE.with(|active| {
        let mut active = active.borrow_mut();
        if active.is_empty() {
            *active = pending;
        } else {
            active.extend(pending);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easing_hits_both_endpoints() {
        for easing in [
            Easing::Linear,
            Easing::Ease,
            Easing::EaseIn,
            Easing::EaseOut,
            Easing::EaseInOut,
            Easing::CubicBezier(0.79, 0.14, 0.15, 0.86),
        ] {
            assert_eq!(easing.sample(0.0), 0.0);
            assert_eq!(easing.sample(1.0), 1.0);
        }
    }

    #[test]
    fn the_duration_is_read_as_a_transition_sets_off() {
        let (on, ms) = (signal(false), signal(0u64));
        let a = animate_bool_for(move || on.get(), move || ms.get(), Easing::Linear);
        on.set(true);
        assert_eq!((a.get_untracked(), a.animating()), (1.0, false));
        ms.set(400);
        assert_eq!((a.get_untracked(), a.animating()), (1.0, false));
        on.set(false);
        assert!(a.animating() && a.get_untracked() > 0.5);
        assert_eq!(a.0.duration.get(), 0.4);
        ACTIVE.take();
    }

    #[test]
    fn easing_stays_in_range() {
        for step in 0..=100 {
            let t = step as f32 / 100.0;
            for easing in [Easing::EaseInOut, Easing::CubicBezier(0.0, 0.58, 0.42, 1.0)] {
                let value = easing.sample(t);
                assert!((0.0..=1.0).contains(&value), "{value}");
            }
        }
    }

    #[test]
    fn present_holds_through_the_exit_transition() {
        let open = signal(true);
        let motion = animate_bool(move || open.get(), 100, Easing::Linear);
        assert!(motion.present());
        open.set(false);
        assert!(motion.present());
        let start = motion.0.start.get();
        tick(start + Duration::from_millis(50), Duration::from_millis(100));
        assert!(motion.present());
        tick(start + Duration::from_millis(150), Duration::from_millis(100));
        assert!(!motion.present());
        open.set(true);
        assert!(motion.present(), "heading back in counts before the first tick");
    }

    fn stepped(ticks: &[u64]) -> Vec<f32> {
        let step = Duration::from_millis(10);
        STEP.set(step);
        let target = signal(0.0f32);
        let motion = animate(move || target.get(), 100, Easing::Linear);
        target.set(1.0);
        let start = motion.0.start.get() + step;
        let mut seen = vec![motion.get_untracked()];
        for &at in ticks {
            tick(start + Duration::from_millis(at), step);
            seen.push(motion.get_untracked());
        }
        seen
    }

    fn close(seen: &[f32], wanted: &[f32]) -> bool {
        seen.len() == wanted.len() && seen.iter().zip(wanted).all(|(a, b)| (a - b).abs() < 1e-3)
    }

    #[test]
    fn a_motion_takes_its_first_step_as_it_sets_off() {
        let seen = stepped(&[10, 20, 30]);
        assert!(close(&seen, &[0.1, 0.2, 0.3, 0.4]), "{seen:?}");
    }

    #[test]
    fn slow_first_frames_delay_the_motion_instead_of_jumping_it() {
        let seen = stepped(&[10, 70, 110, 120]);
        assert!(close(&seen, &[0.1, 0.2, 0.3, 0.4, 0.5]), "60 and 40 ms are one step each: {seen:?}");
    }

    #[test]
    fn a_motion_under_way_keeps_time_through_a_slow_frame() {
        let seen = stepped(&[10, 20, 30, 40, 80]);
        assert!(close(&seen, &[0.1, 0.2, 0.3, 0.4, 0.5, 0.9]), "{seen:?}");
    }

    #[test]
    fn cycle_rests_on_its_first_frame_and_resets_when_stopped() {
        let running = signal(false);
        let value = cycle(1000, 10, move || running.get(), |phase| 1.0 - phase);
        assert_eq!(value.get_untracked(), 1.0);
        running.set(true);
        value.set(0.5);
        running.set(false);
        assert_eq!(value.get_untracked(), 1.0);
    }

    #[test]
    fn initial_value_matches_target_and_retarget_animates_from_current() {
        let target = signal(0.0f32);
        let motion = animate(move || target.get(), 100, Easing::Linear);
        assert_eq!(motion.get_untracked(), 0.0);
        target.set(1.0);
        let first = motion.get_untracked();
        assert!(first > 0.0 && first < 0.5, "the first step, taken as it sets off: {first}");
        let start = motion.0.start.get();
        tick(start + Duration::from_millis(50), Duration::from_millis(100));
        let middle = motion.get_untracked();
        assert!(middle > 0.0 && middle < 1.0, "{middle}");
        tick(start + Duration::from_millis(150), Duration::from_millis(100));
        assert_eq!(motion.get_untracked(), 1.0);
        assert!(!motion.animating());
    }
}
