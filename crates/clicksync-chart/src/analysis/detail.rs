//! Semantic summaries of a fixed chart input, never maintained by the capture path.
use super::{cumulative, delta, histogram::HistogramBin};
use crate::{Axis, ChartEngine, ChartParameters, FixedPrefix, GeometryBlock, Metric};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatisticKind {
    Samples,
    Mean,
    StandardDeviation,
    P05,
    P95,
    P99,
    Maximum,
    MeanAbsolute,
    PeakAbsolute,
    AbsoluteTravel,
    Span,
    PathLength,
    Width,
    Height,
    ModalRange,
    ModalShare,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatisticUnit {
    Number,
    Counts,
    Milliseconds,
    Hertz,
    MetersPerSecond,
    Percent,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StatisticValue {
    Integer(i128),
    Scalar(f64),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Statistic {
    pub kind: StatisticKind,
    pub axis: Option<Axis>,
    pub unit: StatisticUnit,
    pub value: Option<StatisticValue>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DetailStatistics {
    pub sample_count: usize,
    pub rows: Vec<Statistic>,
    /// Negative, zero and positive reports on a single displacement axis.
    pub displacement_directions: Option<[usize; 3]>,
}

impl DetailStatistics {
    /// Only quantile rows allocate scalar history; paired axes run sequentially.
    pub fn scratch_bytes(parameters: &ChartParameters, samples: usize) -> Option<usize> {
        if Self::quantile(parameters).is_some() { samples.checked_mul(8) } else { Some(0) }
    }

    fn quantile(parameters: &ChartParameters) -> Option<(StatisticKind, f64)> {
        if parameters.histogram.is_some() { return None; }
        match parameters.metric {
            Metric::Interval => Some((StatisticKind::P99, 0.99)),
            Metric::RawFrequency | Metric::Frequency => Some((StatisticKind::P05, 0.05)),
            Metric::DeltaMagnitude | Metric::VelocityMagnitude | Metric::PathSpeed =>
                Some((StatisticKind::P95, 0.95)),
            _ => None,
        }
    }
    /// Engines retain full-prefix window/filter context; only the summary is range-filtered.
    pub fn compute(
        prefix: FixedPrefix<'_>,
        primary: &ChartEngine,
        secondary: Option<&ChartEngine>,
        range: Option<(f64, f64)>,
    ) -> Self {
        Self::compute_samples(prefix, primary.parameters(), primary.geometry().blocks(),
            secondary.map(|engine| (engine.parameters(), engine.geometry().blocks())), range)
    }

    /// Same numerical contract as `compute`, using immutable full-context layers.
    pub fn compute_samples(
        prefix: FixedPrefix<'_>,
        parameters: &ChartParameters,
        primary: &[Arc<GeometryBlock>],
        secondary: Option<(&ChartParameters, &[Arc<GeometryBlock>])>,
        range: Option<(f64, f64)>,
    ) -> Self {
        Self::compute_cancellable(prefix, parameters, primary, secondary, range, &|| false)
            .expect("uncancelled statistics")
    }

    pub fn compute_cancellable(
        prefix: FixedPrefix<'_>,
        parameters: &ChartParameters,
        primary: &[Arc<GeometryBlock>],
        secondary: Option<(&ChartParameters, &[Arc<GeometryBlock>])>,
        range: Option<(f64, f64)>,
        cancelled: &impl Fn() -> bool,
    ) -> Option<Self> {
        if cancelled() { return None; }
        let selected = |index| {
            range.is_none_or(|(start, end)| {
                prefix.event_at(index).is_some_and(|event| {
                    let time = parameters.time_basis.ticks(event) as f64 * 1000.0
                        / prefix.version().timestamp_frequency as f64;
                    time >= start && time <= end
                })
            })
        };
        let mut result = if parameters.histogram.is_none()
            && matches!(
                parameters.metric,
                Metric::Trajectory | Metric::PathLength | Metric::Cumulative(_)
            ) {
            Self::motion(prefix, parameters.metric, secondary.is_some(), selected, cancelled)?
        } else {
            let mut result = Self::default();
            result.scalar(primary, parameters, secondary.is_some(), &selected, cancelled)?;
            if let Some((parameters, geometry)) = secondary {
                result.scalar(geometry, parameters, true, &selected, cancelled)?;
            }
            result
        };
        result.rows.insert(
            0,
            Statistic {
                kind: StatisticKind::Samples,
                axis: None,
                unit: StatisticUnit::Number,
                value: Some(StatisticValue::Integer(result.sample_count as i128)),
            },
        );
        (!cancelled()).then_some(result)
    }

    fn push(
        &mut self,
        kind: StatisticKind,
        axis: Option<Axis>,
        unit: StatisticUnit,
        value: impl Into<Option<StatisticValue>>,
    ) {
        self.rows.push(Statistic {
            kind,
            axis,
            unit,
            value: value.into(),
        });
    }

    fn number(&mut self, kind: StatisticKind, axis: Option<Axis>, unit: StatisticUnit, value: f64) {
        self.push(
            kind,
            axis,
            unit,
            value.is_finite().then_some(StatisticValue::Scalar(value)),
        );
    }

    fn scalar(&mut self, geometry: &[Arc<GeometryBlock>], parameters: &ChartParameters,
        paired: bool, selected: &impl Fn(usize) -> bool, cancelled: &impl Fn() -> bool) -> Option<()> {
        use StatisticKind as K;
        use StatisticUnit as U;
        let metric = parameters.metric;
        let histogram = parameters.histogram.is_some();
        let axis = match (paired, metric) {
            (true, Metric::Count(axis) | Metric::Velocity(axis)) => Some(axis),
            _ => None,
        };
        let unit = match metric {
            Metric::Interval | Metric::IntervalTrend => U::Milliseconds,
            Metric::RawFrequency | Metric::Frequency => U::Hertz,
            Metric::Velocity(_) | Metric::VelocityMagnitude | Metric::PathSpeed => {
                U::MetersPerSecond
            }
            _ => U::Counts,
        };
        let amplitude = !histogram && matches!(metric, Metric::Count(_) | Metric::Velocity(_));
        let quantile = Self::quantile(parameters);
        let mut directions = (histogram && matches!(metric, Metric::Count(_))).then_some([0; 3]);
        let mut count = 0;
        let mut sum = 0.0;
        let mut peak = 0.0_f64;
        // Only charts displaying a quantile need history-sized scratch or sorting.
        let mut sorted = Vec::new();
        if quantile.is_some() {
            sorted.try_reserve_exact(geometry.iter().map(|b| b.samples.len()).sum()).ok()?;
        }
        visit_scalar_values(geometry, parameters, selected, cancelled, |value| {
            count += 1;
            if let Some(directions) = &mut directions {
                let sign = if value < 0.0 { 0 } else if value > 0.0 { 2 } else { 1 };
                directions[sign] += 1;
            }
            if amplitude {
                sum += value.abs();
                peak = peak.max(value.abs());
            } else {
                sum += value;
            }
            if quantile.is_some() {
                sorted.push(value);
            }
        })?;
        self.sample_count = self.sample_count.max(count);
        if count == 0 {
            return Some(());
        }
        self.displacement_directions = directions;
        let mean = sum / count as f64;
        if amplitude {
            self.number(K::MeanAbsolute, axis, unit, mean);
            self.number(K::PeakAbsolute, axis, unit, peak);
            return Some(());
        }
        self.number(K::Mean, axis, unit, mean);
        if histogram
            || matches!(
                metric,
                Metric::CountTrend(_)
                    | Metric::Interval
                    | Metric::IntervalTrend
                    | Metric::RawFrequency
                    | Metric::Frequency
            )
        {
            let mut sum = 0.0;
            visit_scalar_values(geometry, parameters, selected, cancelled, |value| {
                sum += (value - mean).powi(2);
            })?;
            let variance = sum / count as f64;
            self.number(K::StandardDeviation, axis, unit, variance.sqrt());
        }
        if let Some((kind, p)) = quantile {
            if cancelled() { return None; }
            let maximum = sorted.iter().copied().max_by(f64::total_cmp).unwrap();
            let position = p.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
            let lower = position.floor() as usize;
            let upper = position.ceil() as usize;
            let (_, lo, tail) = sorted.select_nth_unstable_by(lower, f64::total_cmp);
            let low = *lo;
            let high = if lower == upper { low } else {
                *tail.iter().min_by(|a, b| a.total_cmp(b)).unwrap()
            };
            self.number(kind, axis, unit, low + (high - low) * (position - lower as f64));
            if !matches!(metric, Metric::RawFrequency | Metric::Frequency) {
                self.number(K::Maximum, axis, unit, maximum);
            }
        }
        (!cancelled()).then_some(())
    }

    fn motion(
        prefix: FixedPrefix<'_>,
        metric: Metric,
        paired: bool,
        selected: impl Fn(usize) -> bool,
        cancelled: &impl Fn() -> bool,
    ) -> Option<Self> {
        use StatisticKind as K;
        use StatisticUnit as U;
        let mut result = Self::default();
        let mut absolute = [0_i128; 2];
        let mut minimum = [i64::MAX; 2];
        let mut maximum = [i64::MIN; 2];
        let mut path = 0.0;
        for start in (0..prefix.len()).step_by(1024) {
            for index in start..(start + 1024).min(prefix.len()) {
                if !selected(index) {
                    continue;
                }
                let event = prefix.event_at(index).expect("fixed prefix");
                result.sample_count += 1;
                if metric != Metric::PathLength {
                    for (i, axis) in [Axis::X, Axis::Y].into_iter().enumerate() {
                        if matches!(metric, Metric::Cumulative(_)) {
                            absolute[i] += i128::from(delta(event, axis)).abs();
                        }
                        minimum[i] = minimum[i].min(cumulative(event, axis));
                        maximum[i] = maximum[i].max(cumulative(event, axis));
                    }
                }
                if !matches!(metric, Metric::Cumulative(_)) {
                    let dx = f64::from(event.delta_x);
                    let dy = f64::from(event.delta_y);
                    path += (dx * dx + dy * dy).sqrt();
                }
            }
            if cancelled() { return None; }
        }
        if result.sample_count == 0 {
            return Some(result);
        }
        if let Metric::Cumulative(axis) = metric {
            for axis in [Some(axis), paired.then_some(Axis::Y)]
                .into_iter()
                .flatten()
            {
                let i = usize::from(axis == Axis::Y);
                for (kind, value) in [
                    (K::Span, i128::from(maximum[i]) - i128::from(minimum[i])),
                    (K::AbsoluteTravel, absolute[i]),
                ] {
                    result.push(kind, Some(axis), U::Counts, StatisticValue::Integer(value));
                }
            }
        } else {
            result.number(K::PathLength, None, U::Counts, path);
            if metric == Metric::Trajectory {
                for (kind, i) in [(K::Width, 0), (K::Height, 1)] {
                    result.push(
                        kind,
                        None,
                        U::Counts,
                        StatisticValue::Integer(i128::from(maximum[i]) - i128::from(minimum[i])),
                    );
                }
            }
        }
        Some(result)
    }
}

/// Visit source blocks in order, checking only after useful work. Selection is
/// inside the block so even an entirely excluded history reaches checkpoints.
fn visit_scalar_values(
    geometry: &[Arc<GeometryBlock>],
    parameters: &ChartParameters,
    selected: &impl Fn(usize) -> bool,
    cancelled: &impl Fn() -> bool,
    mut visit: impl FnMut(f64),
) -> Option<()> {
    for block in geometry {
        for samples in block.samples.chunks(1024) {
            for sample in samples {
                if !selected(sample.source_index) { continue; }
                let value = sample.point.y.value();
                let value = if parameters.histogram.is_some() {
                    parameters.metric.histogram_value(value)
                } else { value };
                if value.is_finite() { visit(value); }
            }
            if cancelled() { return None; }
        }
    }
    Some(())
}

/// Computed after range filtering and shared comparison-bin layout, not from plotted bar heights.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HistogramStatistics {
    pub modal_bin: HistogramBin,
    pub last: bool,
    pub modal_share: f64,
    /// Index of the first bin whose cumulative count reaches each percentage.
    pub p05_bin: usize,
    pub p50_bin: usize,
    pub p95_bin: usize,
    pub p99_bin: usize,
}

impl HistogramStatistics {
    pub fn compute(bins: &[HistogramBin]) -> Option<Self> {
        let count: usize = bins.iter().map(|bin| bin.count).sum();
        let modal = bins
            .iter()
            .reduce(|a, b| if b.count > a.count { b } else { a })?;
        if count == 0 {
            return None;
        }
        let rank_bin = |percent: u128| {
            let rank = (count as u128 * percent).div_ceil(100) as usize;
            let mut cumulative = 0;
            bins.iter().position(|bin| {
                cumulative += bin.count;
                cumulative >= rank
            }).expect("rank is within the observed sample count")
        };
        Some(Self {
            modal_bin: *modal,
            last: modal.maximum == bins.last().expect("nonempty bins").maximum,
            modal_share: modal.count as f64 * 100.0 / count as f64,
            p05_bin: rank_bin(5),
            p50_bin: rank_bin(50),
            p95_bin: rank_bin(95),
            p99_bin: rank_bin(99),
        })
    }
}
