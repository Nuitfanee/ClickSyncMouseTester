use crate::chart::{
    ChartResult, DatasetChart,
    labels::{Unit, compact_number},
};
use clicksync_chart::{
    Axis, Coordinate, Metric,
    analysis::detail::{DetailStatistics, Statistic, StatisticKind, StatisticUnit, StatisticValue},
};

fn label(kind: StatisticKind, axis: Option<Axis>, metric: Metric, english: bool) -> String {
    use StatisticKind as K;
    let (zh, en) = match kind {
        K::Samples => ("有效样本数", "Valid samples"),
        K::Mean => ("均值", "Mean"),
        K::StandardDeviation => ("标准差", "Std. deviation"),
        K::P05 => ("P5", "P5"),
        K::P95 => ("P95", "P95"),
        K::P99 => ("P99", "P99"),
        K::Maximum => ("最大值", "Maximum"),
        K::MeanAbsolute => ("平均绝对值", "Mean absolute"),
        K::PeakAbsolute => ("绝对峰值", "Absolute peak"),
        K::AbsoluteTravel => ("轴向总路程", "Axis travel"),
        K::Span => ("坐标跨度", "Coordinate span"),
        K::PathLength => ("累计路程", "Total travel"),
        K::Width => ("横向覆盖", "X coverage"),
        K::Height => ("纵向覆盖", "Y coverage"),
        K::ModalRange => ("最常见区间", "Modal bin"),
        K::ModalShare => ("该区间占比", "Modal share"),
    };
    let name = if english { en } else { zh };
    match axis {
        Some(axis) => {
            let [x, y] = crate::product::axis_symbols(metric);
            format!("{} {name}", if axis == Axis::X { x } else { y })
        }
        None => name.into(),
    }
}

fn value(value: Option<StatisticValue>, unit: StatisticUnit) -> String {
    let Some(value) = value else {
        return "—".into();
    };
    let (display, symbol) = match unit {
        StatisticUnit::Number => (None, ""),
        StatisticUnit::Counts => (Some(Unit::Count), "count"),
        StatisticUnit::Milliseconds => (Some(Unit::Milliseconds), "ms"),
        StatisticUnit::Hertz => (Some(Unit::Hertz), "Hz"),
        StatisticUnit::MetersPerSecond => (Some(Unit::MetersPerSecond), "m/s"),
        StatisticUnit::Percent => (Some(Unit::Percent), "%"),
    };
    let text = match value {
        StatisticValue::Integer(value) => value.to_string(),
        StatisticValue::Scalar(value) => display
            .unwrap_or(Unit::Count)
            .readout(Coordinate::Scalar(value)),
    };
    if symbol.is_empty() {
        text
    } else {
        format!("{text} {symbol}")
    }
}

fn observed_range(metric: Metric, [low, high]: [f64; 2]) -> String {
    let unit = Unit::metric(metric).symbol();
    let format = |v: f64, digits| {
        if matches!(metric, Metric::Count(_) | Metric::Cumulative(_)) {
            v.to_string()
        } else {
            compact_number(v, digits)
        }
    };
    if low == high {
        return format!("{} {unit}", format(low, 5));
    }
    for digits in 5..=15 {
        let (first, last) = (format(low, digits), format(high, digits));
        if first != last {
            return format!("{first} – {last} {unit}");
        }
    }
    format!("{low} – {high} {unit}")
}

