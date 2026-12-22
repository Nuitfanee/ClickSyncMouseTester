use crate::chart::{DatasetChart, gaps::GapIndex};
use super::{ChartView, ReportMarkBadge};
use clicksync_chart::{Point as DataPoint, gpu::Viewport};
use gpui::{Bounds, Pixels, Point};

const LINE_HIT_RADIUS: f64 = 4.0;
const END_HIT_RADIUS: f64 = 6.0;

impl ReportMarkBadge {
    // The directory is shared across panes. Only this pane's published index
    // determines which reports are drawn and picked as trajectory gaps here.
    pub(super) fn in_trajectory_layer(self, dataset: &DatasetChart) -> bool {
        self.trajectory_gap && self.key == dataset.device_key && dataset.gaps.as_ref().is_some_and(|gaps| {
            gaps.trajectory_source_indices().binary_search(&self.index).is_ok()
        })
    }
}

impl ChartView {
    pub(crate) fn visible_trajectory_gap(&self, index: usize) -> bool {
        let Some(frame) = self.displayed.as_ref().filter(|_| self.trajectory) else {
            return false;
        };
        let dataset = &frame.result.datasets[self.dataset];
        self.inspection.visible_badge(dataset.device_key, index)
            .is_some_and(|badge| badge.in_trajectory_layer(dataset))
    }

    pub(crate) fn trajectory_gap_at(&self, position: Point<Pixels>) -> Option<(u32, usize)> {
        let hit = self.trajectory_gap_hit(position)?;
        Some((self.displayed.as_ref()?.result.datasets[self.dataset].device_key, hit.report.0))
    }

    pub(super) fn trajectory_gap_hit(&self, position: Point<Pixels>) -> Option<GapHit> {
        if !self.trajectory || !self.bounds.contains(&position)
            || (self.inspection.mode.is_locked() && self.inspection_card_bounds().is_some_and(|b| b.contains(&position)))
        {
            return None;
        }
        let presentation = self.displayed.as_ref()?;
        let dataset = &presentation.result.datasets[self.dataset];
        if let Some(mark) = self.inspection.badge_at(position) {
            if !mark.in_trajectory_layer(dataset) {
                return None;
            }
            let end = presentation.result.trajectory_report(mark.key, mark.index)?.event;
            let point = DataPoint {
                x: clicksync_chart::Coordinate::Integer(end.session_cumulative_x),
                y: clicksync_chart::Coordinate::Integer(end.session_cumulative_y),
            };
            return Some(GapHit { report: (mark.index, point), distance_squared: 0.0 });
        }
        let viewport = self.paint_viewport(presentation);
        let width = f64::from(f32::from(self.bounds.size.width));
        let height = f64::from(f32::from(self.bounds.size.height));
        let x = f64::from(f32::from(position.x - self.bounds.left())) / width;
        let y = f64::from(f32::from(position.y - self.bounds.top())) / height;
        let cursor = [x * viewport.width, presentation.layer.version.spec.y_fraction(y) * viewport.height];
        let scale = [width / viewport.width, height / viewport.height];
        pick(dataset.gaps.as_deref()?, viewport, cursor, scale, |i| {
            self.inspection.visible_badge(dataset.device_key, i)
                .is_some_and(|badge| badge.trajectory_gap)
        })
    }
}

pub(super) struct NumberedStep {
    pub(super) number: usize,
    pub(super) from: DataPoint,
    pub(super) to: DataPoint,
}

pub(super) fn visible_steps(
    dataset: &DatasetChart,
    viewport: Viewport,
    plot: Bounds<Pixels>,
    all_visible: bool,
    badge: impl Fn(usize) -> Option<ReportMarkBadge>,
) -> Vec<NumberedStep> {
    let mut steps = Vec::new();
    let range = [[0.0; 2], [viewport.width, viewport.height]];
    let tolerance = [
        viewport.width / f64::from(f32::from(plot.size.width)),
        viewport.height / f64::from(f32::from(plot.size.height)),
    ];
    let Some(index) = dataset.gaps.as_ref() else { return steps };
    let visit = |step: crate::chart::gaps::Endpoint| {
        if let Some(mark) = badge(step.source_index).filter(|mark| mark.trajectory_gap) {
            steps.push(NumberedStep {
                number: mark.number,
                from: step.previous_point(),
                to: step.point(),
            });
        }
    };
    if all_visible {
        index.trajectory.visit_distinct_segments(viewport.origin, range, tolerance, visit);
    } else {
        // The representative of a coincident or subpixel cluster can itself be hidden.
        index.trajectory.visit_reports(viewport.origin, range, visit);
    }
    steps
}

/// Both endpoints are relative to the pointer in screen pixels.
fn line_distance_squared(from: [f64; 2], to: [f64; 2]) -> f64 {
    let dx = to[0] - from[0];
    let dy = to[1] - from[1];
    let length_squared = dx * dx + dy * dy;
    let fraction = if length_squared > 0.0 {
        (-(from[0] * dx + from[1] * dy) / length_squared).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let x = dx.mul_add(fraction, from[0]);
    let y = dy.mul_add(fraction, from[1]);
    x * x + y * y
}

pub(super) fn touches_line(pointer: Point<Pixels>, from: Point<Pixels>, to: Point<Pixels>) -> bool {
    let relative = |at: Point<Pixels>| {
        [
            f64::from(f32::from(at.x - pointer.x)),
            f64::from(f32::from(at.y - pointer.y)),
        ]
    };
    line_distance_squared(relative(from), relative(to)) <= LINE_HIT_RADIUS * LINE_HIT_RADIUS
}

pub(super) struct GapHit {
    pub(super) report: (usize, DataPoint),
    pub(super) distance_squared: f64,
}

/// The incoming segment and its endpoint both select the report that completed the step.
pub(super) fn pick(
    index: &GapIndex,
    viewport: Viewport,
    cursor: [f64; 2],
    scale: [f64; 2],
    visible: impl Fn(usize) -> bool,
) -> Option<GapHit> {
    let span = [viewport.width, viewport.height];
    let range = [
        std::array::from_fn(|i| (cursor[i] - END_HIT_RADIUS / scale[i]).max(0.0)),
        std::array::from_fn(|i| (cursor[i] + END_HIT_RADIUS / scale[i]).min(span[i])),
    ];
    let relative = |point: DataPoint| {
        [
            (point.x.relative_to(viewport.origin.x) - cursor[0]) * scale[0],
            (point.y.relative_to(viewport.origin.y) - cursor[1]) * scale[1],
        ]
    };
    let mut best = None;
    index
        .trajectory
        .visit_reports(viewport.origin, range, |step| {
            if !visible(step.source_index) {
                return;
            }
            let point = step.point();
            let to = relative(point);
            let end_distance = to[0] * to[0] + to[1] * to[1];
            let distance = line_distance_squared(relative(step.previous_point()), to);
            if distance > LINE_HIT_RADIUS * LINE_HIT_RADIUS
                && end_distance > END_HIT_RADIUS * END_HIT_RADIUS
            {
                return;
            }
            // At the shared endpoint of consecutive steps, prefer its ending report.
            let rank = (distance, end_distance, step.source_index);
            if best.is_none_or(|(old, _)| rank < old) {
                best = Some((rank, point));
            }
        });
    best.map(|((distance_squared, _, index), point)| GapHit {
        report: (index, point),
        distance_squared,
    })
}
