use super::percentile;
use crate::{HistogramLayout, Metric};

/// Per-device central ranges are united before choosing a common width. A device
/// with fewer reports can therefore still contribute a distinct mode to the plot.
pub(crate) fn layout(
    metric: Metric,
    groups: impl IntoIterator<Item = impl Iterator<Item = f64>>,
) -> Option<HistogramLayout> {
    let discrete = matches!(metric, Metric::Count(_) | Metric::Cumulative(_));
    let mut values = Vec::new();
    let mut raw = [f64::INFINITY, f64::NEG_INFINITY];
    let mut body = raw;
    for group in groups {
        let start = values.len();
        values.extend(group.filter(|value| value.is_finite()));
        let samples = &mut values[start..];
        if samples.is_empty() {
            continue;
        }
        let limits = samples
            .iter()
            .fold([f64::INFINITY, f64::NEG_INFINITY], |[lo, hi], &v| {
                [lo.min(v), hi.max(v)]
            });
        let central = central_range(samples, limits, discrete);
        raw = [raw[0].min(limits[0]), raw[1].max(limits[1])];
        body = [body[0].min(central[0]), body[1].max(central[1])];
    }
    if values.is_empty() {
        return None;
    }
    let [lo, hi] = body;
    let open_left = raw[0] < lo;
    let open_right = raw[1] > hi;
    // Leave slots for alignment to a natural step and for both unbounded tails.
    let max_body_bins = 92.0;
    let resolution = (lo.abs().max(hi.abs()) * f64::EPSILON * 2.0).max(f64::MIN_POSITIVE);
    let (mut minimum, width, mut bins) = if discrete {
        let width = nice_width(
            ((hi.ceil() - lo.floor() + 1.0) / max_body_bins)
                .max(1.0)
                .max(resolution),
        )
        .ceil();
        let first = (lo.floor() / width).floor();
        let last = (hi.ceil() / width).floor();
        (first * width - 0.5, width, (last - first) as usize + 1)
    } else if lo == hi {
        // A constant is a single observed value. Give its occupied bin context at
        // the scale of that value (including sub-millisecond intervals).
        let width = nice_width((lo.abs() * 0.02).max(0.000001));
        let mut minimum = lo - 2.5 * width;
        if !matches!(metric, Metric::CountTrend(_)) && lo >= 0.0 {
            minimum = minimum.max(0.0);
        }
        (minimum, width, 5)
    } else {
        let span = hi - lo;
        let iqr = percentile(&mut values, 0.75) - percentile(&mut values, 0.25);
        let n = values.len() as f64;
        let estimate = if iqr > 0.0 {
            2.0 * iqr / n.cbrt()
        } else {
            span / n.sqrt()
        };
        let width = nice_width(
            estimate
                .clamp(span / max_body_bins, span / n.clamp(1.0, 8.0))
                .max(resolution),
        );
        let minimum = (lo / width).floor() * width;
        let mut bins = ((hi - minimum) / width).ceil().max(1.0) as usize;
        if open_right && minimum + bins as f64 * width <= hi {
            bins += 1;
        }
        (minimum, width, bins)
    };
    // An open end bin occupies one normal-width slot. Its printed threshold is
    // the inner edge, so every central observation retains a finite regular bin.
    if open_left || minimum > raw[0] {
        minimum -= width;
        bins += 1;
    }
    if open_right || minimum + bins as f64 * width < raw[1] {
        bins += 1;
    }
    let grid = HistogramLayout {
        minimum,
        maximum: minimum + bins as f64 * width,
        width,
        bins,
    };
    grid.is_valid().then_some(grid)
}

fn central_range(samples: &mut [f64], limits: [f64; 2], discrete: bool) -> [f64; 2] {
    // With fewer than 100 reports, a single observation is more than 1% of the
    // group. Show its measured span rather than making a tail judgment.
    if samples.len() < 100 || limits[0] == limits[1] {
        return limits;
    }
    let lo = percentile(samples, 0.01);
    let hi = percentile(samples, 0.99);
    // Quantized clocks can put even P1 and P99 at exactly the same value.
    let local_step = if discrete {
        1.0
    } else {
        (lo.abs().max(hi.abs()) * 0.02).max(0.000001)
    };
    let span = (hi - lo).max(local_step);
    let margin = span * 0.125;
    [
        if lo - limits[0] > span {
            lo - margin
        } else {
            limits[0]
        },
        if limits[1] - hi > span {
            hi + margin
        } else {
            limits[1]
        },
    ]
}

