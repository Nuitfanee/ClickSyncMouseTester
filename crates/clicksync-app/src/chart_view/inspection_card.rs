//! Shared report and histogram cards. Each payload describes the presented sample or bin.
use super::trajectory_hover::{CardTargets, InspectionMode};
use crate::{
    chart::{ChartResult, DatasetChart, labels::Unit},
    product::METRICS,
    ui::design::{Palette, tabular_display_font, ui_font},
};
use clicksync_chart::{
    Axis, Coordinate, Metric, Point as DataPoint, TimeBasis, analysis::histogram::HistogramBin,
    query::TrajectoryReport,
};
use gpui::{
    App, BorderStyle, Bounds, Font, FontWeight, Pixels, ShapedLine, SharedString, Size, TextRun,
    Window, fill, point, px, quad, rgb, size,
};

type Row = (&'static str, String);

pub(super) struct Card {
    title: &'static str,
    id: String,
    rows: Vec<Row>,
    segment: Option<u32>,
    mode: InspectionMode,
    english: bool,
}

fn tr(english: bool, zh: &'static str, en: &'static str) -> &'static str {
    if english { en } else { zh }
}

fn metric_label(metric: Metric, english: bool) -> &'static str {
    let &(_, zh, en) = METRICS
        .iter()
        .find(|(candidate, _, _)| *candidate == metric)
        .expect("the plot catalog names every metric");
    let zh = match metric {
        Metric::Count(Axis::X) => "水平位移 ΔX",
        Metric::Count(Axis::Y) => "垂直位移 ΔY",
        _ => zh,
    };
    tr(english, zh, en)
}

fn number(unit: Unit, value: Coordinate) -> String {
    // Scalar count metrics include sub-count magnitudes, lengths and rolling averages.
    if unit == Unit::Count
        && let Coordinate::Scalar(n) = value
    {
        let formatted = format!("{n:.4}");
        return formatted
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned();
    }
    unit.readout(value)
}

fn share(count: usize, total: usize) -> String {
    if total == 0 { return "—".into(); }
    if count == total { return "100%".into(); }
    let percent = count as f64 * 100.0 / total as f64;
    if percent >= 99.995 { return ">99.99%".into(); }
    if percent > 0.0 && percent < 0.005 { return "<0.01%".into(); }
    format!("{percent:.2}%")
}

impl Card {
    pub(super) fn report(
        result: &ChartResult,
        dataset: &DatasetChart,
        report: TrajectoryReport,
        index: usize,
        hit: DataPoint,
        group: &str,
        english: bool,
        mode: InspectionMode,
        trajectory_gap: bool,
    ) -> Self {
        let t = |zh, en| tr(english, zh, en);
        let metric = result.request.parameters.metric;
        let unit = Unit::metric(metric);
        let raw_time = result.request.parameters.time_basis == TimeBasis::RawCapture;
        let event = report.event;
        let step_first = matches!(metric, Metric::Trajectory | Metric::DeltaMagnitude);
        let step = || {
            (
                metric_label(Metric::DeltaMagnitude, english),
                format!(
                    "{:.2} count",
                    f64::from(event.delta_x).hypot(f64::from(event.delta_y))
                ),
            )
        };
        let displacement = || {
            (
                t("本次位移", "Displacement"),
                format!("ΔX {}   ΔY {} count", event.delta_x, event.delta_y),
            )
        };
        let mut rows = Vec::with_capacity(7);
        if metric == Metric::Trajectory {
            rows.push(step());
        } else if let Metric::Count(axis) = metric {
            let mut components = [(Axis::X, event.delta_x), (Axis::Y, event.delta_y)];
            let hit_secondary_y = result.request.secondary_metric == Some(Metric::Count(Axis::Y))
                && event.delta_x != event.delta_y
                && hit.y == Coordinate::Integer(i64::from(event.delta_y));
            if axis == Axis::Y || hit_secondary_y {
                components.swap(0, 1);
            }
            for (axis, delta) in components {
                rows.push((
                    metric_label(Metric::Count(axis), english),
                    format!("{delta} count"),
                ));
            }
        } else if let Some(secondary) = result.request.secondary_metric {
            // Both component values belong to this report. Keep the hit axis first.
            let points = dataset.report_points(index);
            if let [x, y] = points.as_slice() {
                let mut pair = [(metric, *x), (secondary, *y)];
                if hit == *y && x != y {
                    pair.swap(0, 1);
                }
                for (metric, p) in pair {
                    rows.push((
                        metric_label(metric, english),
                        format!("{} {}", number(unit, p.y), unit.symbol()),
                    ));
                }
            } else {
                rows.push((
                    metric_label(metric, english),
                    format!("{} {}", number(unit, hit.y), unit.symbol()),
                ));
            }
        } else {
            rows.push((
                if metric == Metric::Interval && !raw_time {
                    t("逻辑报告间隔", "Logical interval")
                } else {
                    metric_label(metric, english)
                },
                format!("{} {}", number(unit, hit.y), unit.symbol()),
            ));
        }
        if step_first {
            rows.push(displacement());
        }
        if !raw_time && metric != Metric::Trajectory {
            rows.push((
                t("逻辑时间", "Logical time"),
                format!("{:.4} ms", hit.x.value()),
            ));
        }
        rows.push((
            t("采集时间", "Capture time"),
            format!("{:.4} ms", report.capture_ms),
        ));
        if metric != Metric::Interval || !raw_time {
            rows.push((
                if raw_time {
                    t("报告间隔", "Report interval")
                } else {
                    t("原始报告间隔", "Raw report interval")
                },
                report
                    .interval_ms
                    .map_or_else(|| "—".into(), |ms| format!("{ms:.4} ms")),
            ));
        }
        rows.push((
            t("累计位置", "Position"),
            format!(
                "X {}   Y {} count",
                event.session_cumulative_x, event.session_cumulative_y
            ),
        ));
        if !step_first {
            if !matches!(metric, Metric::Count(_)) {
                rows.push(displacement());
            }
            rows.push(step());
        }
        Self {
            title: if trajectory_gap {
                t("轨迹空隙", "Trajectory gap")
            } else {
                t("报告详情", "Report details")
            },
            id: format!("{group}  #{index}"),
            rows,
            segment: Some(event.session_segment_id),
            mode,
            english,
        }
    }

