use super::*;
use crate::chart_view::{ReportBadges, ReportMarkBadge};
use std::collections::{BTreeMap, HashSet};
mod gaps;
mod strip;

#[cfg(feature = "ui-restoration-probe")]
#[derive(Default)]
pub(in crate::ui) struct MarkControls {
    pub menu: Rc<std::cell::Cell<Bounds<gpui::Pixels>>>,
    pub previous: Rc<std::cell::Cell<Bounds<gpui::Pixels>>>,
    pub next: Rc<std::cell::Cell<Bounds<gpui::Pixels>>>,
    pub chips: Rc<RefCell<Vec<(usize, Bounds<gpui::Pixels>)>>>,
    pub first_visibility: Rc<std::cell::Cell<Bounds<gpui::Pixels>>>,
    pub first_locate: Rc<std::cell::Cell<Bounds<gpui::Pixels>>>,
    pub first_remove: Rc<std::cell::Cell<Bounds<gpui::Pixels>>>,
    pub toggle_all: Rc<std::cell::Cell<Bounds<gpui::Pixels>>>,
    pub remove_all: Rc<std::cell::Cell<Bounds<gpui::Pixels>>>,
}

#[derive(Clone, Copy)]
struct MarkedReport {
    badge: ReportMarkBadge,
    // Manual marks remain active when no trajectory pane marks this report.
    manual: bool,
    visible: bool,
    interval_ms: Option<f64>,
    dx: i32,
    dy: i32,
}

impl MarkedReport {
    fn new(number: usize, key: u32, index: usize, interval_ms: Option<f64>, dx: i32, dy: i32) -> Self {
        Self {
            badge: ReportMarkBadge { number, key, index, trajectory_gap: false },
            manual: false, visible: true, interval_ms, dx, dy,
        }
    }

    fn interval(&self, suffix: &str) -> String {
        self.interval_ms
            .map_or_else(|| "—".into(), |ms| format!("{ms:.4}{suffix}"))
    }

    fn step(&self) -> String {
        format!("{:.2}", f64::from(self.dx).hypot(f64::from(self.dy)))
    }
}

#[derive(Default)]
pub(in crate::ui) struct ReportMarks {
    // Each pane's gap indices and the retained reports follow source order within a device.
    reports: BTreeMap<u32, Vec<MarkedReport>>,
    gap_layers: Vec<gaps::GapLayer>,
    dismissed: HashSet<(u32, usize)>,
    entries: Vec<MarkedReport>,
    badges: Rc<ReportBadges>,
    last_number: usize,
}

impl Clone for ReportMarks {
    fn clone(&self) -> Self {
        Self {
            reports: self.reports.clone(),
            gap_layers: self.gap_layers.clone(),
            dismissed: self.dismissed.clone(),
            entries: self.entries.clone(),
            // Plots in one window share visibility edits, independent workspace owners do not.
            badges: Rc::new(self.badges.as_ref().clone()),
            last_number: self.last_number,
        }
    }
}

impl ReportMarks {
    fn entry_index(&self, number: usize) -> Option<usize> {
        self.entries
            .binary_search_by_key(&number, |entry| entry.badge.number)
            .ok()
    }

    pub(in crate::ui) fn number(&self, key: u32, index: usize) -> Option<usize> {
        self.badges.number(key, index)
    }

    pub(in crate::ui) fn report(&self, number: usize) -> Option<(u32, usize)> {
        let badge = self.entries[self.entry_index(number)?].badge;
        Some((badge.key, badge.index))
    }

    fn add(&mut self, key: u32, index: usize, interval_ms: Option<f64>, dx: i32, dy: i32) -> bool {
        if self.number(key, index).is_some() {
            return false;
        }
        self.dismissed.remove(&(key, index));
        let reports = self.reports.entry(key).or_default();
        let slot = reports.binary_search_by_key(&index, |mark| mark.badge.index)
            .unwrap_or_else(|slot| {
                self.last_number += 1;
                reports.insert(slot, MarkedReport::new(self.last_number, key, index, interval_ms, dx, dy));
                slot
            });
        let mark = &mut reports[slot];
        mark.manual = true;
        mark.visible = true;
        self.refresh_entries();
        true
    }