fn nice_width(width: f64) -> f64 {
    let power = 10.0_f64.powf(width.log10().floor());
    let ratio = width / power;
    let step = [1.0, 2.0, 2.5, 5.0, 10.0]
        .into_iter()
        .find(|&step| step >= ratio)
        .unwrap_or(10.0);
    step * power
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Axis, HistogramScale, analysis::histogram::Histogram};

    #[test]
    fn tight_interval_mode_and_two_tails_keep_counts_and_resolve_jitter() {
        let mut times: Vec<_> = (0..10_000)
            .map(|n| 0.24 + (n % 21) as f64 * 0.001)
            .collect();
        times.extend([0.05, 25.0, f64::NAN]);
        let grid = layout(Metric::Interval, [times.iter().copied()]).unwrap();
        let data = Histogram::from_values(times.iter().copied(), grid, HistogramScale::Percent)
            .unwrap()
            .data();
        assert_eq!(data.extent, Some([0.05, 25.0]));
        assert!(grid.minimum > 0.05 && grid.maximum < 25.0);
        assert_eq!(data.bins.first().unwrap().count, 1);
        assert_eq!(data.bins.last().unwrap().count, 1);
        assert!(data.bins.iter().filter(|bin| bin.count > 1).count() >= 8);
        assert_eq!(data.bins.iter().map(|bin| bin.count).sum::<usize>(), 10_002);
        assert!((data.bins.iter().map(|bin| bin.value).sum::<f64>() - 100.0).abs() < 1e-10);
        for (slot, neighbors) in data.bins.windows(2).enumerate() {
            let boundary = neighbors[0].maximum;
            assert_eq!(neighbors[1].minimum, boundary);
            assert_eq!(grid.index(boundary.next_down()), slot);
            assert_eq!(grid.index(boundary), slot + 1);
            assert_eq!(grid.index(boundary.next_up()), slot + 1);
        }
        assert_eq!(grid.index(grid.maximum), grid.bins - 1);
    }

    #[test]
    fn smaller_comparison_group_keeps_its_mode_and_denominator() {
        let a = vec![0.25; 12_000];
        let b = [1.0, 1.0, 0.9, 1.1];
        let grid = layout(Metric::Interval, [a.iter().copied(), b.iter().copied()]).unwrap();
        assert!(grid.minimum <= 0.25 && grid.maximum >= 1.1);
        for group in [&a[..], &b[..]] {
            let histogram =
                Histogram::from_values(group.iter().copied(), grid, HistogramScale::Percent)
                    .unwrap();
            assert_eq!(histogram.valid_samples, group.len());
            assert_eq!(histogram.counts.iter().sum::<usize>(), group.len());
            assert!(
                (histogram.bins().iter().map(|bin| bin.value).sum::<f64>() - 100.0).abs() < 1e-9
            );
        }
    }

    #[test]
    fn shared_grid_resolves_two_jitter_peaks_with_isolated_reports_on_both_sides() {
        // B has fewer samples and twice A's jitter. Its 0.05 ms minimum is just
        // over one P1–P99 span below P1, separated from every normal report.
        let device = |center: f64, step: f64, repeats: usize, tail: usize| {
            let mut values = Vec::new();
            for _ in 0..repeats {
                for left in -5..=5 {
                    for right in -5..=5 {
                        values.push(center + f64::from(left + right) * step);
                    }
                }
            }
            values.extend(std::iter::repeat_n(0.05, tail));
            values.extend(std::iter::repeat_n(18.5, tail));
            values
        };
        let a = device(0.24, 0.0035, 96, 5);
        let b = device(0.26, 0.007, 48, 3);
        let grid = layout(Metric::Interval, [a.iter().copied(), b.iter().copied()]).unwrap();
        assert!(grid.minimum > 0.15 && grid.maximum < 0.36 && grid.width <= 0.005);
        assert_ne!(grid.index(0.24), grid.index(0.26));
        for (samples, mode, tail) in [(&a, 0.24, 5), (&b, 0.26, 3)] {
            let histogram =
                Histogram::from_values(samples.iter().copied(), grid, HistogramScale::Percent)
                    .unwrap();
            let bins = histogram.bins();
            assert_eq!(bins.first().unwrap().count, tail);
            assert_eq!(bins.last().unwrap().count, tail);
            assert_eq!(
                bins.iter().map(|bin| bin.count).max(),
                Some(bins[grid.index(mode)].count)
            );
            assert_eq!(histogram.valid_samples, samples.len());
            assert!((bins.iter().map(|bin| bin.value).sum::<f64>() - 100.0).abs() < 1e-10);
        }
    }

    #[test]
    fn signed_counts_and_cumulative_coordinates_keep_whole_steps_and_direction() {
        for (metric, base) in [
            (Metric::Count(Axis::X), 0.0),
            (Metric::Cumulative(Axis::Y), 5e9),
        ] {
            let mut values: Vec<_> = (0..2_000).map(|i| base + (i % 9) as f64 - 4.0).collect();
            values.extend([base - 40_000.0, base + 30_000.0]);
            let grid = layout(metric, [values.iter().copied()]).unwrap();
            assert_eq!(grid.width, 1.0);
            assert_eq!((grid.minimum - base).fract().abs(), 0.5);
            assert_eq!(grid.index(base - 4.0) + 8, grid.index(base + 4.0));
            assert!(grid.index(base - 4.0) > 0 && grid.index(base + 4.0) < grid.bins - 1);
        }
        let broad: Vec<_> = (-300..=300).map(f64::from).collect();
        let grid = layout(Metric::Count(Axis::X), [broad.iter().copied()]).unwrap();
        assert!(grid.minimum <= -300.0 && grid.maximum >= 300.0 && grid.bins <= 96);
        assert_eq!(grid.width.fract(), 0.0);
    }

    #[test]
    fn constants_sparse_data_and_absent_groups_remain_finite_and_honest() {
        assert_eq!(layout(Metric::Interval, [std::iter::once(f64::NAN)]), None);
        let times = [0.01, 0.25, 10.0];
        let full = layout(Metric::Interval, [times.iter().copied()]).unwrap();
        assert!(full.minimum <= 0.01 && full.maximum >= 10.0);
        let steady = layout(Metric::Interval, [std::iter::repeat_n(0.125, 2_000)]).unwrap();
        assert!(steady.minimum >= 0.0 && steady.minimum < 0.125 && steady.maximum > 0.125);
        let mut quantized = vec![0.125; 2_000];
        quantized.push(2.0);
        let with_tail = layout(Metric::Interval, [quantized.iter().copied()]).unwrap();
        assert!(with_tail.maximum < 2.0 && with_tail.index(0.125) < with_tail.bins - 1);
    }

    #[test]
    fn frozen_bins_keep_actual_velocity_extrema_when_a_revised_peak_disappears() {
        use crate::{Coordinate, HistogramPolicy, HistogramSpec, Point, Sample, Work};
        let metric = Metric::Velocity(Axis::X);
        let scale = HistogramScale::Count;
        let grid = layout(metric, [[0.1, 0.25, 0.4].into_iter()]).unwrap();
        let spec = HistogramSpec {
            policy: HistogramPolicy::Fixed(grid),
            scale,
        };
        let mut histogram = Histogram::new(scale);
        let mut work = Work::default();
        let samples = |values: &[f64]| {
            values
                .iter()
                .enumerate()
                .map(|(source_index, &v)| Sample {
                    source_index,
                    segment_id: 0,
                    point: Point {
                        x: Coordinate::Integer(source_index as i64),
                        y: Coordinate::Scalar(v),
                    },
                })
                .collect::<Vec<_>>()
        };
        let first = samples(&[-0.25, 0.2, -1.0]);
        histogram.update(spec, metric, &first, &[], &[0.25, 0.2, 1.0], &mut work);
        assert_eq!(histogram.extent, Some([0.2, 1.0]));
        let revised = samples(&[-0.25, 0.2, -0.22]);
        histogram.update(spec, metric, &revised, &[1.0], &[0.22], &mut work);
        assert_eq!(histogram.extent, Some([0.2, 0.25]));
        assert_eq!(histogram.valid_samples, 3);
        assert_eq!(histogram.layout, Some(grid));
    }
}