pub(super) fn rows(
    statistics: &DetailStatistics,
    dataset: &DatasetChart,
    result: &ChartResult,
    english: bool,
) -> Vec<(String, String)> {
    let metric = result.request.parameters.metric;
    let unit = Unit::metric(metric);
    let summary_row = |row: &Statistic| {
        let number = match (dataset.histogram_statistics, row.value) {
            (Some(_), Some(StatisticValue::Scalar(number))) => {
                format!("{} {}", compact_number(number, 4), unit.symbol())
            }
            _ => value(row.value, row.unit),
        };
        (label(row.kind, row.axis, metric, english), number)
    };
    let mut summary = statistics.rows.iter().map(summary_row);
    let Some(histogram) = dataset.histogram_statistics else {
        return summary.collect();
    };
    let mut rows: Vec<_> = summary.by_ref().take(1).collect(); // Valid sample count
    let bins = &dataset.histogram;
    let (_, tails) = result.histogram_axis();
    let bin_range = |index: usize| {
        let bin = bins[index];
        unit.histogram_range_with_tails(metric, bin, index + 1 == bins.len(), tails.at(bins, bin))
    };
    if let Some(extent) = dataset.histogram_extent {
        rows.push((
            (if english {
                "Observed range"
            } else {
                "实测范围"
            })
            .into(),
            observed_range(metric, extent),
        ));
    }
    if statistics.displacement_directions.is_none() {
        let (percent, tail) = match metric {
            Metric::Interval | Metric::IntervalTrend => (99, histogram.p99_bin),
            Metric::Frequency | Metric::RawFrequency => (5, histogram.p05_bin),
            _ => (95, histogram.p95_bin),
        };
        for (percent, index) in [(50, histogram.p50_bin), (percent, tail)] {
            let label = if english {
                format!("P{percent} bin")
            } else {
                format!("P{percent} 分位箱")
            };
            rows.push((label, format!("{} {}", bin_range(index), unit.symbol())));
        }
    }
    rows.extend(summary);
    let modal = histogram.modal_bin;
    rows.push((
        label(StatisticKind::ModalRange, None, metric, english),
        format!(
            "{} {}",
            unit.histogram_range_with_tails(metric, modal, histogram.last, tails.at(bins, modal)),
            unit.symbol()
        ),
    ));
    rows.push((
        label(StatisticKind::ModalShare, None, metric, english),
        format!("{}%", compact_number(histogram.modal_share, 3)),
    ));
    rows
}

pub(super) fn direction_shares(
    counts: [usize; 3],
    samples: usize,
    english: bool,
    palette: crate::ui::design::Palette,
) -> gpui::Div {
    use gpui::{FontWeight, div, prelude::*, px, rgb};
    let labels = if english {
        ["Negative", "Zero", "Positive"]
    } else {
        ["负向", "零位移", "正向"]
    };
    let mut group = div().flex().justify_between().gap(px(4.0)).pt(px(3.0));
    for (label, count) in labels.into_iter().zip(counts) {
        let share = compact_number(count as f64 * 100.0 / samples as f64, 3);
        group = group.child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(div().text_color(rgb(palette.muted)).child(label))
                .child(
                    div()
                        .font_family(crate::ui::design::DISPLAY_FONT)
                        .font_weight(FontWeight::MEDIUM)
                        .child(format!("{share}%")),
                ),
        );
    }
    group
}

pub(super) fn explanation(metric: Metric, histogram: bool, english: bool) -> Option<&'static str> {
    if histogram {
        return None;
    }
    let (zh, en) = match metric {
        Metric::Trajectory | Metric::PathLength => (
            "路程累加所选报告的位移。",
            "Travel sums selected report deltas.",
        ),
        Metric::Velocity(_) | Metric::VelocityMagnitude | Metric::PathSpeed => (
            "按滤波后的样本统计，非时长加权。",
            "Filtered samples; not time-weighted.",
        ),
        Metric::IntervalTrend | Metric::Frequency | Metric::CountTrend(_) => {
            ("统计平滑后的样本。", "Summarizes smoothed samples.")
        }
        Metric::RawFrequency => (
            "逐报告 Hz 的均值，并非整体报告率。",
            "Mean per-report Hz, not the overall report rate.",
        ),
        Metric::Count(_) | Metric::DeltaMagnitude | Metric::Cumulative(_) | Metric::Interval => {
            return None;
        }
    };
    Some(if english { en } else { zh })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_integer_and_units_do_not_pass_through_float_conversion() {
        assert_eq!(
            value(
                Some(StatisticValue::Integer(9_007_199_254_740_993)),
                StatisticUnit::Counts
            ),
            "9007199254740993 count"
        );
        assert_eq!(
            value(
                Some(StatisticValue::Scalar(12.5)),
                StatisticUnit::MetersPerSecond
            ),
            "12.5 m/s"
        );
        assert_eq!(value(None, StatisticUnit::Percent), "—");
        assert_eq!(
            label(
                StatisticKind::PeakAbsolute,
                Some(Axis::Y),
                Metric::Velocity(Axis::Y),
                false
            ),
            "Y 绝对峰值"
        );
        assert_eq!(
            label(
                StatisticKind::PeakAbsolute,
                Some(Axis::Y),
                Metric::Count(Axis::X),
                false
            ),
            "ΔY 绝对峰值"
        );
        assert_eq!(
            label(
                StatisticKind::Mean,
                Some(Axis::X),
                Metric::Cumulative(Axis::X),
                true
            ),
            "X Mean"
        );
    }
}
