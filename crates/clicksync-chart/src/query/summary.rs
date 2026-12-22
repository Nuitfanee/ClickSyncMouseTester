//! Exact summary of an existing analytical layer. No record/Sample materialization
//! and no recomputation of full-history windows or velocity filters.
use super::*;
use crate::analysis::statistics::{self, Distribution};
use std::sync::Arc;

pub struct Summary {
    pub record_count: usize,
    pub sum_x: i64,
    pub sum_y: i64,
    pub distribution: Option<Distribution>,
    pub residual_distribution: Option<Distribution>,
}

/// Scratch admission upper bound for scalar sorting and compact residual windows.
/// It is independent of the history outside the requested source range.
pub fn scratch_bytes(count: usize, metric: Metric) -> Option<usize> {
    let unit = if matches!(metric, Metric::Count(_) | Metric::CountTrend(_)) { 96 } else { 48 };
    count.checked_mul(unit)?.checked_add(4096)
}

pub fn summarize(
    prefix: FixedPrefix<'_>, range: Range<usize>, parameters: &ChartParameters,
    primary: &[Arc<crate::GeometryBlock>],
    secondary: Option<(&ChartParameters, &[Arc<crate::GeometryBlock>])>,
    time_range: Option<(f64, f64)>, cancelled: &impl Fn() -> bool,
) -> Result<Summary, ChartError> {
    parameters.validate()?;
    if range.start > range.end || range.end > prefix.len() { return Err(ChartError::InvalidRange); }
    let selected = |index| time_range.is_none_or(|(a, b)| prefix.event_at(index).is_some_and(|event| {
        let time = parameters.time_basis.ticks(event) as f64 * 1000.0
            / prefix.version().timestamp_frequency as f64;
        time >= a && time <= b
    }));
    let mut result = Summary { record_count: 0, sum_x: 0, sum_y: 0,
        distribution: None, residual_distribution: None };
    for index in range.clone() {
        if index.is_multiple_of(1024) && cancelled() { return Err(ChartError::Cancelled); }
        if selected(index) {
            let event = prefix.event_at(index).unwrap();
            result.record_count += 1;
            result.sum_x += i64::from(event.delta_x);
            result.sum_y += i64::from(event.delta_y);
        }
    }
    let origin = if parameters.metric == Metric::Trajectory {
        range.start.checked_sub(1).and_then(|i| prefix.event_at(i))
            .map_or(0, |event| event.session_cumulative_y)
    } else { 0 };
    let values = samples(primary, &range).filter(|sample| selected(sample.source_index));
    result.distribution = if let Some((_, blocks)) = secondary {
        statistics::distribution_cancellable(values.zip(samples(blocks, &range)
            .filter(|sample| selected(sample.source_index))).map(|(a, b)| {
                if parameters.metric.velocity() { a.point.y.value().hypot(b.point.y.value()) }
                else { a.point.y.value() }
            }), true, cancelled)?
    } else {
        statistics::distribution_cancellable(values.map(|sample| {
            if parameters.metric.velocity() { sample.point.y.value().abs() }
            else if let (Metric::Trajectory, Coordinate::Integer(y)) = (parameters.metric, sample.point.y) {
                (y - origin) as f64
            } else { sample.point.y.value() }
        }), parameters.metric != Metric::Frequency, cancelled)?
    };
    if cancelled() { return Err(ChartError::Cancelled); }
    let axis = |metric| match metric {
        Metric::Count(axis) | Metric::CountTrend(axis) => Some(axis), _ => None,
    };
    if let Some(a) = axis(parameters.metric) {
        let records = || range.clone().filter(|&index| selected(index))
            .map(|index| prefix.event_at(index).unwrap());
        let residuals = statistics::residual_records(records(), parameters, a,
            prefix.version().timestamp_frequency, cancelled).ok_or(ChartError::Cancelled)?;
        result.residual_distribution = if let Some((parameters, _)) = secondary {
            if let Some(b) = axis(parameters.metric) {
                let other = statistics::residual_records(records(), parameters, b,
                    prefix.version().timestamp_frequency, cancelled).ok_or(ChartError::Cancelled)?;
                statistics::distribution_cancellable(residuals.into_iter().zip(other).map(|(a,b)| a.hypot(b)), true, cancelled)?
            } else { None }
        } else { statistics::distribution_cancellable(residuals.into_iter(), true, cancelled)? };
    }
    if cancelled() { return Err(ChartError::Cancelled); }
    Ok(result)
}

fn samples<'a>(blocks: &'a [Arc<crate::GeometryBlock>], range: &'a Range<usize>)
    -> impl Iterator<Item = &'a Sample> {
    let first = blocks.partition_point(|block| block.source_range.end <= range.start);
    blocks[first..].iter().take_while(|block| block.source_range.start < range.end)
        .flat_map(|block| &block.samples).filter(|sample| range.contains(&sample.source_index))
}
