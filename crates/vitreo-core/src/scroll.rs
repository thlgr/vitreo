/// The glide of a scroller after a turn of the wheel: from where the content is, at the speed it
/// has, to a rest at `target`, along a cubic Hermite spline.
#[derive(Clone, Copy)]
pub(crate) struct Curve {
    from: f64,
    pub target: f64,
    start: f64,
    span: f64,
    speed: f64,
}

/// Seconds for a way of `way` pixels: a long one hurries, so a fast wheel does not lag behind.
fn span(way: f64) -> f64 {
    0.08 + 0.13 / (1.0 + (way / 300.0).powi(2))
}

impl Curve {
    pub fn new(from: f64, target: f64) -> Self {
        Self { from, target, start: 0.0, span: span(target - from), speed: 0.0 }
    }

    /// Position and speed.
    fn at(&self, time: f64) -> (f64, f64) {
        if self.done(time) { return (self.target, 0.0); }
        let u = ((time - self.start) / self.span).max(0.0);
        let (way, carried, left) = (self.target - self.from, self.speed * self.span, 1.0 - u);
        (
            self.from + way * u * u * (3.0 - 2.0 * u) + carried * u * left * left,
            (way * 6.0 * u * left + carried * left * (1.0 - 3.0 * u)) / self.span,
        )
    }

    pub fn value(&self, time: f64) -> f64 {
        self.at(time).0
    }

    pub fn done(&self, time: f64) -> bool {
        time >= self.start + self.span
    }

    /// The content moved `by` under the view: the same glide, from where the content now is.
    pub fn shift(&mut self, by: f64) {
        self.from += by;
        self.target += by;
    }

    pub fn retarget(&mut self, time: f64, target: f64) {
        if (target - self.target).abs() < 0.01 { return; }
        let (from, speed) = self.at(time);
        let way = target - from;
        let mut span = if way.abs() < 0.01 { 0.0 } else { span(way) };
        // With more time than this the speed it has would carry the spline past the target.
        if speed * way > 0.0 { span = span.min(3.0 * way / speed); }
        *self = Self { from, target, start: time, span, speed };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glide_starts_and_ends_at_rest_and_a_long_one_hurries() {
        for (way, least, most) in [(100.0, 0.19, 0.21), (300.0, 0.14, 0.16), (2000.0, 0.08, 0.09)] {
            let c = Curve::new(0.0, way);
            assert!((least..most).contains(&c.span), "{way} px in {} s", c.span);
            assert_eq!((c.value(0.0), c.value(c.span)), (0.0, way));
            assert!((c.value(c.span / 2.0) - way / 2.0).abs() < 1e-9);
            assert!(c.value(c.span * 0.1) < way * 0.03 && c.value(c.span * 0.9) > way * 0.97);
        }
    }

    #[test]
    fn a_shifted_glide_has_the_same_way_to_go() {
        let mut c = Curve::new(300.0, 100.0);
        let at = c.value(0.05);
        c.shift(40.0);
        assert!((c.value(0.05) - at - 40.0).abs() < 1e-9);
        assert_eq!((c.target, c.value(1.0)), (140.0, 140.0));
    }

    #[test]
    fn a_new_target_keeps_place_and_speed_and_is_never_passed() {
        for (when, target) in [(0.08, 200.0), (0.1, 90.0), (0.15, 101.0), (0.12, 900.0), (0.1, -100.0)] {
            let mut c = Curve::new(0.0, 100.0);
            let (place, speed) = c.at(when);
            c.retarget(when, target);
            let (next_place, next_speed) = c.at(when);
            assert!((place - next_place).abs() < 1e-9 && (speed - next_speed).abs() < 1e-6);
            let ahead = target > place;
            let mut last = place;
            for step in 1..=400 {
                let now = c.value(when + f64::from(step) / 1000.0);
                if ahead { assert!(now >= last - 1e-9 && now <= target + 1e-9, "{target}: {last} to {now}"); }
                last = now;
            }
            assert_eq!(last, target);
        }
    }

    #[test]
    fn the_same_target_again_changes_nothing() {
        let mut c = Curve::new(0.0, 100.0);
        let end = c.start + c.span;
        c.retarget(0.05, 100.0);
        assert_eq!((c.start, c.start + c.span), (0.0, end));
    }
}