    fn remove(&mut self, number: usize) -> Option<(u32, usize)> {
        let id = self.report(number)?;
        if self.is_gap(id.0, id.1) {
            self.dismissed.insert(id);
        }
        let reports = self.reports.get_mut(&id.0).unwrap();
        let slot = reports.binary_search_by_key(&id.1, |m| m.badge.index).unwrap();
        reports.remove(slot);
        self.refresh_entries();
        Some(id)
    }

    pub(in crate::ui) fn retain_datasets(&mut self, mut keep: impl FnMut(u32) -> bool) {
        let before = (self.reports.len(), self.gap_layers.len());
        self.reports.retain(|key, _| keep(*key));
        self.dismissed.retain(|(key, _)| keep(*key));
        self.gap_layers.retain(|layer| keep(layer.key));
        if before != (self.reports.len(), self.gap_layers.len()) {
            self.refresh_entries();
        }
    }

    pub(in crate::ui) fn clear(&mut self) {
        *self = Self::default();
    }

    fn set_visible(&mut self, index: usize, visible: bool) {
        let entry = &mut self.entries[index];
        if entry.visible != visible {
            let badge = entry.badge;
            entry.visible = visible;
            let reports = self.reports.get_mut(&badge.key).unwrap();
            let slot = reports.binary_search_by_key(&badge.index, |m| m.badge.index).unwrap();
            reports[slot].visible = visible;
            self.badges.set_visible(index, visible);
        }
    }

    pub(in crate::ui) fn all_visible(&self) -> bool {
        !self.entries.is_empty() && self.badges.len() == self.entries.len()
    }

    fn set_all_visible(&mut self, visible: bool) {
        if self.badges.len() == if visible { self.entries.len() } else { 0 } {
            return;
        }
        for entry in &mut self.entries {
            entry.visible = visible;
        }
        for (&key, reports) in &mut self.reports {
            let mut active = self.badges.dataset(key).map(|(_, badge)| badge.index).peekable();
            for mark in reports {
                if active.peek().is_none() { break; }
                if active.next_if_eq(&mark.badge.index).is_some() {
                    mark.visible = visible;
                }
            }
        }
        self.badges.set_all_visible(visible);
    }

    fn remove_all(&mut self) {
        for (&key, reports) in &mut self.reports {
            let mut is_gap = gaps::in_source_order(&self.gap_layers, key);
            reports.retain(|mark| {
                let gap = is_gap(mark.badge.index);
                if gap { self.dismissed.insert((key, mark.badge.index)); }
                !gap && !mark.manual
            });
        }
        self.refresh_entries();
    }

    fn refresh_entries(&mut self) {
        let entries = &mut self.entries;
        entries.clear();
        for (&key, reports) in &self.reports {
            let mut is_gap = gaps::in_source_order(&self.gap_layers, key);
            entries.extend(reports.iter().copied().filter_map(|mut mark| {
                mark.badge.trajectory_gap = is_gap(mark.badge.index);
                (mark.manual || mark.badge.trajectory_gap).then_some(mark)
            }));
        }
        self.badges = Rc::new(ReportBadges::from_source_order(entries.iter().map(|m| (m.badge, m.visible))));
        // First-time automatic numbers already follow source order. For manual and
        // re-opened layers, apply the chart directory's number order without sorting again.
        if !entries.is_sorted_by_key(|m| m.badge.number) {
            *entries = self.badges.in_number_order().map(|slot| entries[slot]).collect();
        }
    }

    pub(in crate::ui) fn report_badges(&self) -> Rc<ReportBadges> {
        self.badges.clone()
    }

    #[cfg(test)]
    pub(in crate::ui) fn visible_badges(&self) -> Vec<ReportMarkBadge> {
        self.badges.iter().collect()
    }
}

impl Workspace {
    pub(in crate::ui) fn clear_report_marks(&mut self) {
        self.marks.clear();
        self.mark_page.set(None);
        self.marks_menu = false;
        self.mark_locate_failure = None;
    }
}

impl GpuiHost {
    pub(in crate::ui) fn mark_series(&self, key: u32, palette: design::Palette) -> (&'static str, u32) {
        self.workspace
            .analysis
            .as_ref()
            .and_then(|a| a.input.datasets.iter().position(|(k, _)| *k == key))
            .and_then(|side| {
                ["A", "B", "C"].get(side).map(|&name| {
                    (
                        name,
                        crate::chart_view::dataset_color(self.settings.dark, side),
                    )
                })
            })
            .unwrap_or(("—", palette.muted))
    }

