use super::Work;
use crate::{
    geometry::{Coordinate, Sample},
    input::{ChartParameters, Metric},
};

pub(super) fn alpha(delta_ms: f64, time_constant_ms: f64) -> f64 {
    if delta_ms <= 0.0 || time_constant_ms <= 0.0 {
        1.0
    } else {
        (1.0 - (-delta_ms / time_constant_ms).exp()).clamp(0.0, 1.0)
    }
}

pub(super) fn expand(
    times: impl Fn(usize) -> f64,
    range_start: usize,
    range_end: usize,
    center: usize,
    minimum: usize,
    mut left: usize,
    mut right: usize,
) -> (usize, usize) {
    while right - left + 1 < minimum && (left > range_start || right < range_end) {
        if left <= range_start {
            right += 1;
        } else if right >= range_end
            || (times(center) - times(left - 1)).abs() <= (times(right + 1) - times(center)).abs()
        {
            left -= 1;
        } else {
            right += 1;
        }
    }
    (left, right)
}

fn settings(parameters: &ChartParameters) -> (f64, usize) {
    let options = parameters.options;
    if parameters.metric.timing() {
        (
            options.timing_window_ms.max(options.trend_window_ms) / 2.0,
            options
                .timing_minimum_samples
                .max(options.minimum_trend_samples),
        )
    } else {
        (options.trend_window_ms / 2.0, options.minimum_trend_samples)
    }
}

pub(super) fn evaluate(
    raw: &[Sample],
    sums: &[f64],
    start: usize,
    previous: Option<Sample>,
    parameters: &ChartParameters,
    work: &mut Work,
) -> Vec<Sample> {
    if raw.is_empty() || (matches!(parameters.metric, Metric::CountTrend(_)) && raw.len() <= 1) {
        return Vec::new();
    }
    if matches!(parameters.metric, Metric::CountTrend(_)) {
        let mut result = Vec::with_capacity(raw.len() - start);
        count_windows(raw.len(), start, |i| raw[i].point.x.value(), sums,
            parameters, work, &|| false, |i, value| {
                let mut sample = raw[i];
                sample.point.y = Coordinate::Scalar(value);
                result.push(sample);
            });
        return result;
    }
    let (half, minimum) = settings(parameters);
    let times = |i: usize| raw[i].point.x.value();
    let monotonic = start > 0
        || raw
            .windows(2)
            .all(|w| w[0].point.x.value() <= w[1].point.x.value());
    let mut left_cursor = 0;
    let mut right_cursor = 0;
    let mut smoothed = previous.map(|p| p.point.y.value());
    let mut result = Vec::with_capacity(raw.len() - start);
    let mut sorted = Vec::<f64>::new();
    let mut sorted_range = 0..0;
    let mut sorted_mean = None;
    for i in start..raw.len() {
        let time = times(i);
        if monotonic && i == start {
            left_cursor = raw.partition_point(|p| time - p.point.x.value() > half);
            right_cursor = raw
                .partition_point(|p| p.point.x.value() - time <= half)
                .saturating_sub(1);
        } else {
            while left_cursor < raw.len() && time - times(left_cursor) > half {
                left_cursor += 1;
            }
            while right_cursor + 1 < raw.len() && times(right_cursor + 1) - time <= half {
                right_cursor += 1;
            }
        }
        let (left, right) = expand(
            times,
            0,
            raw.len() - 1,
            i,
            minimum,
            left_cursor.min(raw.len() - 1),
            right_cursor.max(left_cursor).min(raw.len() - 1),
        );
        work.derived_evaluations += 1;
        let count = right - left + 1;
        let value = match parameters.metric {
            Metric::CountTrend(_) => (sums[right + 1] - sums[left]) / count as f64,
            Metric::Frequency => 1000.0 * count as f64 / (sums[right + 1] - sums[left]),
            Metric::IntervalTrend => {
                let next = left..right + 1;
                // A steady reporting interval often slides an unchanged multiset.
                // Reuse the exact previously summed value, not a running sum (whose
                // rounding would change the numerical contract).
                let unchanged = !sorted_range.is_empty()
                    && next.start >= sorted_range.start && next.end >= sorted_range.end
                    && next.start <= sorted_range.end
                    && next.len() == sorted_range.len()
                    && raw[sorted_range.start..next.start].iter()
                        .zip(&raw[sorted_range.end..next.end])
                        .all(|(a, b)| a.point.y.value().to_bits() == b.point.y.value().to_bits());
                if unchanged {
                    // No mutation: identical sorted values and summation order.
                } else if sorted_range.is_empty() || next.start < sorted_range.start
                    || next.end < sorted_range.end || next.start >= sorted_range.end
                {
                    sorted.clear();
                    sorted.extend(raw[next.clone()].iter().map(|s| s.point.y.value()));
                    sorted.sort_by(f64::total_cmp);
                } else {
                    for sample in &raw[sorted_range.start..next.start] {
                        let value = sample.point.y.value();
                        let index = sorted.partition_point(|v| v.total_cmp(&value).is_lt());
                        sorted.remove(index);
                    }
                    for sample in &raw[sorted_range.end..next.end] {
                        let value = sample.point.y.value();
                        let index = sorted.partition_point(|v| v.total_cmp(&value).is_le());
                        sorted.insert(index, value);
                    }
                }
                sorted_range = next;
                // Keep the original sorted left-to-right sum, including roundoff.
                let trim = ((count as f64 * parameters.options.timing_trim_ratio).round() as usize)
                    .min((count - 1) / 2);
                if !unchanged || sorted_mean.is_none() {
                    sorted_mean = Some(sorted[trim..count - trim].iter().sum::<f64>() / (count - 2 * trim) as f64);
                }
                sorted_mean.unwrap()
            }
            _ => unreachable!(),
        };
        if parameters.metric.timing() && value <= 0.0 {
            continue;
        }
        let value = if parameters.metric.timing() {
            let current = match smoothed {
                None => value,
                Some(previous_value) => {
                    let delta = (time - times(i.saturating_sub(1))).max(0.0);
                    previous_value
                        + alpha(delta, parameters.options.timing_ema_time_constant_ms)
                            * (value - previous_value)
                }
            };
            smoothed = Some(current);
            current
        } else {
            value
        };
        let mut sample = raw[i];
        sample.point.y = Coordinate::Scalar(value);
        result.push(sample);
    }
    result
}

