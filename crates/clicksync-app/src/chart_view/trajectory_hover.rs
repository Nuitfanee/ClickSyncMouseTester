//! Indexed report selection and foreground overlays shared by all workspace plots.
mod placement;
mod badges;
pub(crate) use badges::ReportBadges;
mod mark_ink;

use super::{ChartView, dataset_color, inspection_card::Card, plot_position, plot_x, shift_view};
use crate::ui::design::{Palette, tabular_display_font};
use clicksync_chart::{
    Coordinate,
    analysis::histogram::HistogramBin,
    gpu::{PlotKind, Viewport},
    query::hit::HitIndex,
};
use gpui::{
    App, BorderStyle, Bounds, ContentMask, PathBuilder, Pixels, Point, ShapedLine, Window, point, px,
    quad, rgb, size,
};
use placement::CardPlacement;
use std::{rc::Rc, sync::Arc};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum InspectionMode {
    #[default]
    Hidden,
    Hover,
    Panning,
    Locked {
        mark: Option<usize>,
    },
}

impl InspectionMode {
    pub(super) fn is_locked(self) -> bool {
        matches!(self, Self::Locked { .. })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InspectionAction {
    Card,
    AddMark,
    RemoveMark(usize),
    OpenMark(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReportMarkBadge {
    pub number: usize,
    pub key: u32,
    pub index: usize,
    /// An enabled trajectory layer includes this report; other plots still project it normally.
    pub trajectory_gap: bool,
}

struct MarkGeometry {
    number: usize,
    points: Vec<clicksync_chart::Point>,
    previous_position: Option<clicksync_chart::Point>,
}

type MarkHit = (Bounds<Pixels>, Bounds<Pixels>, usize);

impl MarkGeometry {
    fn time(&self) -> Coordinate {
        // Both components of a time plot's report share its original timestamp.
        self.points[0].x
    }
}

pub(super) struct CardTargets {
    pub(super) bounds: Bounds<Pixels>,
    pub(super) add_mark: Option<Bounds<Pixels>>,
    pub(super) remove_mark: Option<(usize, Bounds<Pixels>)>,
    #[cfg(feature = "ui-restoration-probe")]
    pub(super) id: gpui::SharedString,
}

#[derive(Default)]
pub(super) struct Inspection {
    pub(super) mode: InspectionMode,
    pub(super) gap_hover: bool,
    pub(super) card: Option<CardTargets>,
    placement: CardPlacement,
    marks: Rc<ReportBadges>,
    marks_publication: Option<((u64, u64, crate::chart::ChartStage), u32, u64)>,
    mark_points: Vec<MarkGeometry>,
    all_gaps_visible: bool,
    mark_hits: Vec<MarkHit>,
    #[cfg(feature = "ui-restoration-probe")]
    mark_steps: Vec<(usize, Point<Pixels>, Point<Pixels>)>,
}

impl Inspection {
    fn refresh_visible_marks(
        &mut self,
        version: (u64, u64, crate::chart::ChartStage),
        key: u32,
        indexed: &[usize],
        time_plot: bool,
        mut geometry: impl FnMut(ReportMarkBadge) -> Option<MarkGeometry>,
    ) {
        let publication = (version, key, self.marks.revision());
        if self.marks_publication == Some(publication) { return; }
        let mut remaining = indexed;
        let mut visible_gaps = 0;
        self.mark_points = self.marks.dataset(key)
            .filter(|(slot, _)| self.marks.shown(*slot))
            .filter_map(|(_, mark)| {
                while remaining.first().is_some_and(|&id| id < mark.index) {
                    remaining = &remaining[1..];
                }
                if mark.trajectory_gap && remaining.first() == Some(&mark.index) {
                    // This pane draws the incoming segment and its badge from its spatial index.
                    remaining = &remaining[1..];
                    visible_gaps += 1;
                    None
                } else {
                    geometry(mark)
                }
            }).collect();
        if time_plot {
            // Source/number order is not necessarily time order (e.g. raw capture).
            // A dataset's time coordinates share its frequency.
            self.mark_points.sort_unstable_by(|a, b| {
                a.time().relative_to(b.time()).total_cmp(&0.0)
                    .then_with(|| a.number.cmp(&b.number))
            });
        } else {
            self.mark_points.sort_unstable_by_key(|mark| mark.number);
        }
        self.all_gaps_visible = visible_gaps == indexed.len();
        self.marks_publication = Some(publication);
    }

    pub(super) fn visible_badge(&self, key: u32, index: usize) -> Option<ReportMarkBadge> {
        self.marks.badge(key, index).and_then(|(badge, shown)| shown.then_some(badge))
    }

    pub(super) fn badge_at(&self, at: Point<Pixels>) -> Option<ReportMarkBadge> {
        self.mark_hits.iter().rev()
            .filter(|(label, endpoint, _)| label.contains(&at) || endpoint.contains(&at))
            .find_map(|(_, _, number)| {
                let (badge, shown) = self.marks.entry(self.marks.row(*number)?)?;
                shown.then_some(badge)
            })
    }
}

impl ChartView {
    pub(crate) fn set_inspection_mode(&mut self, mode: InspectionMode) -> bool {
        if self.inspection.mode == mode {
            return false;
        }
        self.inspection.mode = mode;
        if mode == InspectionMode::Hidden {
            self.inspection.card = None;
            self.inspection.placement = CardPlacement::default();
        }
        true
    }

    pub(crate) fn inherit_inspection_placement(&mut self, previous: &Self) {
        if self.bounds == previous.bounds {
            self.inspection.placement = previous.inspection.placement;
        }
    }

    pub(crate) fn has_inspection(&self) -> bool {
        self.inspection.mode != InspectionMode::Hidden
            && (self.hover.is_some() || self.histogram_hover.is_some())
    }

    pub(crate) fn inspection_card_bounds(&self) -> Option<Bounds<Pixels>> {
        self.inspection.card.as_ref().map(|card| card.bounds)
    }

    #[cfg(feature = "ui-restoration-probe")]
    pub(crate) fn painted_mark_button(&self) -> Option<Bounds<Pixels>> {
        self.inspection.card.as_ref()?.add_mark
    }

    #[cfg(feature = "ui-restoration-probe")]
    pub(crate) fn painted_remove_mark_button(&self) -> Option<Bounds<Pixels>> {
        self.inspection.card.as_ref()?.remove_mark.map(|(_, bounds)| bounds)
    }

    pub(crate) fn hovered_trajectory_gap(&self) -> bool {
        self.inspection.gap_hover
    }

    pub(crate) fn presented_trajectory_index(&self) -> Option<Arc<HitIndex>> {
        let frame = self.displayed.as_ref()?;
        (frame.result.request.kind == PlotKind::Trajectory)
            .then(|| frame.result.datasets[self.dataset].hit_index.clone())
    }

    #[cfg(feature = "ui-restoration-probe")]
    pub(crate) fn painted_card_id_and_mark_action(&self) -> Option<(&str, bool)> {
        self.inspection
            .card
            .as_ref()
            .map(|card| (card.id.as_ref(), card.add_mark.is_some()))
    }

    #[cfg(feature = "ui-restoration-probe")]
    pub(crate) fn painted_report_marks(&self) -> Vec<usize> {
        self.inspection.mark_hits.iter().map(|(_, _, n)| *n).collect()
    }

    #[cfg(feature = "ui-restoration-probe")]
    pub(crate) fn painted_report_mark_label(&self, number: usize) -> Option<Bounds<Pixels>> {
        self.inspection.mark_hits.iter().find(|(_, _, n)| *n == number).map(|(bounds, _, _)| *bounds)
    }

    #[cfg(feature = "ui-restoration-probe")]
    pub(crate) fn painted_report_mark_steps(&self) -> &[(usize, Point<Pixels>, Point<Pixels>)] {
        &self.inspection.mark_steps
    }

    pub(crate) fn inspection_action_at(&self, at: Point<Pixels>) -> Option<InspectionAction> {
        if self.inspection.mode.is_locked()
            && let Some(card) = &self.inspection.card
            && card.bounds.contains(&at)
        {
            if let Some((number, bounds)) = card.remove_mark
                && bounds.contains(&at)
            {
                return Some(InspectionAction::RemoveMark(number));
            }
            if card.add_mark.is_some_and(|bounds| bounds.contains(&at)) {
                return Some(InspectionAction::AddMark);
            }
            return Some(InspectionAction::Card);
        }
        self.inspection.badge_at(at).map(|badge| InspectionAction::OpenMark(badge.number))
    }

    pub(crate) fn restore_report(&mut self, index: usize, trajectory_gap: bool) -> bool {
        let Some(presentation) = &self.displayed else {
            return false;
        };
        if presentation.result.request.kind == PlotKind::Histogram {
            return false;
        }
        let points = presentation.result.datasets[self.dataset].report_points(index);
        let Some(first) = points.first().copied() else {
            return false;
        };
        // XY component plots can have two values for the same report. Keep the actual hit.
        let hit = self
            .hover
            .filter(|(i, p)| *i == index && points.contains(p))
            .unwrap_or((index, first));
        self.hover = Some(hit);
        self.histogram_hover = None;
        self.inspection.gap_hover = trajectory_gap;
        true
    }

    pub(crate) fn restore_bin(&mut self, bin: HistogramBin) -> bool {
        let Some(presentation) = &self.displayed else {
            return false;
        };
        let bins = &presentation.result.datasets[self.dataset].histogram;
        let slot = bins.partition_point(|candidate| candidate.maximum <= bin.minimum);
        let Some(current) = bins
            .get(slot)
            .filter(|b| b.minimum == bin.minimum && b.maximum == bin.maximum && b.count != 0)
        else {
            return false;
        };
        self.histogram_hover = Some(*current);
        self.hover = None;
        self.inspection.gap_hover = false;
        true
    }

    pub(crate) fn hover_reveal_viewport(&self) -> Option<Viewport> {
        let point = self.hover?.1;
        let view = self.presented_viewport()?;
        let reposition = |at: Coordinate, origin: Coordinate, span: f64| {
            let offset = at.relative_to(origin);
            if (0.0..=span).contains(&offset) {
                origin
            } else {
                shift_view(at, -span * 0.5)
            }
        };
        let origin = clicksync_chart::Point {
            x: reposition(point.x, view.origin.x, view.width),
            y: reposition(point.y, view.origin.y, view.height),
        };
        (origin != view.origin).then_some(Viewport { origin, ..view })
    }

    pub(crate) fn set_report_marks(&mut self, marks: Rc<ReportBadges>) {
        if !Rc::ptr_eq(&self.inspection.marks, &marks) {
            self.inspection.marks = marks;
            self.inspection.marks_publication = None;
            self.inspection.mark_hits.clear();
        }
    }

    pub(crate) fn clear_inspection_layout(&mut self) {
        self.inspection.card = None;
        self.inspection.mark_hits.clear();
        #[cfg(feature = "ui-restoration-probe")]
        self.inspection.mark_steps.clear();
    }

    pub(crate) fn paint_report_marks(
        &mut self,
        locked_report: Option<(u32, usize)>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(presentation) = &self.displayed else {
            return;
        };
        let dataset = &presentation.result.datasets[self.dataset];
        let kind = presentation.result.request.kind;
        if self.inspection.marks.is_empty()
            || kind == PlotKind::Histogram || self.bounds.is_empty()
        {
            self.inspection.mark_points.clear();
            self.inspection.marks_publication = None;
            return;
        }
        let indexed_reports = dataset.gaps.as_deref()
            .filter(|_| self.trajectory)
            .map_or(&[][..], |gaps| gaps.trajectory_source_indices());
        let time_plot = matches!(kind, PlotKind::Points | PlotKind::Lines | PlotKind::Stems);
        self.inspection.refresh_visible_marks(
            presentation.result.publication_version(), dataset.device_key, indexed_reports, time_plot, |mark| {
                let points = dataset.report_points(mark.index);
                if points.is_empty() { return None; }
                let previous_position = if self.trajectory {
                    presentation.result.trajectory_report(mark.key, mark.index)?.previous_position
                } else { None };
                Some(MarkGeometry { number: mark.number, points, previous_position })
            },
        );
        let palette = Palette::for_theme(self.dark);
        let plot = self.bounds;
        let view = self.paint_viewport(presentation);
        let spec = &presentation.layer.version.spec;
        let accent = dataset_color(self.dark, self.dataset);
        let project = |p| plot_position(p, plot, view, spec);
        if time_plot {
            let locked_number = locked_report
                .filter(|&(key, _)| key == dataset.device_key)
                .and_then(|(key, index)| self.inspection.visible_badge(key, index))
                .map(|badge| badge.number);
            let marks = time_marks_in(&self.inspection.mark_points, plot, view);
            if marks.is_empty() {
                return;
            }
            window.with_content_mask(Some(ContentMask { bounds: plot }), |window| {
                paint_time_marks(
                    marks, locked_number, project, plot, accent, palette,
                    &mut self.inspection.mark_hits, window, cx,
                );
            });
            return;
        }

        // The spatial index includes incoming segments with both ends off screen.
        let gap_steps = if self.trajectory {
            super::trajectory_gaps::visible_steps(
                dataset, view, plot, self.inspection.all_gaps_visible,
                |i| self.inspection.visible_badge(dataset.device_key, i),
            )
        } else { Vec::new() };
        // A list selection may be a different report at the representative's exact position.
        // Its numbered endpoint takes precedence while that report is locked.
        let selected_gap = if self.inspection.mode.is_locked() && self.inspection.gap_hover
            && let Some((index, to)) = self.hover
            && let Some(badge) = self.inspection.visible_badge(dataset.device_key, index)
            && badge.in_trajectory_layer(dataset)
            && let Some(from) = presentation.result.trajectory_report(dataset.device_key, index)
                .and_then(|report| report.previous_position)
        {
            Some(super::trajectory_gaps::NumberedStep { number: badge.number, from, to })
        } else { None };
        let report_marks = &self.inspection.mark_points;
        let marks = || {
            let gaps = selected_gap.iter().chain(&gap_steps).map(|step| {
                (step.number, true, std::slice::from_ref(&step.to), Some(step.from))
            });
            gaps.chain(report_marks.iter().map(|mark| {
                (mark.number, false, mark.points.as_slice(), mark.previous_position)
            }))
        };
        let mut ink = mark_ink::Ink::new(plot, window.scale_factor());
        window.with_content_mask(Some(ContentMask { bounds: plot }), |window| {
            // Draw every incoming movement before its numbered endpoints. Adjacent
            // marks share a report, so a start ring must not cover the prior endpoint.
            if self.trajectory {
                for (_number, trajectory_gap, points, previous) in marks() {
                    let Some(previous) = previous.map(project) else {
                        continue;
                    };
                    let current = project(points[0]);
                    let segment = if trajectory_gap {
                        ink.step(previous, current)
                    } else {
                        clip_step(previous, current, plot)
                    };
                    if let Some((from, to)) = segment
                        && paint_line(from, to, 1.5, palette.mark, window)
                    {
                        #[cfg(feature = "ui-restoration-probe")]
                        self.inspection.mark_steps.push((_number, from, to));
                        if plot.contains(&previous) {
                            marker(previous, 2.5, palette.panel, palette.mark, window);
                        }
                    }
                }
            }
            for (number, trajectory_gap, points, _) in marks() {
                let mut visible = points
                    .iter()
                    .copied()
                    .map(project)
                    .filter(|p| plot.contains(p));
                let Some(anchor) = visible.next() else {
                    continue;
                };
                if self.trajectory {
                    if trajectory_gap && !ink.endpoint(anchor) { continue; }
                    marker(anchor, 4.0, accent, palette.mark, window);
                } else {
                    marker(anchor, 3.5, palette.panel, accent, window);
                }
                for secondary in visible.filter(|p| *p != anchor) {
                    marker(secondary, 3.5, palette.panel, accent, window);
                }
                let label = super::inspection_card::shape(
                    number.to_string().into(),
                    tabular_display_font(),
                    11.0,
                    palette.text,
                    window,
                );
                let bounds = mark_label_bounds(anchor, mark_label_width(label.width), plot);
                paint_mark_label(&label, bounds, palette, window, cx);
                self.inspection.mark_hits.push((
                    bounds,
                    Bounds::centered_at(anchor, size(px(10.0), px(10.0))),
                    number,
                ));
            }
        });
    }


    fn step_ink(&self, key: u32, index: usize, palette: Palette) -> u32 {
        if self.inspection.visible_badge(key, index).is_some() {
            palette.mark
        } else {
            palette.text
        }
    }

    pub(crate) fn paint_linked_trajectory_step(&self, window: &mut Window) {
        if !self.trajectory || self.has_inspection() {
            return;
        }
        let (Some(presentation), Some((request, points, Some(index)))) =
            (&self.displayed, &self.linked)
        else {
            return;
        };
        if presentation.result.request.id != *request {
            return;
        }
        let Some(hit) = points.first() else { return };
        let dataset = &presentation.result.datasets[self.dataset];
        let Some(report) = presentation
            .result
            .trajectory_report(dataset.device_key, *index)
        else {
            return;
        };
        let plot = self.bounds;
        let viewport = self.paint_viewport(presentation);
        let project = |p| plot_position(p, plot, viewport, &presentation.layer.version.spec);
        let current = project(*hit);
        if plot.contains(&current) {
            let palette = Palette::for_theme(self.dark);
            step_marker(
                plot,
                current,
                report.previous_position.map(project),
                dataset_color(self.dark, self.dataset),
                palette,
                self.step_ink(dataset.device_key, *index, palette),
                window,
            );
        }
    }

    pub(crate) fn paint_inspection(
        &mut self,
        pane: Bounds<Pixels>,
        workspace: Bounds<Pixels>,
        other_trajectories: &[Arc<HitIndex>],
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(presentation) = &self.displayed else {
            return;
        };
        let dataset = &presentation.result.datasets[self.dataset];
        let plot = self.bounds;
        let viewport = self.paint_viewport(presentation);
        let spec = &presentation.layer.version.spec;
        let project = |value| plot_position(value, plot, viewport, spec);
        let palette = Palette::for_theme(self.dark);
        let mode = self.inspection.mode;
        let gap = self.inspection.gap_hover;
        let group = ["A", "B", "C"][self.dataset.min(2)];
        let (card, index, current, previous) = if let Some(bin) = self.histogram_hover {
            let (x, _) = grouped_bin(bin, self.dataset, presentation.result.datasets.len());
            let top = clicksync_chart::Point {
                x: Coordinate::Scalar(x),
                y: Coordinate::Scalar(bin.value),
            };
            (
                Card::bin(
                    &presentation.result,
                    dataset,
                    bin,
                    group,
                    self.english,
                    mode,
                ),
                None,
                project(top),
                None,
            )
        } else if let Some((index, hit)) = self.hover {
            let Some(report) = presentation
                .result
                .trajectory_report(dataset.device_key, index)
            else {
                return;
            };
            let previous = self
                .trajectory
                .then_some(report.previous_position)
                .flatten()
                .map(project);
            (
                Card::report(
                    &presentation.result,
                    dataset,
                    report,
                    index,
                    hit,
                    group,
                    self.english,
                    mode,
                    gap,
                ),
                Some(index),
                project(hit),
                previous,
            )
        } else {
            return;
        };
        let visible_plot = plot.intersect(&workspace);
        if mode == InspectionMode::Hidden || visible_plot.is_empty() {
            return;
        }
        let accent = if gap {
            palette.mark
        } else {
            dataset_color(self.dark, self.dataset)
        };
        if let Some(bin) = self.histogram_hover {
            let [left, right] = clicksync_chart::gpu::histogram_bar_bounds(
                bin,
                self.dataset,
                presentation.result.datasets.len(),
            );
            let at = |x, y| {
                project(clicksync_chart::Point {
                    x: Coordinate::Scalar(x),
                    y: Coordinate::Scalar(y),
                })
            };
            let top = at(left, bin.value);
            let base = at(right, 0.0);
            let width = base.x - top.x;
            let pixel = px(1.0 / window.scale_factor());
            let gap = (width * 0.14).min(pixel * 1.5);
            let bar = Bounds::new(
                point(top.x + gap * 0.5, top.y),
                size(width - gap, (base.y - top.y).max(pixel)),
            );
            if bar.intersect(&visible_plot).is_empty() && mode == InspectionMode::Hover {
                return;
            }
            window.with_content_mask(Some(ContentMask { bounds: visible_plot }), |window| {
                let tint = if self.dark { (accent << 8) | 0x74 } else { (palette.text << 8) | 0x34 };
                window.paint_quad(gpui::fill(bar, gpui::rgba(tint)));
                let cap = Bounds::new(bar.origin, size(bar.size.width, pixel * 2.0));
                window.paint_quad(gpui::fill(cap, rgb(palette.text)));
            });
        } else if visible_plot.contains(&current) {
            let ink = if gap {
                accent
            } else {
                index.filter(|_| previous.is_some()).map_or(palette.text, |i| {
                    self.step_ink(dataset.device_key, i, palette)
                })
            };
            step_marker(
                visible_plot,
                current,
                previous,
                accent,
                palette,
                ink,
                window,
            );
        } else if mode == InspectionMode::Hover {
            // A visible piece of a long marked step can select a report beyond the viewport.
            let pointer = window.mouse_position();
            let marked = index.is_some_and(|i| self.inspection.visible_badge(dataset.device_key, i).is_some());
            let on_visible_step = marked
                && visible_plot.contains(&pointer)
                && previous
                    .and_then(|from| clip_step(from, current, visible_plot))
                    .is_some_and(|(from, to)| super::trajectory_gaps::touches_line(pointer, from, to));
            if !on_visible_step {
                return;
            }
        }
        let card = card.layout(pane.size, palette, window);
        let placement = &mut self.inspection.placement;
        let bounds = if presentation.result.request.kind == PlotKind::Trajectory {
            // Use the painted viewport and the same precise data origin as pointer picking.
            let x = |at: Pixels| {
                f64::from(f32::from(at - plot.left())) / f64::from(f32::from(plot.size.width))
                    * viewport.width
            };
            let y = |at: Pixels| {
                let fraction =
                    f64::from(f32::from(at - plot.top())) / f64::from(f32::from(plot.size.height));
                spec.y_fraction(fraction) * viewport.height
            };
            let count_reports = |rect: Bounds<Pixels>, limit: usize| {
                let (top, bottom) = (y(rect.top()), y(rect.bottom()));
                let offsets = [
                    x(rect.left()),
                    x(rect.right()),
                    top.min(bottom),
                    top.max(bottom),
                ];
                let mut count = dataset
                    .hit_index
                    .card_occupancy(viewport.origin, offsets, limit);
                for index in other_trajectories {
                    if count == limit {
                        break;
                    }
                    count += index.card_occupancy(viewport.origin, offsets, limit - count);
                }
                count
            };
            placement.locate_trajectory(
                visible_plot,
                pane,
                workspace,
                current,
                previous,
                card.size(),
                mode != InspectionMode::Hover,
                count_reports,
            )
        } else {
            placement.locate(visible_plot, pane, workspace, current, previous, card.size())
        };
        self.inspection.card = bounds.map(|bounds| card.paint(bounds, accent, palette, window, cx));
    }
}

fn step_marker(
    plot: Bounds<Pixels>,
    current: Point<Pixels>,
    previous: Option<Point<Pixels>>,
    accent: u32,
    palette: Palette,
    ink: u32,
    window: &mut Window,
) {
    window.with_content_mask(Some(ContentMask { bounds: plot }), |window| {
        if let Some(previous) = previous
            && let Some((from, to)) = clip_step(previous, current, plot)
            && paint_line(from, to, 1.75, ink, window)
        {
            if plot.contains(&previous) {
                marker(previous, 3.0, palette.panel, ink, window);
            }
        }
        marker(current, 4.5, accent, palette.text, window);
    });
}

pub(super) fn grouped_bin(bin: HistogramBin, side: usize, datasets: usize) -> (f64, f64) {
    let [left, right] = clicksync_chart::gpu::histogram_bar_bounds(bin, side, datasets);
    let half = (right - left) * 0.5;
    (left + half, half)
}

fn time_marks_in(marks: &[MarkGeometry], plot: Bounds<Pixels>, view: Viewport) -> &[MarkGeometry] {
    // Match the painter's edge rounding, including spans derived from rounded endpoints.
    let x = |mark: &MarkGeometry| plot_x(mark.time(), plot, view);
    let start = marks.partition_point(|mark| x(mark) < plot.left());
    let marks = &marks[start..];
    let end = marks.partition_point(|mark| x(mark) <= plot.right());
    &marks[..end]
}

fn paint_time_marks(
    marks: &[MarkGeometry],
    locked: Option<usize>,
    project: impl Fn(clicksync_chart::Point) -> Point<Pixels>,
    plot: Bounds<Pixels>,
    accent: u32,
    palette: Palette,
    hits: &mut Vec<MarkHit>,
    window: &mut Window,
    cx: &mut App,
) {
    let mut draw = |number: usize, anchors: [Option<Point<Pixels>>; 2], window: &mut Window| {
        let [Some(anchor), secondary] = anchors else { return };
        let label = super::inspection_card::shape(
            number.to_string().into(), tabular_display_font(), 11.0, palette.text, window,
        );
        let bounds = mark_label_bounds(anchor, mark_label_width(label.width), plot);
        marker(anchor, 3.5, palette.panel, accent, window);
        if let Some(secondary) = secondary.filter(|&p| p != anchor) {
            marker(secondary, 3.5, palette.panel, accent, window);
        }
        paint_mark_label(&label, bounds, palette, window, cx);
        hits.push((bounds, Bounds::centered_at(anchor, size(px(10.0), px(10.0))), number));
    };
    if let [mark] = marks {
        draw(mark.number, time_mark_anchors(mark, plot, &project), window);
        return;
    }

    // Tabular digits have the same advance; measure once, before shaping individual numbers.
    let digit_width = super::inspection_card::shape(
        "0".into(), tabular_display_font(), 11.0, palette.text, window,
    ).width;
    visit_time_badges(marks, locked, project, plot, digit_width, |number, anchors| {
        draw(number, anchors, window);
    });
}

fn visit_time_badges(
    marks: &[MarkGeometry],
    locked: Option<usize>,
    project: impl Fn(clicksync_chart::Point) -> Point<Pixels>,
    plot: Bounds<Pixels>,
    digit_width: Pixels,
    mut visit: impl FnMut(usize, [Option<Point<Pixels>>; 2]),
) {
    let mut occupied = Vec::new();
    let locked = locked.and_then(|number| marks.iter().find(|mark| mark.number == number))
        .map(|mark| (mark, time_mark_anchors(mark, plot, &project)));
    let label_area = |mark: &MarkGeometry, anchor| {
        mark_label_bounds(anchor, mark_label_width(digit_width * (mark.number.ilog10() + 1) as f32), plot)
            .intersect(&plot)
    };
    if let Some((mark, [Some(anchor), _])) = locked {
        occupied.push(label_area(mark, anchor));
    }
    let widest = mark_label_width(digit_width * (usize::MAX.ilog10() + 1) as f32);
    // Newer numbers won a fully overlapping hit before compaction. Work from
    // right to left, in descending number order for equal timestamps.
    for mark in marks.iter().rev() {
        if locked.is_some_and(|(locked, _)| locked.number == mark.number) {
            continue;
        }
        let anchors = time_mark_anchors(mark, plot, &project);
        let Some(anchor) = anchors[0] else { continue };
        let label = label_area(mark, anchor);
        // At the plot's right edge a wider badge can start further left than
        // an earlier one, but no subsequent badge can reach beyond this right edge.
        let future_right = (anchor.x + px(5.0)).max(plot.left()) + widest;
        occupied.retain(|bounds| bounds.left() < future_right);
        if occupied.iter().any(|bounds| bounds.intersects(&label)) {
            continue;
        }
        occupied.push(label);
        visit(mark.number, anchors);
    }
    // Paint last, so both the number and endpoint keep priority in picking.
    if let Some((mark, anchors)) = locked {
        visit(mark.number, anchors);
    }
}

fn time_mark_anchors(
    mark: &MarkGeometry,
    plot: Bounds<Pixels>,
    project: impl Fn(clicksync_chart::Point) -> Point<Pixels>,
) -> [Option<Point<Pixels>>; 2] {
    let mut visible = mark.points.iter().copied().map(project).filter(|p| plot.contains(p));
    [visible.next(), visible.next()]
}

fn mark_label_width(text_width: Pixels) -> Pixels {
    (text_width + px(8.0)).max(px(17.0))
}

fn mark_label_bounds(anchor: Point<Pixels>, width: Pixels, plot: Bounds<Pixels>) -> Bounds<Pixels> {
    let origin = point(
        (anchor.x + px(5.0)).min(plot.right() - width).max(plot.left()),
        (anchor.y - px(19.0)).max(plot.top()),
    );
    Bounds::new(origin, size(width, px(16.0)))
}

fn paint_mark_label(label: &ShapedLine, bounds: Bounds<Pixels>, palette: Palette, window: &mut Window, cx: &mut App) {
    window.paint_quad(quad(
        bounds,
        px(4.0),
        rgb(palette.panel),
        px(1.0),
        rgb(palette.mark),
        BorderStyle::Solid,
    ));
    let _ = label.paint(
        point(bounds.center().x - label.width * 0.5, bounds.top()),
        bounds.size.height,
        window,
        cx,
    );
}

fn marker(at: Point<Pixels>, radius: f32, face: u32, edge: u32, window: &mut Window) {
    let r = px(radius);
    window.paint_quad(quad(
        Bounds::new(at - point(r, r), size(r * 2.0, r * 2.0)),
        r,
        rgb(face),
        px(1.4),
        rgb(edge),
        BorderStyle::Solid,
    ));
}

fn paint_line(from: Point<Pixels>, to: Point<Pixels>, width: f32, color: u32, window: &mut Window) -> bool {
    let mut line = PathBuilder::stroke(px(width));
    line.move_to(from);
    line.line_to(to);
    let Ok(path) = line.build() else { return false };
    window.paint_path(path, rgb(color));
    true
}

// A marked step can cross the plot even when both reports are off screen.
fn clip_step(
    from: Point<Pixels>,
    to: Point<Pixels>,
    plot: Bounds<Pixels>,
) -> Option<(Point<Pixels>, Point<Pixels>)> {
    let scalar = |p: Pixels| f64::from(f32::from(p));
    let (mut enter, mut leave) = (0.0_f64, 1.0_f64);
    for (a, b, low, high) in [
        (from.x, to.x, plot.left(), plot.right()),
        (from.y, to.y, plot.top(), plot.bottom()),
    ] {
        if a == b {
            if a < low || a > high {
                return None;
            }
        } else {
            let delta = scalar(b) - scalar(a);
            let first = (scalar(low) - scalar(a)) / delta;
            let last = (scalar(high) - scalar(a)) / delta;
            enter = enter.max(first.min(last));
            leave = leave.min(first.max(last));
        }
    }
    if enter >= leave || from == to {
        return None;
    }
    let at = |t: f64| {
        let lerp = |a, b| px(((scalar(b) - scalar(a)).mul_add(t, scalar(a))) as f32);
        point(lerp(from.x, to.x), lerp(from.y, to.y))
    };
    Some((at(enter), at(leave)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn time_mark(number: usize, x: Coordinate, values: &[f64]) -> MarkGeometry {
        MarkGeometry {
            number,
            points: values.iter().map(|&y| clicksync_chart::Point {
                x,
                y: Coordinate::Scalar(y),
            }).collect(),
            previous_position: None,
        }
    }

    #[test]
    fn time_badges_slice_original_ticks_including_duplicate_window_edges() {
        let base = 1_u64 << 56;
        let time = |ticks| Coordinate::Time { ticks: base + ticks, frequency: 1_000_000 };
        let times = [5, 1, 3, 3, 2, 4];
        let mut inspection = Inspection {
            marks: Rc::new(ReportBadges::from_source_order((0..times.len()).map(|index| {
                (ReportMarkBadge { index, number: index + 1, key: 7, trajectory_gap: true }, true)
            }))),
            ..Default::default()
        };
        inspection.refresh_visible_marks((1, 0, crate::chart::ChartStage::Complete), 7, &[], true,
            |badge| Some(time_mark(badge.number, time(times[badge.index]), &[2.0, 4.0])));
        let numbers = |marks: &[MarkGeometry]| marks.iter().map(|mark| mark.number).collect::<Vec<_>>();
        let plot = Bounds::new(point(px(12.5), px(0.0)), size(px(100.0), px(100.0)));
        let view = |x, width| Viewport {
            origin: clicksync_chart::Point { x, y: Coordinate::Scalar(0.0) },
            width,
            height: 1.0,
        };
        assert_eq!(numbers(&inspection.mark_points), [2, 5, 3, 4, 6, 1]);
        assert_eq!(numbers(time_marks_in(&inspection.mark_points, plot, view(time(2), 0.001))), [5, 3, 4]);
        assert_eq!(numbers(time_marks_in(&inspection.mark_points, plot, view(time(3), 0.001))), [3, 4, 6]);
        assert!(time_marks_in(&inspection.mark_points, plot, view(time(6), 1.0)).is_empty());

        let tick = |ticks| Coordinate::Time { ticks, frequency: 10_000 };
        let focus_width = tick(3).value() - tick(1).value();
        assert!(tick(3).relative_to(tick(1)) > focus_width);
        let marks = [time_mark(7, tick(3), &[0.0]), time_mark(8, tick(4), &[0.0])];
        assert_eq!(numbers(time_marks_in(&marks, plot, view(tick(1), focus_width))), [7]);
    }

    #[test]
    fn time_badges_compact_labels_but_keep_exact_locked_and_dual_axis_points() {
        let plot = Bounds::new(point(px(0.0), px(0.0)), size(px(100.0), px(100.0)));
        let mk = |number, x, values: &[f64]| time_mark(number, Coordinate::Scalar(x), values);
        let take = |marks: &[MarkGeometry], locked, scale: f32| {
            let mut drawn = Vec::new();
            visit_time_badges(
                marks,
                locked,
                |p| point(px(p.x.value() as f32 * scale), px(p.y.value() as f32)),
                plot,
                px(6.0),
                |number, anchors| drawn.push((number, anchors)),
            );
            drawn
        };
        let marks = [
            mk(1, 12.0, &[40.0, 80.0]),
            mk(2, 12.0, &[40.0]),
            mk(3, 15.0, &[40.0]),
            mk(4, 15.0, &[-8.0, 80.0]),
            mk(5, 25.0, &[40.0]),
        ];
        let numbers = |badges: &[(usize, [Option<Point<Pixels>>; 2])]| {
            badges.iter().map(|(number, _)| *number).collect::<Vec<_>>()
        };
        assert_eq!(numbers(&take(&marks, None, 1.0)), [5, 4]);
        let locked = take(&marks, Some(1), 1.0);
        assert_eq!(numbers(&locked), [4, 1]);
        assert_eq!(locked[0].1, [Some(point(px(15.0), px(80.0))), None]);
        assert_eq!(locked[1].1, [Some(point(px(12.0), px(40.0))), Some(point(px(12.0), px(80.0)))]);
        assert_eq!(numbers(&take(&marks, None, 4.0)), [5, 4, 3]);
        assert_eq!(numbers(&take(&marks[..2], None, 1.0)), [2]);

        // At the right edge the multi-digit label reaches further left.
        let edge = [
            mk(1234, 92.0, &[40.0]),
            mk(9, 94.0, &[40.0]),
            mk(1, 95.0, &[80.0]),
        ];
        assert_eq!(numbers(&take(&edge, None, 1.0)), [1, 9]);
        assert_eq!(numbers(&take(&edge, Some(1234), 1.0)), [1, 1234]);
    }

    #[test]
    fn sparse_visible_marks_fetch_one_auxiliary_geometry_and_reuse_it_on_steady_frames() {
        let count = 62_499;
        let badges = Rc::new(ReportBadges::from_source_order((0..count).map(|i|
            (ReportMarkBadge {
                number: i + 1, key: 7, index: (i + 1) * 16,
                trajectory_gap: i == 0 || i + 1 == count,
            }, true))));
        badges.set_all_visible(false);
        badges.set_visible(count - 1, true);
        let mut inspection = Inspection { marks: badges.clone(), ..Default::default() };
        let reads = std::cell::Cell::new(0);
        let record = |badge: ReportMarkBadge| {
            reads.set(reads.get() + 1);
            Some(MarkGeometry { number: badge.number,
                points: vec![clicksync_chart::Point {
                    x: Coordinate::Scalar(badge.index as f64),
                    y: Coordinate::Scalar(0.0),
                }],
                previous_position: None })
        };
        let version = (2, 0, crate::chart::ChartStage::Complete);
        for _ in 0..32 {
            inspection.refresh_visible_marks(version, 7, &[], true, record);
            assert_eq!(inspection.mark_points.len(), 1);
            assert_eq!(inspection.mark_points[0].number, count);
        }
        assert_eq!(reads.get(), 1, "hidden rows and unchanged frames must not read geometry");

        // New trajectory publication: one visible gap, one hidden. Both are handled
        // by the exact spatial index, never as ordinary projected mark points.
        let version = (3, 0, crate::chart::ChartStage::Complete);
        let gaps: &[usize] = &[16, 999_984];
        inspection.refresh_visible_marks(version, 7, gaps, false, record);
        assert!(!inspection.all_gaps_visible && inspection.mark_points.is_empty());
        badges.set_visible(0, true);
        inspection.refresh_visible_marks(version, 7, gaps, false, record);
        assert!(inspection.all_gaps_visible && inspection.mark_points.is_empty());
        assert_eq!(reads.get(), 1);
        badges.set_visible(1, true);
        inspection.refresh_visible_marks(version, 7, gaps, false, record);
        assert_eq!(inspection.mark_points[0].number, 2);
        assert_eq!(reads.get(), 2);

        // Another trajectory pane indexes only the first gap. Project the other
        // gap and the ordinary mark once each, without duplicating the indexed one.
        let version = (4, 0, crate::chart::ChartStage::Complete);
        inspection.refresh_visible_marks(version, 7, &[16], false, record);
        assert!(inspection.all_gaps_visible);
        assert_eq!(inspection.mark_points.iter().map(|mark| mark.number).collect::<Vec<_>>(), [2, count]);
        assert_eq!(reads.get(), 4);
    }

    #[test]
    fn panning_card_switches_side_only_when_it_covers_the_report() {
        let xy = |x, y| point(px(x), px(y));
        let plot = Bounds::new(xy(0.0, 0.0), size(px(600.0), px(420.0)));
        let extent = size(px(210.0), px(156.0));
        let mut placement = CardPlacement::default();
        let mut place = |hit| {
            placement
                .locate(plot, plot, plot, hit, Some(hit - xy(15.0, 10.0)), extent)
                .unwrap()
        };
        let start = xy(200.0, 100.0);
        let initial = place(start);
        assert!(initial.left() > start.x && initial.top() > start.y);
        assert_eq!(place(start), initial);
        let corner = xy(555.0, 345.0);
        let flipped = place(corner);
        assert!(flipped.right() < corner.x && flipped.bottom() < corner.y);
        let center = xy(350.0, 220.0);
        assert_eq!(place(center).origin - center, flipped.origin - corner);
    }

    #[test]
    fn trajectory_hover_stays_in_plot_and_does_not_cover_the_incoming_step() {
        let xy = |x, y| point(px(x), px(y));
        let plot = Bounds::new(xy(10.0, 20.0), size(px(600.0), px(500.0)));
        let extent = size(px(210.0), px(159.0));
        let hit = xy(310.0, 270.0);
        let prev = xy(360.0, 220.0);
        let place = |hit, previous| {
            CardPlacement::default()
                .locate(plot, plot, plot, hit, previous, extent)
                .unwrap()
        };
        let card = place(hit, Some(prev));
        assert!(card.right() < hit.x && card.top() > hit.y);
        for corner in [
            xy(10.0, 20.0),
            xy(610.0, 20.0),
            xy(10.0, 520.0),
            xy(610.0, 520.0),
        ] {
            let card = place(corner, None);
            assert!(plot.contains(&card.origin) && plot.contains(&card.bottom_right()));
            assert!(!card.contains(&corner));
        }
        assert_eq!(
            clip_step(xy(910.0, -30.0), hit, plot),
            Some((xy(610.0, 120.0), hit))
        );
        assert_eq!(clip_step(prev, hit, plot), Some((prev, hit)));
        let corner_step = place(xy(30.0, 40.0), Some(xy(175.0, 160.0)));
        assert!(corner_step.left() > px(175.0) || corner_step.top() > px(160.0));
    }

    #[test]
    fn compact_monitor_docks_clear_of_the_report_and_keeps_the_dock() {
        let xy = |x, y| point(px(x), px(y));
        let workspace = Bounds::new(xy(0.0, 120.0), size(px(1280.0), px(640.0)));
        let pane = Bounds::new(xy(920.0, 91.0), size(px(340.0), px(174.0)));
        let plot = Bounds::new(xy(960.0, 120.0), size(px(290.0), px(122.0)));
        let mut placement = CardPlacement::default();
        let mut place = |hit, width| {
            let card = placement
                .locate(plot, pane, workspace, hit, None, size(px(width), px(145.0)))
                .unwrap();
            assert!(card.is_contained_within(&workspace));
            assert!(!card.dilate(px(10.0)).contains(&hit));
            card
        };
        let center = place(xy(1100.0, 181.0), 226.0);
        assert!(center.right() < pane.left());
        let edge = place(xy(1238.0, 128.0), 220.0);
        assert_eq!(edge.right(), center.right());
        assert_eq!(edge.size, center.size);
    }

    #[test]
    fn browsing_adjacent_reports_keeps_the_card_side_when_the_step_reverses() {
        let xy = |x, y| point(px(x), px(y));
        let plot = Bounds::new(xy(10.0, 20.0), size(px(800.0), px(480.0)));
        let mut placement = CardPlacement::default();
        let mut offset = None;
        for (n, (delta, width)) in [(7.0, 220.0), (-7.0, 215.0), (6.0, 218.0), (-6.0, 220.0)]
            .into_iter()
            .enumerate()
        {
            let hit = xy(320.0 + 4.0 * n as f32, 240.0);
            let previous = hit - xy(delta, delta);
            let card = placement
                .locate(
                    plot,
                    plot,
                    plot,
                    hit,
                    Some(previous),
                    size(px(width), px(156.0)),
                )
                .unwrap();
            assert_eq!(card.size.width, px(220.0));
            assert!(!card.dilate(px(10.0)).contains(&hit));
            assert!(clip_step(previous, hit, card.dilate(px(4.0))).is_none());
            let relative = card.origin - hit;
            assert_eq!(*offset.get_or_insert(relative), relative);
        }
    }

    #[test]
    fn marked_step_clips_when_both_ends_are_outside_and_skips_zero_motion() {
        let xy = |x, y| point(px(x), px(y));
        let plot = Bounds::new(xy(10., 20.), size(px(100.), px(80.)));
        assert_eq!(
            clip_step(xy(-40., 0.), xy(160., 80.), plot),
            Some((xy(10., 20.), xy(110., 60.)))
        );
        assert_eq!(
            clip_step(xy(160., 80.), xy(-40., 0.), plot),
            Some((xy(110., 60.), xy(10., 20.)))
        );
        assert_eq!(clip_step(xy(-40., 0.), xy(160., 0.), plot), None);
        assert_eq!(clip_step(xy(30., 40.), xy(30., 40.), plot), None);
    }
}
