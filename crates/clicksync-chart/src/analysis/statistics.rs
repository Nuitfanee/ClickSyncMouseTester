//! Fixed-version distribution summaries with the product's population variance/percentile rules.
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct Distribution {
    pub sample_count: usize,
    pub average: f64,
    pub standard_deviation: f64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub p999: Option<f64>,
    pub mad: f64,
    pub iqr: f64,
}
pub fn distribution(values: impl Iterator<Item = f64>) -> Option<Distribution> {
    distribution_with_dispersion(values, true)
}
pub fn distribution_with_dispersion(
    values: impl Iterator<Item = f64>,
    include_dispersion: bool,
) -> Option<Distribution> {
    let mut sorted: Vec<_> = values.filter(|v| v.is_finite()).collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(f64::total_cmp);
    Some(sorted_distribution(&sorted, include_dispersion))
}

/// Exact sorted-order summary with bounded cancellation checkpoints. Used by
/// explicit large queries; ordinary callers keep their existing infallible API.
pub(crate) fn distribution_cancellable(
    values: impl Iterator<Item = f64>, include_dispersion: bool,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<Distribution>, crate::ChartError> {
    let mut sorted = Vec::new();
    for (i, value) in values.enumerate() {
        if i.is_multiple_of(1024) && cancelled() { return Err(crate::ChartError::Cancelled); }
        if value.is_finite() {
            if sorted.len() == sorted.capacity() {
                sorted.try_reserve_exact(sorted.capacity().max(32))
                    .map_err(|_| crate::ChartError::AllocationFailed)?;
            }
            sorted.push(value);
        }
    }
    if sorted.is_empty() { return Ok(None); }
    sort_cancellable(&mut sorted, cancelled)?;
    // Preserve the established sorted, left-to-right summation order exactly.
    let mut sum = 0.0;
    for chunk in sorted.chunks(1024) {
        for &value in chunk { sum += value; }
        if cancelled() { return Err(crate::ChartError::Cancelled); }
    }
    let average = sum / sorted.len() as f64;
    let mut variance = 0.0;
    let p50 = percentile(&sorted, 0.5);
    let mut deviations = Vec::new();
    if include_dispersion {
        deviations.try_reserve_exact(sorted.len()).map_err(|_| crate::ChartError::AllocationFailed)?;
    }
    for chunk in sorted.chunks(1024) {
        for &value in chunk {
            variance += (value - average) * (value - average);
            if include_dispersion { deviations.push((value - p50).abs()); }
        }
        if cancelled() { return Err(crate::ChartError::Cancelled); }
    }
    let mad = if include_dispersion {
        sort_cancellable(&mut deviations, cancelled)?;
        percentile(&deviations, 0.5)
    } else { 0.0 };
    Ok(Some(Distribution {
        sample_count: sorted.len(), average,
        standard_deviation: (variance / sorted.len() as f64).sqrt(), p50,
        p95: percentile(&sorted, 0.95), p99: percentile(&sorted, 0.99),
        p999: (sorted.len() >= 1000).then(|| percentile(&sorted, 0.999)), mad,
        iqr: if include_dispersion {
            (percentile(&sorted, 0.75) - percentile(&sorted, 0.25)).max(0.0)
        } else { 0.0 },
    }))
}

fn sort_cancellable(values: &mut [f64], cancelled: &impl Fn() -> bool) -> Result<(), crate::ChartError> {
    sort_cancellable_by(values, f64::total_cmp, cancelled)
}

/// Stable ordering with bounded merge/copy checkpoints; callers own scratch
/// admission for one additional input-sized buffer.
pub fn sort_cancellable_by<T: Copy>(
    values: &mut [T],
    compare: impl Fn(&T, &T) -> std::cmp::Ordering + Copy,
    cancelled: &impl Fn() -> bool,
) -> Result<(), crate::ChartError> {
    const BLOCK: usize = 1024;
    if cancelled() { return Err(crate::ChartError::Cancelled); }
    for chunk in values.chunks_mut(BLOCK) {
        chunk.sort_by(compare);
        if cancelled() { return Err(crate::ChartError::Cancelled); }
    }
    if values.len() <= BLOCK { return Ok(()); }
    let mut scratch = Vec::new();
    scratch.try_reserve_exact(values.len()).map_err(|_| crate::ChartError::AllocationFailed)?;
    // Initialize bounded spans rather than one uncancellable full-history fill.
    for chunk in values.chunks(BLOCK) {
        scratch.extend_from_slice(chunk);
        if cancelled() { return Err(crate::ChartError::Cancelled); }
    }
    let mut width = BLOCK;
    while width < values.len() {
        for start in (0..values.len()).step_by(width.saturating_mul(2)) {
            let middle = (start + width).min(values.len());
            let end = (middle + width).min(values.len());
            let (mut left, mut right) = (start, middle);
            for chunk in scratch[start..end].chunks_mut(BLOCK) {
                for target in chunk {
                    if right == end || (left < middle && compare(&values[left], &values[right]).is_le()) {
                        *target = values[left]; left += 1;
                    } else { *target = values[right]; right += 1; }
                }
                if cancelled() { return Err(crate::ChartError::Cancelled); }
            }
        }
        for (target, source) in values.chunks_mut(BLOCK).zip(scratch.chunks(BLOCK)) {
            target.copy_from_slice(source);
            if cancelled() { return Err(crate::ChartError::Cancelled); }
        }
        width = width.saturating_mul(2);
    }
    Ok(())
}

pub(super) fn sorted_distribution(sorted: &[f64], include_dispersion: bool) -> Distribution {
    let average = sorted.iter().sum::<f64>() / sorted.len() as f64;
    let standard_deviation = (sorted
        .iter()
        .map(|v| (v - average) * (v - average))
        .sum::<f64>()
        / sorted.len() as f64)
        .sqrt();
    let p50 = percentile(sorted, 0.5);
    let mad = if include_dispersion {
        let mut deviations: Vec<_> = sorted.iter().map(|v| (v - p50).abs()).collect();
        deviations.sort_by(f64::total_cmp);
        percentile(&deviations, 0.5)
    } else {
        0.0
    };
    Distribution {
        sample_count: sorted.len(),
        average,
        standard_deviation,
        p50,
        p95: percentile(sorted, 0.95),
        p99: percentile(sorted, 0.99),
        p999: (sorted.len() >= 1000).then(|| percentile(sorted, 0.999)),
        mad,
        iqr: if include_dispersion {
            (percentile(sorted, 0.75) - percentile(sorted, 0.25)).max(0.0)
        } else {
            0.0
        },
    }
}

pub fn summarize(
    query: &crate::ExactQueryResult,
    parameters: &crate::ChartParameters,
) -> Option<Distribution> {
    distribution_with_dispersion(
        query.samples.iter().map(|s| {
            if parameters.metric.velocity() {
                s.point.y.value().abs()
            } else {
                s.point.y.value()
            }
        }),
        parameters.metric != crate::Metric::Frequency,
    )
}

/// Count residuals use the selected raw points and the same nearest-neighbour
/// expansion as the product's moving average, including range boundaries.
pub fn residual_distribution(
    query: &crate::ExactQueryResult,
    parameters: &crate::ChartParameters,
) -> Option<Distribution> {
    distribution(residual_values(query, parameters)?.into_iter())
}
fn residual_values(
    query: &crate::ExactQueryResult,
    parameters: &crate::ChartParameters,
) -> Option<Vec<f64>> {
    let axis = match parameters.metric {
        crate::Metric::Count(axis) | crate::Metric::CountTrend(axis) => axis,
        _ => return None,
    };
    residual_records(query
        .records
        .iter()
        .copied(), parameters, axis, query.data_version.timestamp_frequency, &|| false)
}

pub(crate) fn residual_records(
    records: impl Iterator<Item = clicksync_core::SessionEvent>,
    parameters: &crate::ChartParameters,
    axis: crate::Axis,
    frequency: u64,
    cancelled: &impl Fn() -> bool,
) -> Option<Vec<f64>> {
    let mut raw = Vec::new();
    for (index, event) in records.enumerate() {
        if index.is_multiple_of(1024) && cancelled() { return None; }
        raw.push((parameters.time_basis.ticks(event) as f64 * 1000.0 / frequency as f64,
            super::delta(event, axis) as f64));
    }
    let mut sums = vec![0.0];
    for chunk in raw.chunks(1024) {
        for &(_, value) in chunk { sums.push(sums.last().unwrap() + value); }
        if cancelled() { return None; }
    }
    let mut trend = parameters.clone();
    trend.metric = crate::Metric::CountTrend(axis);
    let mut residuals = Vec::with_capacity(raw.len());
    super::window::count_windows(raw.len(), 0, |i| raw[i].0, &sums, &trend,
        &mut super::Work::default(), cancelled,
        |i, estimate| residuals.push((raw[i].1 - estimate).abs()))
        .then_some(residuals)
}

pub fn summarize_pair(
    primary: &crate::ExactQueryResult,
    secondary: &crate::ExactQueryResult,
    parameters: &crate::ChartParameters,
) -> Option<Distribution> {
    distribution(
        primary
            .samples
            .iter()
            .zip(&secondary.samples)
            .map(|(a, b)| {
                if parameters.metric.velocity() {
                    a.point.y.value().hypot(b.point.y.value())
                } else {
                    a.point.y.value()
                }
            }),
    )
}
pub fn residual_distribution_pair(
    primary: &crate::ExactQueryResult,
    secondary: &crate::ExactQueryResult,
    parameters: &crate::ChartParameters,
    secondary_parameters: &crate::ChartParameters,
) -> Option<Distribution> {
    distribution(
        residual_values(primary, parameters)?
            .iter()
            .zip(residual_values(secondary, secondary_parameters)?)
            .map(|(a, b)| a.hypot(b)),
    )
}
pub(super) fn percentile(values: &[f64], p: f64) -> f64 {
    let position = p.clamp(0.0, 1.0) * (values.len() - 1) as f64;
    let (lower, upper) = (position.floor() as usize, position.ceil() as usize);
    values[lower] + (values[upper] - values[lower]) * (position - lower as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn sliced_sort_retains_exact_order_and_stops_during_merge() {
        let values: Vec<_> = (0..8193).map(|i| ((i * 7919) % 1009) as f64 - 504.0).collect();
        let original = distribution(values.iter().copied());
        let actual = distribution_cancellable(values.iter().copied(), true, &|| false).unwrap();
        assert_eq!(serde_json::to_value(original).unwrap(), serde_json::to_value(actual).unwrap());
        let calls = std::cell::Cell::new(0);
        let mut values = values;
        let result = sort_cancellable(&mut values, &|| {
            calls.set(calls.get() + 1);
            calls.get() > 24
        });
        assert_eq!(result, Err(crate::ChartError::Cancelled));
    }

    #[test]
    fn cancellable_sort_keeps_stable_order_across_chunk_boundaries() {
        for len in [0, 1, 1023, 1024, 1025, 8193] {
            let mut values: Vec<_> = (0..len).map(|i| ((i * 37) % 23, i)).collect();
            let mut expected = values.clone();
            expected.sort_by_key(|&(key, _)| key);
            sort_cancellable_by(&mut values, |a, b| a.0.cmp(&b.0), &|| false).unwrap();
            assert_eq!(values, expected, "stable ordering at {len} elements");
        }
    }

    #[test]
    fn sort_checks_after_work_and_rejects_cancellation_in_the_last_chunk() {
        let comparisons = Cell::new(0);
        let checks = Cell::new(0);
        let mut values: Vec<_> = (0..1024).rev().collect();
        let result = sort_cancellable_by(&mut values, |a, b| {
            comparisons.set(comparisons.get() + 1);
            a.cmp(b)
        }, &|| {
            checks.set(checks.get() + 1);
            comparisons.get() > 0
        });
        assert!(matches!(result, Err(crate::ChartError::Cancelled)));
        assert_eq!(checks.get(), 2, "admission then completed chunk, no comparator polling");
        assert!(values.windows(2).all(|pair| pair[0] <= pair[1]));
    }

    #[test]
    fn sort_checks_once_per_completed_merge_and_copy_chunk() {
        let len: usize = 8193;
        let mut values: Vec<_> = (0..len).rev().collect();
        let checks = Cell::new(0);
        sort_cancellable_by(&mut values, usize::cmp, &|| {
            checks.set(checks.get() + 1);
            false
        }).unwrap();
        let chunks = len.div_ceil(1024);
        let merge_passes = chunks.next_power_of_two().ilog2() as usize;
        assert_eq!(checks.get(), 1 + chunks * (2 + 2 * merge_passes));
        assert_eq!(values, (0..len).collect::<Vec<_>>());
    }
}
