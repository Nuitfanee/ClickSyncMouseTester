//! Display units and ticks shared by chart axes, inspection and statistics.
use clicksync_chart::{
    ChartParameters, Coordinate, HistogramScale, Metric, analysis::histogram::HistogramBin,
    gpu::PlotKind,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Count,
    FractionalCount,
    Milliseconds,
    Hertz,
    MetersPerSecond,
    Millimeters,
    Percent,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HistogramTails {
    pub lower: bool,
    pub upper: bool,
}

impl HistogramTails {
    pub fn at(self, bins: &[HistogramBin], bin: HistogramBin) -> Self {
        Self {
            lower: self.lower
                && bins
                    .first()
                    .is_some_and(|first| first.minimum == bin.minimum),
            upper: self.upper && bins.last().is_some_and(|last| last.maximum == bin.maximum),
        }
    }
}

impl super::ChartResult {
    /// Comparison layers use identical classes, including an open end observed by either device.
    pub(crate) fn histogram_axis(&self) -> (&[HistogramBin], HistogramTails) {
        let Some(bins) = self
            .datasets
            .iter()
            .map(|d| d.histogram.as_slice())
            .find(|b| !b.is_empty())
        else {
            return (&[], HistogramTails::default());
        };
        let mut tails = HistogramTails::default();
        for [minimum, maximum] in self.datasets.iter().filter_map(|d| d.histogram_extent) {
            tails.lower |= minimum < bins[0].minimum;
            tails.upper |= maximum > bins[bins.len() - 1].maximum;
        }
        (bins, tails)
    }
}

/// Compact unscaled measurements; preserve significant digits for very small values.
pub fn compact_number(value: f64, significant: usize) -> String {
    if value == 0.0 {
        return "0".into();
    }
    if !value.is_finite() {
        return "—".into();
    }
    let significant = significant.clamp(1, 15);
    let exponent = value.abs().log10().floor() as i32;
    if !(-6..12).contains(&exponent) {
        let text = format!("{:.*e}", significant - 1, value);
        let (number, exponent) = text.split_once('e').unwrap();
        return format!("{}e{exponent}", trim_decimal(number));
    }
    let precision = significant as i32 - 1 - exponent;
    if precision <= 0 {
        let step = 10.0_f64.powi(-precision);
        format!("{:.0}", (value / step).round() * step)
    } else {
        trim_decimal(&format!("{:.*}", precision as usize, value)).to_owned()
    }
}

fn trim_decimal(number: &str) -> &str {
    if number.contains('.') {
        number.trim_end_matches('0').trim_end_matches('.')
    } else {
        number
    }
}

impl Unit {
    pub fn metric(metric: Metric) -> Self {
        match metric {
            Metric::Count(_)
            | Metric::CountTrend(_)
            | Metric::Cumulative(_)
            | Metric::DeltaMagnitude
            | Metric::Trajectory
            | Metric::PathLength => Self::Count,
            Metric::Interval | Metric::IntervalTrend => Self::Milliseconds,
            Metric::RawFrequency | Metric::Frequency => Self::Hertz,
            Metric::Velocity(_) | Metric::VelocityMagnitude | Metric::PathSpeed => {
                Self::MetersPerSecond
            }
        }
    }

    pub fn axes(parameters: &ChartParameters, kind: PlotKind) -> [Self; 2] {
        let value = Self::metric(parameters.metric);
        match kind {
            PlotKind::Trajectory => [Self::Count; 2],
            PlotKind::Histogram => [
                Self::histogram_metric(parameters.metric),
                match parameters.histogram.map(|spec| spec.scale) {
                    Some(HistogramScale::Percent) => Self::Percent,
                    _ => Self::Count,
                },
            ],
            _ => [Self::Milliseconds, value],
        }
    }

    fn histogram_metric(metric: Metric) -> Self {
        match metric {
            Metric::CountTrend(_) | Metric::DeltaMagnitude | Metric::PathLength => {
                Self::FractionalCount
            }
            _ => Self::metric(metric),
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            Self::Count | Self::FractionalCount => "count",
            Self::Milliseconds => "ms",
            Self::Hertz => "Hz",
            Self::MetersPerSecond => "m/s",
            Self::Millimeters => "mm",
            Self::Percent => "%",
        }
    }

    pub fn value(self, value: Coordinate) -> String {
        self.format(value, 6)
    }

    pub fn readout(self, value: Coordinate) -> String {
        let label = self.value(value);
        if self == Self::Count {
            return label;
        }
        let label = label.trim_end_matches('0').trim_end_matches('.');
        if label == "-0" {
            "0".into()
        } else {
            label.into()
        }
    }

    pub fn axis_label(self, value: Coordinate, span: f64) -> String {
        let digits = (3.0 - span.max(f64::MIN_POSITIVE).log10().floor()).clamp(0.0, 9.0) as usize;
        let label = self.format(value, digits);
        if self == Self::Count || !label.contains('.') {
            return label;
        }
        let label = label.trim_end_matches('0').trim_end_matches('.');
        if label == "-0" {
            "0".into()
        } else {
            label.into()
        }
    }

    fn format(self, value: Coordinate, digits: usize) -> String {
        if self == Self::Count {
            if let Coordinate::Integer(value) = value {
                return value.to_string();
            }
            let rounded = value.value().round_ties_even();
            return format!("{:.0}", if rounded == 0.0 { 0.0 } else { rounded });
        }
        format!("{:.*}", digits, value.value())
    }

    pub fn histogram_range(self, metric: Metric, bin: HistogramBin, last: bool) -> String {
        self.histogram_range_with_tails(metric, bin, last, HistogramTails::default())
    }

    pub fn histogram_range_with_tails(
        self,
        metric: Metric,
        bin: HistogramBin,
        last: bool,
        tails: HistogramTails,
    ) -> String {
        Self::histogram_metric(metric).bin_label(bin, last, tails)
    }

    pub(crate) fn bin_label(self, bin: HistogramBin, last: bool, tails: HistogramTails) -> String {
        if tails.lower && tails.upper {
            return "(−∞, +∞)".into();
        }
        if self == Self::Count {
            let first = bin.minimum.ceil();
            let end = if last {
                bin.maximum.floor()
            } else {
                bin.maximum.ceil() - 1.0
            };
            return if tails.lower {
                format!("≤ {}", self.value(Coordinate::Scalar(end)))
            } else if tails.upper {
                format!("≥ {}", self.value(Coordinate::Scalar(first)))
            } else if first == end {
                self.value(Coordinate::Scalar(first))
            } else {
                format!(
                    "[{}, {}]",
                    self.value(Coordinate::Scalar(first)),
                    self.value(Coordinate::Scalar(end)),
                )
            };
        }
        let width = bin.maximum - bin.minimum;
        let edge = |v: f64| {
            let significant =
                (3.0 + v.abs().log10().floor() - width.log10().floor()).clamp(3.0, 15.0);
            compact_number(v, significant as usize)
        };
        if tails.lower {
            format!("{} {}", if last { "≤" } else { "<" }, edge(bin.maximum))
        } else if tails.upper {
            format!("≥ {}", edge(bin.minimum))
        } else {
            format!(
                "[{}, {}{}",
                edge(bin.minimum),
                edge(bin.maximum),
                if last { "]" } else { ")" }
            )
        }
    }

    pub fn ticks(self, origin: Coordinate, span: f64, pixels: f32) -> Vec<Tick> {
        self.spaced_ticks(origin, span, pixels, 88.0)
    }

    pub fn vertical_ticks(self, origin: Coordinate, span: f64, pixels: f32) -> Vec<Tick> {
        self.spaced_ticks(origin, span, pixels, 32.0)
    }

    fn spaced_ticks(self, origin: Coordinate, span: f64, pixels: f32, spacing: f64) -> Vec<Tick> {
        if !span.is_finite() || span <= 0.0 || !origin.value().is_finite() {
            return Vec::new();
        }
        let desired =
            (span / (f64::from(pixels) / spacing).clamp(2.0, 12.0)).max(if self == Self::Count {
                1.0
            } else {
                f64::MIN_POSITIVE
            });
        let power = 10.0_f64.powf(desired.log10().floor());
        let step = [1.0, 2.0, 2.5, 5.0, 10.0]
            .into_iter()
            .map(|multiple| multiple * power)
            .filter(|step| {
                (self != Self::Count || step.fract() == 0.0)
                    && if spacing < 50.0 {
                        *step / span * f64::from(pixels) >= 20.0
                    } else {
                        *step >= desired
                    }
            })
            .min_by(|a, b| {
                (a / desired)
                    .ln()
                    .abs()
                    .total_cmp(&(b / desired).ln().abs())
            })
            .unwrap_or(10.0 * power);
        let divisions = if self == Self::Count && (step / 5.0).fract() != 0.0 {
            if (step / 2.0).fract() == 0.0 { 2 } else { 1 }
        } else {
            5
        };
        let minor = step / f64::from(divisions);
        if !step.is_finite() || !minor.is_finite() || minor <= 0.0 {
            return Vec::new();
        }
        let first = if self == Self::Count {
            let base = match origin {
                Coordinate::Integer(value) => i128::from(value),
                _ => origin.value().ceil() as i128,
            };
            let stride = minor as i128;
            base.div_euclid(stride) + i128::from(base.rem_euclid(stride) != 0)
        } else {
            (origin.value() / minor).ceil() as i128
        };
        (0..=80)
            .filter_map(|i| {
                let index = first.checked_add(i128::from(i))?;
                let (value, major) = if self == Self::Count {
                    let integer = index.checked_mul(minor as i128)?;
                    (
                        Coordinate::Integer(i64::try_from(integer).ok()?),
                        integer.rem_euclid(step as i128) == 0,
                    )
                } else {
                    (
                        Coordinate::Scalar(index as f64 * minor),
                        index.rem_euclid(i128::from(divisions)) == 0,
                    )
                };
                let fraction = value.relative_to(origin) / span;
                (0.0..=1.0).contains(&fraction).then_some(Tick {
                    fraction,
                    value,
                    major,
                })
            })
            .collect()
    }
}

pub struct Tick {
    pub fraction: f64,
    pub value: Coordinate,
    pub major: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_axes_keep_useful_density_and_submillisecond_precision() {
        let ticks = Unit::Count.vertical_ticks(Coordinate::Scalar(-11.0), 22.0, 220.0);
        assert!(ticks.iter().filter(|tick| tick.major).count() >= 5);
        assert_eq!(
            Unit::Milliseconds.axis_label(Coordinate::Scalar(0.125), 0.5),
            "0.125"
        );
        assert_eq!(
            Unit::MetersPerSecond.axis_label(Coordinate::Scalar(-0.0), 1.0),
            "0"
        );
        let ticks = Unit::Count.vertical_ticks(Coordinate::Scalar(-13.0), 26.0, 210.0);
        assert!(
            ticks
                .iter()
                .filter(|tick| tick.major)
                .any(|tick| tick.value.value() == 5.0)
        );
        let ticks = Unit::MetersPerSecond.vertical_ticks(Coordinate::Scalar(-0.28), 0.56, 170.0);
        assert!(ticks.iter().filter(|tick| tick.major).count() >= 5);
    }

    #[test]
    fn count_ticks_are_integers_without_duplicate_labels_at_any_zoom() {
        for span in [0.01, 0.5, 2.0, 9.0, 40.0, 2000.0] {
            for origin in [
                Coordinate::Scalar(-2.7),
                Coordinate::Integer((1_i64 << 54) + 3),
            ] {
                let ticks = Unit::Count.ticks(origin, span, 800.0);
                let labels: Vec<_> = ticks
                    .iter()
                    .map(|t| Unit::Count.axis_label(t.value, span))
                    .collect();
                assert!(labels.iter().all(|label| !label.contains('.')));
                assert!(labels.windows(2).all(|pair| pair[0] != pair[1]));
                assert!(
                    ticks
                        .iter()
                        .all(|tick| matches!(tick.value, Coordinate::Integer(_)))
                );
            }
        }
        assert_eq!(
            Unit::Count.value(Coordinate::Integer((1_i64 << 54) + 3)),
            "18014398509481987"
        );
        assert_eq!(Unit::Count.value(Coordinate::Scalar(-0.25)), "0");
        assert_eq!(Unit::Count.value(Coordinate::Scalar(3.75)), "4");
        assert_eq!(
            Unit::Milliseconds.value(Coordinate::Scalar(0.125)),
            "0.125000"
        );
        assert_eq!(Unit::metric(Metric::RawFrequency).symbol(), "Hz");
        assert_eq!(Unit::metric(Metric::VelocityMagnitude).symbol(), "m/s");
    }

    #[test]
    fn histogram_counts_and_percent_keep_separate_units_and_integer_membership() {
        let bin = HistogramBin {
            minimum: -0.5,
            maximum: 0.5,
            count: 1,
            value: 25.0,
        };
        assert_eq!(
            Unit::Count.histogram_range(Metric::Count(clicksync_chart::Axis::X), bin, false),
            "0"
        );
        let mut parameters = ChartParameters::new(Metric::Count(clicksync_chart::Axis::X));
        parameters.histogram = Some(clicksync_chart::HistogramSpec {
            policy: clicksync_chart::HistogramPolicy::Automatic,
            scale: HistogramScale::Percent,
        });
        assert_eq!(
            Unit::axes(&parameters, PlotKind::Histogram),
            [Unit::Count, Unit::Percent]
        );
        assert_eq!(Unit::Percent.value(Coordinate::Scalar(12.5)), "12.500000");
    }

    #[test]
    fn histogram_labels_distinguish_open_tails_and_fractional_counts() {
        let lower = HistogramTails {
            lower: true,
            upper: false,
        };
        let upper = HistogramTails {
            lower: false,
            upper: true,
        };
        let both = HistogramTails {
            lower: true,
            upper: true,
        };
        let bin = HistogramBin {
            minimum: 0.2475,
            maximum: 0.25,
            count: 1,
            value: 1.0,
        };
        let axis = clicksync_chart::Axis::X;
        assert_eq!(Unit::Milliseconds.bin_label(bin, false, lower), "< 0.25");
        assert_eq!(Unit::Milliseconds.bin_label(bin, true, lower), "≤ 0.25");
        assert_eq!(Unit::Milliseconds.bin_label(bin, true, upper), "≥ 0.2475");
        assert_eq!(Unit::Milliseconds.bin_label(bin, true, both), "(−∞, +∞)");
        let fractional = Unit::histogram_metric(Metric::CountTrend(axis));
        assert_eq!(
            fractional.bin_label(bin, false, HistogramTails::default()),
            "[0.2475, 0.25)"
        );
        assert!(fractional.ticks(Coordinate::Scalar(0.2), 0.1, 480.0).len() > 1);
        let discrete = HistogramBin {
            minimum: -1.5,
            maximum: -0.5,
            ..bin
        };
        assert_eq!(Unit::Count.bin_label(discrete, false, lower), "≤ -1");
        assert_eq!(Unit::Count.bin_label(discrete, true, upper), "≥ -1");
        assert_eq!(both.at(&[discrete, bin], discrete), lower);
        assert_eq!(both.at(&[discrete, bin], bin), upper);
        assert_eq!(compact_number(1e-8, 4), "1e-8");
        assert_eq!(compact_number(0.025123, 4), "0.02512");
        assert_eq!(compact_number(-0.0, 4), "0");
    }
}