    pub(super) fn bin(
        result: &ChartResult,
        dataset: &DatasetChart,
        bin: HistogramBin,
        group: &str,
        english: bool,
        mode: InspectionMode,
    ) -> Self {
        let t = |zh, en| tr(english, zh, en);
        let metric = result.request.parameters.metric;
        let unit = Unit::metric(metric);
        let (bins, tails) = result.histogram_axis();
        let range = unit.histogram_range_with_tails(
            metric, bin, dataset.histogram.last() == Some(&bin), tails.at(bins, bin),
        );
        let mut total = 0;
        let mut cumulative = 0;
        for class in &dataset.histogram {
            total += class.count;
            if class.minimum <= bin.minimum {
                cumulative += class.count;
            }
        }
        Self {
            title: t("分箱详情", "Bin details"),
            id: group.to_string(),
            rows: vec![
                (
                    metric_label(metric, english),
                    format!("{range} {}", unit.symbol()),
                ),
                (t("样本数", "Samples"), bin.count.to_string()),
                (t("本箱占比", "Bin share"), share(bin.count, total)),
                (t("累计占比", "Cumulative share"), share(cumulative, total)),
            ],
            segment: None,
            mode,
            english,
        }
    }

    pub(super) fn layout(self, pane: Size<Pixels>, palette: Palette, window: &Window) -> Layout {
        let t = |zh, en| tr(self.english, zh, en);
        let heading = Font {
            weight: FontWeight::SEMIBOLD,
            ..ui_font()
        };
        let shape_ui = |s: SharedString, color| shape(s, ui_font(), 12.0, color, window);
        let mut rows: Vec<_> = self
            .rows
            .into_iter()
            .map(|(label, value)| {
                (
                    shape_ui(label.into(), palette.muted),
                    shape(
                        value.into(),
                        tabular_display_font(),
                        12.5,
                        palette.text,
                        window,
                    ),
                )
            })
            .collect();
        let mut add_label = None;
        let mut remove_label = None;
        let mut footer_width = px(0.0);
        let subtitle = self.segment.map(|n| {
            let add = shape_ui(t("＋ 标记", "+ Mark").into(), palette.accent);
            let mut remove = shape_ui(t("删除标记", "Delete mark").into(), palette.text);
            let segment = shape_ui(format!("{} {n}", t("采集段", "Segment")).into(), palette.muted);
            let available = (pane.width - px(28.0)).max(px(1.0));
            let action_width = |remove: &ShapedLine| add.width.max(remove.width) + px(10.0);
            let gap = px(6.0);
            if segment.width + gap + action_width(&remove) > available {
                remove = shape_ui(t("删除", "Delete").into(), palette.text);
            }
            // Shape the possible actions on hover as well so a click does not resize the card.
            footer_width = action_width(&remove);
            let segment = if segment.width + gap + footer_width <= available {
                segment
            } else {
                shape_ui(format!("{} {n}", t("段", "Seg.")).into(), palette.muted)
            };
            footer_width += segment.width + gap;
            if let InspectionMode::Locked { mark } = self.mode {
                if let Some(number) = mark {
                    remove_label = Some((number, remove));
                } else {
                    add_label = Some(add);
                }
            }
            segment
        });
        let title = shape(self.title.into(), heading, 12.5, palette.text, window);
        let id = shape(
            self.id.into(),
            tabular_display_font(),
            12.5,
            palette.text,
            window,
        );
        let min_width = (title.width + px(24.0) + id.width).max(px(174.0));
        let width_of = |row: &(ShapedLine, ShapedLine)| row.0.width + px(15.0) + row.1.width;
        let max_height = pane.height - px(8.0);
        let foot = if subtitle.is_some() { px(27.0) } else { px(0.0) };
        let compact = px(34.0 + rows.len() as f32 * 19.0) + foot > max_height;
        // Short monitor panes can place their fields in two columns instead of reducing type.
        let count = rows.len().div_ceil(2);
        let col_width =
            |part: &[(ShapedLine, ShapedLine)]| part.iter().map(width_of).max().unwrap_or_default();
        let two_columns = compact
            && rows.len() > 3
            && col_width(&rows[..count]) + col_width(&rows[count..]) + px(50.0) <= pane.width;
        let columns = if two_columns {
            let second = rows.split_off(count);
            vec![rows, second]
        } else {
            vec![rows]
        };
        let widths: Vec<_> = columns.iter().map(|column| col_width(column)).collect();
        let rows_width = widths.iter().copied().fold(px(0.0), |a, b| a + b)
            + if two_columns { px(18.0) } else { px(0.0) };
        let width = (min_width.max(rows_width).max(footer_width) + px(20.0))
            .min((pane.width - px(8.0)).max(px(1.0)));
        let header = if compact { px(24.0) } else { px(28.0) };
        let row_count = columns[0].len() as f32;
        let row = ((max_height - header - foot - px(6.0)) / row_count).clamp(px(15.0), px(19.0));
        let height = header + row * row_count + foot + px(6.0);
        Layout {
            title,
            id,
            columns,
            widths,
            subtitle,
            add_label,
            remove_label,
            extent: size(width, height),
            header,
            row,
            foot,
        }
    }
}

