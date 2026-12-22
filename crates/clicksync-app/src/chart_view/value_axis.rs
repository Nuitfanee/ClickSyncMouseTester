use super::{Viewport, shift_view, stable_value_axis};
use std::time::{Duration, Instant};

const CONFIRM: Duration = Duration::from_millis(120);
const SETTLE: Duration = Duration::from_millis(250);
const SHRINK_RATIO: f64 = 0.55;

#[derive(Default)]
pub(super) struct Stability {
    shrink: Option<Shrink>,
}

struct Shrink {
    since: Instant,
    threshold: f64,
    target: Viewport,
    progress: f64,
}

impl Shrink {
    fn new(now: Instant, current: Viewport, target: Viewport) -> Self {
        Self {
            since: now,
            threshold: current.height * SHRINK_RATIO,
            target,
            progress: 0.0,
        }
    }
}

impl Stability {
    pub(super) fn update(
        &mut self,
        current: Viewport,
        mut required: Viewport,
        now: Instant,
        collecting: bool,
    ) -> Viewport {
        let bottom = required.origin.y.relative_to(current.origin.y);
        let top = bottom + required.height;
        if bottom < 0.0 || top > current.height {
            self.shrink = None;
            return stable_value_axis(current, required);
        }
        if !collecting {
            self.shrink = None;
        } else if self.shrink.is_some() || required.height < current.height * SHRINK_RATIO {
            let mut shrink = self
                .shrink
                .take()
                .unwrap_or_else(|| Shrink::new(now, current, required));
            let offset = required.origin.y.relative_to(shrink.target.origin.y);
            let low = offset.min(0.0);
            let high = (offset + required.height).max(shrink.target.height);
            let origin = shift_view(shrink.target.origin.y, low);
            shrink.target.height = high + shrink.target.origin.y.relative_to(origin);
            shrink.target.origin.y = origin;
            if shrink.target.height >= shrink.threshold || shrink.target.height >= current.height {
                // A drifting union is not a stable narrow band. Start a new
                // confirmation only if the latest candidate still qualifies.
                self.shrink = (required.height < current.height * SHRINK_RATIO)
                    .then(|| Shrink::new(now, current, required));
            } else {
                let elapsed = now.saturating_duration_since(shrink.since);
                if elapsed >= CONFIRM + SETTLE {
                    required.origin.y = shrink.target.origin.y;
                    required.height = shrink.target.height;
                    return required;
                }
                let t = (elapsed.saturating_sub(CONFIRM).as_secs_f64() / SETTLE.as_secs_f64())
                    .clamp(0.0, 1.0);
                let progress = (t * t * (3.0 - 2.0 * t)).max(shrink.progress);
                if progress > shrink.progress {
                    // Advance from the current range, so new candidates can
                    // widen the target without restarting or jumping the view.
                    let step = (progress - shrink.progress) / (1.0 - shrink.progress);
                    required = contract(current, required, shrink.target, step);
                    shrink.progress = progress;
                    self.shrink = Some(shrink);
                    return required;
                }
                self.shrink = Some(shrink);
            }
        }
        required.origin.y = current.origin.y;
        required.height = current.height;
        required
    }
}