    fn show_mark_list(&mut self, open: bool) {
        self.workspace.marks_menu = open;
        self.workspace.mark_locate_failure = None;
        if open {
            self.workspace.plot_menu = None;
            self.workspace.mode_menu = false;
            self.workspace.detail_menu = false;
            self.workspace.monitor_menu = false;
            self.workspace.data_menu = false;
        }
    }

    fn locate_mark(&mut self, badge: ReportMarkBadge, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.workspace.marks.entry_index(badge.number) else { return };
        let was_visible = self.workspace.marks.entries[row].visible;
        self.workspace.marks.set_visible(row, true);
        let found = self.locate_report(badge.key, badge.index, window, cx);
        if found {
            self.workspace.mark_page.set(Some(badge.number));
        } else {
            self.workspace.marks.set_visible(row, was_visible);
        }
        self.show_mark_list(!found);
        self.workspace.mark_locate_failure = (!found).then_some(badge.number);
        cx.notify();
    }

    fn toggle_report_mark(&mut self, number: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.workspace.marks.entry_index(number) else {
            return;
        };
        let entry = self.workspace.marks.entries[index];
        let visible = !entry.visible;
        self.workspace.marks.set_visible(index, visible);
        let inspected = self.workspace.inspection.locked_report().or_else(|| {
            self.workspace
                .selected_point
                .map(|(_, key, index)| (key, index))
        });
        if !visible && inspected == Some((entry.badge.key, entry.badge.index)) {
            self.dismiss_inspection_at(window.mouse_position(), cx);
        } else {
            self.notify_visible_plots(cx);
        }
        cx.notify();
    }