pub(super) fn shape(
    text: SharedString,
    font: Font,
    text_size: f32,
    color: u32,
    window: &Window,
) -> ShapedLine {
    let run = TextRun {
        len: text.len(),
        font,
        color: rgb(color).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(text, px(text_size), &[run], None)
}

pub(super) struct Layout {
    title: ShapedLine,
    id: ShapedLine,
    columns: Vec<Vec<(ShapedLine, ShapedLine)>>,
    widths: Vec<Pixels>,
    subtitle: Option<ShapedLine>,
    add_label: Option<ShapedLine>,
    remove_label: Option<(usize, ShapedLine)>,
    extent: Size<Pixels>,
    header: Pixels,
    row: Pixels,
    foot: Pixels,
}

impl Layout {
    pub(super) fn size(&self) -> Size<Pixels> {
        self.extent
    }

    pub(super) fn paint(
        &self,
        bounds: Bounds<Pixels>,
        accent: u32,
        palette: Palette,
        window: &mut Window,
        cx: &mut App,
    ) -> CardTargets {
        window.paint_quad(quad(
            bounds,
            px(6.0),
            rgb(palette.panel),
            px(1.0),
            rgb(palette.hairline),
            BorderStyle::Solid,
        ));
        let left = bounds.left() + px(10.0);
        let right = bounds.right() - px(10.0);
        let header = bounds.top() + self.header;
        let foot = bounds.bottom() - self.foot;
        for y in std::iter::once(header).chain(self.subtitle.as_ref().map(|_| foot)) {
            window.paint_quad(fill(
                Bounds::new(point(left, y), size(right - left, px(1.0))),
                rgb(palette.hairline),
            ));
        }
        let dot = Bounds::new(
            point(left, bounds.top() + self.header * 0.5 - px(3.0)),
            size(px(6.0), px(6.0)),
        );
        window.paint_quad(fill(dot, rgb(accent)).corner_radii(px(3.0)));
        let draw = |line: &ShapedLine, x, y, h, window: &mut Window, cx: &mut App| {
            let _ = line.paint(point(x, y), h, window, cx);
        };
        draw(
            &self.title,
            left + px(12.0),
            bounds.top(),
            self.header,
            window,
            cx,
        );
        draw(
            &self.id,
            right - self.id.width,
            bounds.top(),
            self.header,
            window,
            cx,
        );
        let mut x = left;
        for (column_index, column) in self.columns.iter().enumerate() {
            let end = if column_index + 1 == self.columns.len() {
                right
            } else {
                x + self.widths[column_index]
            };
            for (i, (label, value)) in column.iter().enumerate() {
                let y = header + px(3.0) + self.row * i as f32;
                draw(label, x, y, self.row, window, cx);
                draw(value, end - value.width, y, self.row, window, cx);
            }
            x = end + px(18.0);
        }
        let mut targets = CardTargets {
            bounds,
            add_mark: None,
            remove_mark: None,
            #[cfg(feature = "ui-restoration-probe")]
            id: self.id.text.clone(),
        };
        if let Some(segment) = &self.subtitle {
            draw(segment, left, foot, self.foot, window, cx);
        }
        let mut button = |label: &ShapedLine| {
            let area = Bounds::new(
                point(right - label.width - px(10.0), foot + px(2.0)),
                size(label.width + px(10.0), self.foot - px(4.0)),
            );
            if area.contains(&window.mouse_position()) {
                window.paint_quad(fill(area, rgb(palette.control_selected)).corner_radii(px(3.0)));
            }
            draw(label, area.left() + px(5.0), foot, self.foot, window, cx);
            area
        };
        if let Some((number, label)) = &self.remove_label {
            targets.remove_mark = Some((*number, button(label)));
        } else {
            targets.add_mark = self.add_label.as_ref().map(button);
        }
        targets
    }
}