/// The same exact count window is used by the engine and fixed-prefix summaries.
/// Query callers need only compact times/prefix sums, not duplicate Sample arrays.
pub(super) fn count_windows(
    len: usize,
    start: usize,
    times: impl Fn(usize) -> f64,
    sums: &[f64],
    parameters: &ChartParameters,
    work: &mut Work,
    cancelled: &impl Fn() -> bool,
    mut visit: impl FnMut(usize, f64),
) -> bool {
    if cancelled() { return false; }
    if len <= 1 { return true; }
    let (half, minimum) = settings(parameters);
    let mut monotonic = true;
    if start == 0 {
        for first in (1..len).step_by(1024) {
            for i in first..(first + 1024).min(len) {
                if times(i - 1) > times(i) { monotonic = false; break; }
            }
            if cancelled() { return false; }
            if !monotonic { break; }
        }
    }
    let mut left = 0;
    let mut right = 0;
    for first in (start..len).step_by(1024) {
        for i in first..(first + 1024).min(len) {
            let time = times(i);
            // Match the original partition/cursor initialization, including raw-time disorder.
            if monotonic && i == start {
                let partition = |predicate: &dyn Fn(usize) -> bool| {
                    let (mut lo, mut hi) = (0, len);
                    while lo < hi {
                        let mid = lo + (hi - lo) / 2;
                        if predicate(mid) { lo = mid + 1; } else { hi = mid; }
                    }
                    lo
                };
                left = partition(&|j| time - times(j) > half);
                right = partition(&|j| times(j) - time <= half).saturating_sub(1);
            } else {
                while left < len && time - times(left) > half { left += 1; }
                while right + 1 < len && times(right + 1) - time <= half { right += 1; }
            }
            let (a, b) = expand(&times, 0, len - 1, i, minimum,
                left.min(len - 1), right.max(left).min(len - 1));
            work.derived_evaluations += 1;
            visit(i, (sums[b + 1] - sums[a]) / (b - a + 1) as f64);
        }
        if cancelled() { return false; }
    }
    true
}

pub(super) fn stable_end(
    raw: &[Sample],
    start: usize,
    parameters: &ChartParameters,
    non_monotonic: bool,
) -> usize {
    if non_monotonic || raw.len() <= 1 {
        return 0;
    }
    let (half, minimum) = settings(parameters);
    let last_time = raw.last().unwrap().point.x.value();
    let mut stable = start;
    // Strict time closure handles duplicates; the minimum-sample guard prevents
    // future nearest-neighbour expansion from changing a previously short window.
    while stable < raw.len()
        && last_time > raw[stable].point.x.value() + half
        && raw.len() - stable > minimum
    {
        stable += 1;
    }
    stable
}

/// Earliest input needed by the next revisable output. Monotonic future
/// windows cannot move this left boundary backwards. Keep its predecessor
/// as well for the timing EMA delta; duplicate times retain the open tail.
pub(super) fn retained_start(raw: &[Sample], revisable: usize, parameters: &ChartParameters) -> usize {
    if raw.len() <= 1 || revisable == 0 { return 0; }
    let center = revisable.min(raw.len() - 1);
    let (half, minimum) = settings(parameters);
    let time = raw[center].point.x.value();
    let left = raw.partition_point(|p| time - p.point.x.value() > half);
    let right = raw.partition_point(|p| p.point.x.value() - time <= half).saturating_sub(1);
    let (left, _) = expand(|i| raw[i].point.x.value(), 0, raw.len() - 1, center,
        minimum, left.min(raw.len() - 1), right.max(left).min(raw.len() - 1));
    left.min(center.saturating_sub(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn count_window_cancellation_happens_after_a_completed_output_chunk() {
        let len = 4097;
        let sums: Vec<_> = (0..=len).map(|i| i as f64).collect();
        let parameters = ChartParameters::new(Metric::CountTrend(crate::Axis::X));
        let visited = Cell::new(0);
        let mut work = Work::default();
        assert!(!count_windows(len, 0, |i| i as f64, &sums, &parameters, &mut work,
            &|| visited.get() >= 1024, |_, value| {
                assert_eq!(value, 1.0);
                visited.set(visited.get() + 1);
            }));
        assert_eq!(visited.get(), 1024);
        assert_eq!(work.derived_evaluations, 1024);
    }
}