    fn toggle_all_report_marks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.marks.entries.is_empty() {
            return;
        }
        let visible = !self.workspace.marks.all_visible();
        let inspected = self.workspace.inspection.locked_report().or_else(|| {
            self.workspace
                .selected_point
                .map(|(_, key, index)| (key, index))
        });
        let hides_inspected = !visible
            && inspected.is_some_and(|report| {
                self.workspace
                    .marks
                    .entries
                    .iter()
                    .any(|entry| (entry.badge.key, entry.badge.index) == report)
            });
        self.workspace.marks.set_all_visible(visible);
        if hides_inspected {
            self.dismiss_inspection_at(window.mouse_position(), cx);
        } else {
            self.notify_visible_plots(cx);
        }
        cx.notify();
    }

    pub(super) fn remove_report_mark(
        &mut self,
        number: usize,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(removed) = self.workspace.marks.remove(number) else { return };
        self.workspace.mark_locate_failure = None;
        let inspected = self.workspace.inspection.locked_report().or_else(|| {
            self.workspace.selected_point.map(|(_, key, index)| (key, index))
        });
        if inspected == Some(removed) {
            self.dismiss_inspection_at(position, cx);
        } else {
            self.refresh_inspection_mode();
            self.notify_visible_plots(cx);
        }
        cx.notify();
    }

    fn remove_all_report_marks(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.workspace.marks.entries.is_empty() {
            return;
        }
        let removes_selection = self.workspace.selected_point.is_some_and(|(_, key, index)| {
            self.workspace.marks.number(key, index).is_some()
        });
        self.workspace.marks.remove_all();
        self.workspace.mark_page.set(None);
        self.workspace.mark_locate_failure = None;
        if removes_selection {
            self.dismiss_inspection_at(window.mouse_position(), cx);
        } else {
            self.refresh_inspection_mode();
            self.notify_visible_plots(cx);
        }
        cx.notify();
    }

    pub(in crate::ui) fn add_report_mark(
        &mut self,
        key: u32,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        let Some((request, selected_key, selected_index)) = self.workspace.selected_point else {
            return;
        };
        if (selected_key, selected_index) != (key, index) {
            return;
        }
        let Some(report) = self
            .plot_views()
            .into_iter()
            .filter_map(|view| view.borrow().presented_result())
            .find(|result| result.request.id == request)
            .and_then(|result| result.trajectory_report(key, index))
        else {
            return;
        };
        if self.workspace.marks.add(
            key,
            index,
            report.interval_ms,
            report.event.delta_x,
            report.event.delta_y,
        ) {
            self.workspace.mark_page.set(None);
        }
        self.refresh_inspection_mode();
        self.notify_visible_plots(cx);
        cx.notify();
    }

    pub(in crate::ui) fn report_mark_controls(&self, cx: &mut Context<Self>) -> gpui::Div {
        let palette = design::Palette::for_theme(self.settings.dark);
        let enabled = self.workspace.analysis.is_some() && self.layout_configurable();
        let open = self.workspace.marks_menu && enabled;
        let title = format!(
            "{} · {}",
            self.text("标记列表", "Mark list"),
            self.workspace.marks.entries.len()
        );
        let trigger = menu_trigger("report-marks", title, palette, open, enabled).on_click(
            cx.listener(move |host, _, _, cx| {
                if enabled {
                    host.show_mark_list(!host.workspace.marks_menu);
                    cx.notify();
                }
            }),
        );
        #[cfg(feature = "ui-restoration-probe")]
        let trigger = trigger.relative().child(probe::control_bounds(
            self.workspace.mark_controls.menu.clone(),
        ));
        div()
            .relative()
            .flex_shrink_0()
            .whitespace_nowrap()
            .child(trigger)
            .when(open, |row| {
                let controls_bounds = Rc::new(std::cell::Cell::new(Bounds::default()));
                let record = controls_bounds.clone();
                row.child(
                    canvas(move |bounds, _, _| record.set(bounds), |_, _, _, _| {})
                        .absolute()
                        .inset_0()
                        .size_full(),
                )
                .child(gpui::deferred(self.report_marks_menu(controls_bounds, cx)).with_priority(3))
            })
    }

    fn report_mark_row(
        &self,
        entry: &MarkedReport,
        palette: design::Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let badge = entry.badge;
        let ReportMarkBadge { number, key, index, .. } = badge;
        let (series, color) = self.mark_series(key, palette);
        let identity = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(7.0))
            .child(
                div()
                    .min_w(px(23.0))
                    .h(px(22.0))
                    .px(px(4.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(design::radius(design::RADIUS_COMPACT))
                    .border_1()
                    .border_color(rgb(if entry.visible {
                        palette.mark
                    } else {
                        palette.hairline
                    }))
                    .font(design::tabular_display_font())
                    .text_color(rgb(if entry.visible {
                        palette.panel
                    } else {
                        palette.muted
                    }))
                    .bg(rgb(if entry.visible {
                        palette.mark
                    } else {
                        palette.panel
                    }))
                    .child(number.to_string()),
            )
            .child(div().w(px(10.0)).h(px(2.0)).flex_shrink_0().bg(rgb(color)))
            .child(
                div()
                    .font(design::tabular_display_font())
                    .child(format!("{series}  #{index}")),
            );
        let visibility = menu_item(
            format!("toggle-mark-{number}"),
            if entry.visible {
                self.text("隐藏", "Hide")
            } else {
                self.text("显示", "Show")
            },
            palette,
            false,
            true,
        )
        .h(px(30.0))
        .px(px(7.0))
        .on_click(cx.listener(move |host, _, window, cx| {
            host.toggle_report_mark(number, window, cx);
        }));
        let locate = menu_item(
            format!("locate-mark-{number}"),
            self.text("定位", "Locate"),
            palette,
            false,
            true,
        )
        .h(px(30.0))
        .px(px(7.0))
        .on_click(cx.listener(move |host, _, window, cx| {
            host.locate_mark(badge, window, cx);
        }));
        let remove = menu_item(
            format!("remove-mark-{number}"),
            self.text("移除", "Remove"),
            palette,
            false,
            true,
        )
        .h(px(30.0))
        .px(px(7.0))
        .text_color(rgb(palette.muted))
        .on_click(cx.listener(move |host, _, window, cx| {
            host.remove_report_mark(number, window.mouse_position(), cx);
        }));
        #[cfg(feature = "ui-restoration-probe")]
        let (visibility, locate, remove) = if self.workspace.marks.entries[0].badge.number == number {
            let controls = &self.workspace.mark_controls;
            (
                visibility
                    .relative()
                    .child(probe::control_bounds(controls.first_visibility.clone())),
                locate
                    .relative()
                    .child(probe::control_bounds(controls.first_locate.clone())),
                remove
                    .relative()
                    .child(probe::control_bounds(controls.first_remove.clone())),
            )
        } else {
            (visibility, locate, remove)
        };
        let values = [
            entry.interval(""),
            entry.dx.to_string(),
            entry.dy.to_string(),
            entry.step(),
        ];
        mark_table_row(palette)
            .h(px(MARK_ROW_HEIGHT))
            .child(identity)
            .children(values.into_iter().zip(COLUMN_WIDTHS).map(|(text, width)| {
                mark_value_cell(width)
                    .font(design::tabular_display_font())
                    .child(text)
            }))
            .child(mark_actions().child(visibility).child(locate).child(remove))
    }

    fn report_marks_menu(
        &self,
        controls_bounds: Rc<std::cell::Cell<Bounds<gpui::Pixels>>>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let palette = design::Palette::for_theme(self.settings.dark);
        let marks = &self.workspace.marks;
        let mut panel = div()
            .id("report-marks-popup")
            .w(px(704.0))
            .rounded(design::radius(design::RADIUS_SURFACE))
            .shadow_md()
            .border_1()
            .border_color(rgb(palette.hairline))
            .bg(rgb(palette.panel))
            .occlude()
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .on_mouse_down_out(
                cx.listener(move |host, event: &gpui::MouseDownEvent, _, cx| {
                    // The list button handles its own click after this mouse-down.
                    if !controls_bounds.get().contains(&event.position) {
                        host.workspace.marks_menu = false;
                        cx.notify();
                    }
                }),
            );
        if marks.entries.is_empty() {
            panel = panel.child(
                div()
                    .px(px(6.0))
                    .py(px(12.0))
                    .text_color(rgb(palette.muted))
                    .child(self.text(
                        "单击报告点锁定详情，再选「＋ 标记」。",
                        "Click a report point to lock its details, then choose + Mark.",
                    )),
            );
        } else {
            let count = marks.entries.len();
            let rows = gpui::uniform_list(
                "report-mark-rows",
                count,
                cx.processor(move |host, range: std::ops::Range<usize>, _, cx| {
                    let entries = &host.workspace.marks.entries;
                    range
                        .filter_map(|i| entries.get(i))
                        .map(|entry| host.report_mark_row(entry, palette, cx))
                        .collect()
                }),
            )
            .w_full()
            .h(px((count as f32 * MARK_ROW_HEIGHT).min(296.0)));
            let headings = [
                self.text("间隔", "Interval"),
                "ΔX",
                "ΔY",
                self.text("步长", "Step"),
            ];
            let show_all = menu_item(
                "report-marks-toggle-all",
                self.text("显示全部", "Show all"),
                palette,
                false,
                true,
            )
            .h(px(30.0))
            .px(px(5.0))
            .gap(px(5.0))
            .text_size(px(12.0))
            .text_color(rgb(palette.muted))
            .child(toggle_indicator(marks.all_visible(), palette))
            .on_click(cx.listener(|host, _, window, cx| {
                host.toggle_all_report_marks(window, cx);
            }));
            #[cfg(feature = "ui-restoration-probe")]
            let show_all = show_all.relative().child(probe::control_bounds(
                self.workspace.mark_controls.toggle_all.clone(),
            ));
            let remove_all = menu_item(
                "report-marks-remove-all",
                self.text("移除全部", "Remove all"),
                palette,
                false,
                true,
            )
            .h(px(30.0))
            .px(px(5.0))
            .text_size(px(12.0))
            .text_color(rgb(palette.muted))
            .on_click(cx.listener(|host, _, window, cx| {
                host.remove_all_report_marks(window, cx);
            }));
            #[cfg(feature = "ui-restoration-probe")]
            let remove_all = remove_all.relative().child(probe::control_bounds(
                self.workspace.mark_controls.remove_all.clone(),
            ));
            panel = panel
                .child(
                    mark_table_row(palette)
                        .min_h(px(MARK_ROW_HEIGHT))
                        .text_size(px(12.0))
                        .text_color(rgb(palette.muted))
                        .child(
                            div()
                                .flex_1()
                                .child(self.text("标记 / 报告", "Mark / report")),
                        )
                        .children(
                            headings
                                .into_iter()
                                .zip(COLUMN_WIDTHS)
                                .zip(["ms", "count", "count", "count"])
                                .map(|((name, width), unit)| {
                                    mark_value_cell(width).child(format!("{name} · {unit}"))
                                }),
                        )
                        .child(mark_actions().child(show_all).child(remove_all)),
                )
                .child(rows);
            if let Some(number) = self.workspace.mark_locate_failure {
                let advice = if marks
                    .report(number)
                    .is_some_and(|(key, _)| self.workspace.hidden_datasets.contains(&key))
                {
                    self.text(
                        "请先在图例中显示这组数据。",
                        "Show its dataset in the legend.",
                    )
                } else if self
                    .workspace
                    .model
                    .visible()
                    .all(|pane| pane.spec.histogram)
                {
                    self.text(
                        "切换到轨迹图或时间图后可定位报告。",
                        "Open a trajectory or time plot to locate the report.",
                    )
                } else {
                    self.text(
                        "请扩大报告范围，或切换到轨迹图。",
                        "Widen the range or open the trajectory plot.",
                    )
                };
                panel = panel.child(
                    div()
                        .px(px(6.0))
                        .py(px(4.0))
                        .text_color(rgb(palette.muted))
                        .child(if self.settings.english {
                            format!("Mark {number} isn’t visible. {advice}")
                        } else {
                            format!("标记 {number} 在当前视图中不可见。{advice}")
                        }),
                );
            }
        }
        div().absolute().top(px(38.0)).right_0().child(
            gpui::anchored()
                .anchor(gpui::Corner::TopRight)
                .snap_to_window_with_margin(px(8.0))
                .child(panel),
        )
    }
}