fn contract(current: Viewport, mut next: Viewport, target: Viewport, step: f64) -> Viewport {
    // Interpolate scale logarithmically: a large interval spike should not
    // consume the whole transition before the normal band becomes readable.
    let height = current.height * (target.height / current.height).powf(step);
    let fraction = (current.height - height) / (current.height - target.height);
    next.origin.y = shift_view(
        current.origin.y,
        target.origin.y.relative_to(current.origin.y) * fraction,
    );
    // Integer/tick origins can quantize the shift. Keep the entire target
    // envelope inside the result without extending the old upper boundary.
    let minimum = target.origin.y.relative_to(next.origin.y) + target.height;
    let maximum = current.origin.y.relative_to(next.origin.y) + current.height;
    next.height = height.clamp(minimum, maximum);
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    use clicksync_chart::{Coordinate, Point};

    fn view(x: f64, y: f64, height: f64) -> Viewport {
        Viewport {
            origin: Point {
                x: Coordinate::Scalar(x),
                y: Coordinate::Scalar(y),
            },
            width: 800.0,
            height,
        }
    }

    #[test]
    fn jitter_holds_y_but_follows_x_and_expansion_has_headroom() {
        let mut state = Stability::default();
        let now = Instant::now();
        let current = view(0.0, -10.0, 20.0);
        for i in 0..1000 {
            let next = state.update(
                current,
                view(i as f64, -8.0 + (i % 3) as f64 * 0.1, 16.0),
                now + Duration::from_millis(i),
                true,
            );
            assert_eq!(next.origin.y, current.origin.y);
            assert_eq!(next.height, current.height);
            assert_eq!(next.origin.x.value(), i as f64);
        }
        let expanded = state.update(current, view(1000.0, -10.1, 20.2), now, true);
        assert!(expanded.origin.y.value() < -12.0);
        assert!(expanded.origin.y.value() + expanded.height > 12.0);
        assert_eq!(
            state.update(expanded, view(1000.0, -10.2, 20.4), now, true),
            expanded
        );
    }

    #[test]
    fn adaptive_axis_confirms_then_smoothly_settles_to_the_observed_union() {
        let now = Instant::now();
        let current = view(0.0, -100.0, 200.0);
        let mut state = Stability::default();
        let a = view(1.0, -4.0, 8.0);
        let b = view(2.0, -6.0, 10.0);
        assert_eq!(state.update(current, a, now, true).height, 200.0);
        let held = state.update(current, b, now + CONFIRM, true);
        assert_eq!(held.origin.y, current.origin.y);
        assert_eq!(held.height, current.height);
        let mut previous = held;
        for millis in [136, 180, 245, 310, 369] {
            let next = state.update(previous, a, now + Duration::from_millis(millis), true);
            assert!(next.height < previous.height && next.height > 10.0);
            assert!(next.origin.y.value() <= -6.0);
            assert!(next.origin.y.value() + next.height >= 4.0);
            assert_eq!(next.origin.x, a.origin.x);
            assert_eq!(next.width, a.width);
            previous = next;
        }
        let shrunk = state.update(previous, a, now + CONFIRM + SETTLE, true);
        assert_eq!(shrunk.origin.y.value(), -6.0);
        assert_eq!(shrunk.height, 10.0);
        assert_eq!(shrunk.origin.x, a.origin.x);
        assert!(state.shrink.is_none());
        assert_eq!(
            state.update(shrunk, a, now + Duration::from_secs(10), true),
            shrunk
        );
    }

    #[test]
    fn adaptive_axis_pause_and_wide_candidates_cancel_confirmation_and_motion() {
        let now = Instant::now();
        let current = view(0.0, 0.0, 200.0);
        let small = view(0.0, 1.0, 8.0);
        for (millis, pause) in [(60, true), (200, true), (60, false), (140, false)] {
            let mut state = Stability::default();
            state.update(current, small, now, true);
            let time = now + Duration::from_millis(millis);
            let moving = state.update(current, small, time, true);
            let interrupt = if pause {
                small
            } else {
                view(0.0, moving.origin.y.value(), moving.height * 0.9)
            };
            assert_eq!(state.update(moving, interrupt, time, !pause), moving);
            assert!(state.shrink.is_none());
            let restart = time + Duration::from_secs(2);
            assert_eq!(state.update(moving, small, restart, true), moving);
            assert_eq!(state.update(moving, small, restart + CONFIRM, true), moving);
            assert!(
                state
                    .update(moving, small, restart + CONFIRM + SETTLE, true)
                    .height
                    < moving.height
            );
        }
        let expanded = stable_value_axis(view(0.0, 1.0, 2.0), view(0.0, 0.0, 4.0));
        assert_eq!(expanded.origin.y.value(), 0.0);
    }

    #[test]
    fn adaptive_axis_expansion_interrupts_motion_with_immediate_headroom() {
        let now = Instant::now();
        let mut state = Stability::default();
        let current = view(0.0, 0.0, 200.0);
        let target = view(1.0, 1.0, 8.0);
        state.update(current, target, now, true);
        let moving = state.update(current, target, now + Duration::from_millis(200), true);
        let outside = view(2.0, 0.0, 250.0);
        let expanded = state.update(moving, outside, now + Duration::from_millis(210), true);
        assert_eq!(expanded, stable_value_axis(moving, outside));
        assert_eq!(expanded.origin.y.value(), 0.0);
        assert!((expanded.height - 275.0).abs() < 1e-10);
        assert!(state.shrink.is_none());
        let held = state.update(expanded, target, now + Duration::from_millis(220), true);
        assert_eq!(held.height, expanded.height);
    }

    #[test]
    fn adaptive_axis_settled_range_ignores_small_jitter_without_repeated_motion() {
        let now = Instant::now();
        let mut state = Stability::default();
        let current = view(0.0, -100.0, 200.0);
        let target = view(0.0, -5.0, 10.0);
        state.update(current, target, now, true);
        let settled = state.update(current, target, now + CONFIRM + SETTLE, true);
        assert_eq!(settled, target);
        for millis in 400..1400 {
            let required = view(millis as f64, -4.0 + (millis % 3) as f64 * 0.1, 8.0);
            let next = state.update(settled, required, now + Duration::from_millis(millis), true);
            assert_eq!(next.origin.y, settled.origin.y);
            assert_eq!(next.height, settled.height);
            assert_eq!(next.origin.x, required.origin.x);
            assert!(state.shrink.is_none());
        }
    }

    #[test]
    fn adaptive_axis_motion_depends_on_elapsed_time_not_result_rate() {
        let now = Instant::now();
        let initial = view(0.0, 0.0, 20.0);
        let target = view(0.0, 0.12125, 0.0075);
        let mut reference = Stability::default();
        reference.update(initial, target, now, true);
        let expected = reference.update(initial, target, now + Duration::from_millis(245), true);
        for cadence in [4, 8, 16, 33, 100] {
            let mut state = Stability::default();
            let mut current = initial;
            for millis in (0..245).step_by(cadence) {
                current = state.update(current, target, now + Duration::from_millis(millis), true);
                assert!(current.origin.y.value() >= 0.0);
                assert!(current.origin.y.value() <= target.origin.y.value());
                assert!(
                    current.origin.y.value() + current.height
                        >= target.origin.y.value() + target.height
                );
            }
            let actual = state.update(current, target, now + Duration::from_millis(245), true);
            assert!((actual.height - expected.height).abs() < 1e-10);
            assert!((actual.origin.y.value() - expected.origin.y.value()).abs() < 1e-10);
            assert_eq!(
                state.update(actual, target, now + CONFIRM + SETTLE, true),
                target
            );
        }
    }

    #[test]
    fn adaptive_axis_drifting_union_restarts_confirmation_instead_of_fitting_one_frame() {
        let now = Instant::now();
        let mut state = Stability::default();
        let current = view(0.0, 0.0, 200.0);
        let a = view(0.0, 10.0, 8.0);
        let b = view(0.0, 160.0, 8.0);
        state.update(current, a, now, true);
        let restart = now + Duration::from_millis(100);
        assert_eq!(state.update(current, b, restart, true), current);
        assert_eq!(state.update(current, b, restart + CONFIRM, true), current);
        assert_eq!(
            state.update(current, b, restart + CONFIRM + SETTLE, true),
            b
        );
    }

    #[test]
    fn adaptive_axis_integer_origins_preserve_the_target_envelope_during_motion() {
        let now = Instant::now();
        let mut state = Stability::default();
        let mut current = view(0.0, 0.0, 200.0);
        current.origin.y = Coordinate::Integer(1_i64 << 54);
        let mut target = view(0.0, 0.0, 8.0);
        target.origin.y = Coordinate::Integer((1_i64 << 54) + 91);
        for millis in (0..=370).step_by(5) {
            let previous = current;
            current = state.update(current, target, now + Duration::from_millis(millis), true);
            let bottom = target.origin.y.relative_to(current.origin.y);
            assert!(bottom >= 0.0);
            assert!(bottom + target.height <= current.height);
            assert!(current.height <= previous.height);
            assert!(matches!(current.origin.y, Coordinate::Integer(_)));
        }
        assert_eq!(current, target);
    }

    #[test]
    fn adaptive_axis_target_can_widen_inside_the_moving_view_without_a_restart() {
        let now = Instant::now();
        let mut state = Stability::default();
        let current = view(0.0, 0.0, 200.0);
        let a = view(0.0, 1.0, 8.0);
        let b = view(0.0, 0.75, 10.0);
        state.update(current, a, now, true);
        let moving = state.update(current, a, now + Duration::from_millis(200), true);
        let next = state.update(moving, b, now + Duration::from_millis(201), true);
        assert!(next.height < moving.height);
        assert!(next.origin.y.value() <= b.origin.y.value());
        assert!(next.origin.y.value() + next.height >= b.origin.y.value() + b.height);
        assert_eq!(state.update(next, b, now + CONFIRM + SETTLE, true), b);
    }

    #[test]
    fn adaptive_axis_filling_the_moving_range_stops_contraction_without_division_by_zero() {
        let now = Instant::now();
        let mut state = Stability::default();
        let current = view(0.0, 0.0, 200.0);
        let target = view(0.0, 1.0, 8.0);
        state.update(current, target, now, true);
        let moving = state.update(current, target, now + Duration::from_millis(300), true);
        assert_eq!(
            state.update(moving, moving, now + Duration::from_millis(301), true),
            moving
        );
        assert!(state.shrink.is_none());
    }
}