pub(in crate::ui) const MARK_ROW_HEIGHT: f32 = 38.0;
const COLUMN_WIDTHS: [f32; 4] = [88.0, 80.0, 80.0, 94.0];

fn mark_table_row(palette: design::Palette) -> gpui::Div {
    div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(4.0))
        .px(px(6.0))
        .border_b_1()
        .border_color(rgb(palette.hairline))
        .whitespace_nowrap()
}

fn mark_value_cell(width: f32) -> gpui::Div {
    div().w(px(width)).flex_shrink_0().text_right()
}

fn mark_actions() -> gpui::Div {
    div()
        .w(px(190.0))
        .pl(px(12.0))
        .flex_shrink_0()
        .flex()
        .justify_end()
        .gap(px(2.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_follow_the_report_across_charts_and_keep_numbers_until_a_new_recording() {
        let mut marks = ReportMarks::default();
        for (key, index) in [(3, 8), (3, 8), (5, 8), (5, 17)] {
            marks.add(key, index, Some(0.125), 3, -4);
        }
        assert_eq!(marks.number(3, 8), Some(1));
        assert_eq!(marks.number(5, 8), Some(2));
        assert_eq!(marks.visible_badges().len(), 3);
        let first = marks.entry_index(1).unwrap();
        marks.set_visible(first, false);
        assert_eq!(
            marks
                .visible_badges()
                .iter()
                .map(|b| b.number)
                .collect::<Vec<_>>(),
            [2, 3]
        );
        assert_eq!(marks.remove(2), Some((5, 8)));
        assert!(marks.add(5, 8, None, 0, 0));
        assert!(!marks.add(3, 8, None, 0, 0));
        assert_eq!(marks.report(4), Some((5, 8)));
        assert_eq!(
            marks
                .visible_badges()
                .iter()
                .map(|b| b.number)
                .collect::<Vec<_>>(),
            [3, 4]
        );
        marks.set_visible(first, true);
        assert_eq!(
            marks
                .visible_badges()
                .iter()
                .map(|b| b.number)
                .collect::<Vec<_>>(),
            [1, 3, 4]
        );
        marks.retain_datasets(|key| key != 3);
        assert_eq!(
            marks
                .visible_badges()
                .iter()
                .map(|b| b.number)
                .collect::<Vec<_>>(),
            [3, 4]
        );
        marks.clear();
        marks.add(5, 8, None, 1, 0);
        assert_eq!(marks.report(1), Some((5, 8)));
        assert_eq!(marks.visible_badges().len(), 1);
    }

    #[test]
    fn bulk_visibility_and_removal_keep_badges_and_numbers_consistent() {
        let mut marks = ReportMarks::default();
        marks.add(3, 8, Some(0.125), 3, -4);
        marks.add(5, 17, Some(0.250), -2, 1);

        assert!(marks.all_visible());
        marks.set_all_visible(false);
        assert!(!marks.all_visible());
        assert!(marks.visible_badges().is_empty());

        let first = marks.entry_index(1).unwrap();
        marks.set_visible(first, true);
        assert!(!marks.all_visible());
        marks.set_all_visible(true);
        assert!(marks.all_visible());
        assert_eq!(marks.visible_badges().len(), 2);

        marks.remove_all();
        assert!(marks.entries.is_empty());
        assert!(marks.visible_badges().is_empty());
        marks.add(7, 24, None, 1, 0);
        assert_eq!(marks.number(7, 24), Some(3));
    }
}
